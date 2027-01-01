//! Adding an account and changing its password in two steps. The first one asks the person, perhaps on another device, and
//! the second one writes the account.

use std::collections::HashMap;

use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::{
    A, Accounts, BAD_ARGUMENTS, BAD_REQUEST, INVALID_RESPONSE, RESPONSE, read, refuse, text_in, with_caller,
};
use crate::java;

const SESSION: &str = "accountSessionBundle";
/// The key under which a caller gets a number in the place of what the authenticator has said.
const SEALED: &str = "cipher";

/// What authenticators have said, by a number that nobody can guess.
#[derive(Default)]
pub(super) struct Steps(Mutex<HashMap<i64, Global>>);

/// Keeps the session of an answer, so that the caller cannot read it, and takes out what is not for the caller.
fn seal(a: &Accounts, env: &Env, kind: &str, answer: Ref) -> Result<(), Thrown> {
    for key in ["password", "authtoken"] {
        env.call::<()>(answer, "remove", "(Ljava/lang/String;)V", (env.new_string(key)?,))?;
    }
    let key = env.new_string(SESSION)?;
    let session: Ref = env.call(answer, "getBundle", "(Ljava/lang/String;)Landroid/os/Bundle;", (key,))?;
    if session.is_null() {
        return Ok(());
    }
    let own = env.new_object("android/os/Bundle", "(Landroid/os/Bundle;)V", (session,))?;
    let types = "(Ljava/lang/String;Ljava/lang/String;)V";
    env.call::<()>(own, "putString", types, (env.new_string("accountType")?, env.new_string(kind)?))?;
    let mut number = [0; 8];
    env.vm().os().getrandom(&mut number);
    let number = i64::from_le_bytes(number);
    a.steps.0.lock().insert(number, env.global(own));
    let sealed = env.new_object("android/os/Bundle", "()V", ())?;
    env.call::<()>(sealed, "putLong", "(Ljava/lang/String;J)V", (env.new_string(SEALED)?, number))?;
    env.call(answer, "putBundle", "(Ljava/lang/String;Landroid/os/Bundle;)V", (key, sealed))
}

pub(super) fn start_adding(
    a: &A,
    env: &Env,
    response: Ref,
    kind: String,
    token: Ref,
    features: Ref,
    _launch: bool,
    options: Ref,
) -> Result<(), Thrown> {
    let kept = [token, features, with_caller(env, options)?].map(|o| env.global(o));
    let (own, of) = (kind.clone(), kind.clone());
    let done = move |a: &Accounts, env: &Env, answer: Ref| seal(a, env, &of, answer);
    a.with_authenticator(env, &kind, response, done, move |env, authenticator, result| {
        let types = format!(
            "({RESPONSE}Ljava/lang/String;Ljava/lang/String;[Ljava/lang/String;Landroid/os/Bundle;)V"
        );
        let [token, features, options] = [0, 1, 2].map(|i: usize| kept[i].get(env));
        let args = (result, env.new_string(&own)?, token, features, options);
        env.call(authenticator, "startAddAccountSession", &types, args)
    })
}

pub(super) fn start_updating(
    a: &A,
    env: &Env,
    response: Ref,
    account: Ref,
    token: Ref,
    _launch: bool,
    options: Ref,
) -> Result<(), Thrown> {
    let kind = read(env, account)?.1;
    let kept = [account, token, options].map(|o| env.global(o));
    let of = kind.clone();
    let done = move |a: &Accounts, env: &Env, answer: Ref| seal(a, env, &of, answer);
    a.with_authenticator(env, &kind, response, done, move |env, authenticator, result| {
        let types = format!("({RESPONSE}Landroid/accounts/Account;Ljava/lang/String;Landroid/os/Bundle;)V");
        let [account, token, options] = [0, 1, 2].map(|i: usize| kept[i].get(env));
        env.call(authenticator, "startUpdateCredentialsSession", &types, (result, account, token, options))
    })
}

pub(super) fn finish(
    a: &A,
    env: &Env,
    response: Ref,
    session: Ref,
    _launch: bool,
    app: Ref,
) -> Result<(), Thrown> {
    if session.is_null() || env.call::<bool>(session, "isEmpty", "()Z", ())? {
        return Err(env.throw_argument("sessionBundle is empty"));
    }
    let number: i64 = env.call(session, "getLong", "(Ljava/lang/String;)J", (env.new_string(SEALED)?,))?;
    let known = a.steps.0.lock().get(&number).map(|own| own.get(env));
    let Some(own) = known else {
        return refuse(env, response, BAD_REQUEST, "failed to decrypt session bundle");
    };
    let Some(kind) = text_in(env, own, "accountType")?.filter(|kind| !kind.is_empty()) else {
        return refuse(env, response, BAD_ARGUMENTS, "accountType is empty");
    };
    let all = env.new_object("android/os/Bundle", "(Landroid/os/Bundle;)V", (own,))?;
    if !app.is_null() {
        env.call::<()>(all, "putAll", "(Landroid/os/Bundle;)V", (app,))?;
    }
    let (all, of) = (env.global(with_caller(env, all)?), kind.clone());
    let done = |_: &Accounts, env: &Env, answer: Ref| {
        env.call::<()>(answer, "remove", "(Ljava/lang/String;)V", (env.new_string("authtoken")?,))
    };
    a.with_authenticator(env, &kind, response, done, move |env, authenticator, result| {
        let types = format!("({RESPONSE}Ljava/lang/String;Landroid/os/Bundle;)V");
        env.call(authenticator, "finishSession", &types, (result, env.new_string(&of)?, all.get(env)))
    })
}

/// If a server wants a new password for an account. The answer has nothing else for the caller.
pub(super) fn is_suggested(
    a: &A,
    env: &Env,
    response: Ref,
    account: Ref,
    status: Option<String>,
) -> Result<(), Thrown> {
    let Some(status) = status.filter(|status| !status.is_empty()) else {
        return Err(env.throw_argument("status token is empty"));
    };
    let kind = read(env, account)?.1;
    let account = env.global(account);
    let to = env.global(response);
    let own =
        crate::callback::far_callback(env, "android/accounts/IAccountManagerResponse", move |env, call| {
            let to = to.get(env);
            match &*call.method().name() {
                "onResult" => {
                    let (result, key) = (call.get::<Ref>(env, 0)?, env.new_string(super::questions::RESULT)?);
                    let types = "(Ljava/lang/String;)Z";
                    if env.call::<bool>(result, "containsKey", types, (key,))? {
                        let out = super::bundle(env, &[])?;
                        let is_wanted = env.call(result, "getBoolean", types, (key,))?;
                        super::put_flag(env, out, super::questions::RESULT, is_wanted)?;
                        super::answer(env, to, out)?;
                    } else {
                        refuse(env, to, INVALID_RESPONSE, "no result in response")?;
                    }
                }
                "onError" => refuse(env, to, call.get(env, 0)?, &call.get::<String>(env, 1)?)?,
                _ => {}
            }
            Ok(bareapk_vm::Value::Void)
        })?;
    a.with_authenticator(
        env,
        &kind,
        own,
        |_, _, _| Ok(()),
        move |env, authenticator, result| {
            let types = format!("({RESPONSE}Landroid/accounts/Account;Ljava/lang/String;)V");
            let args = (result, account.get(env), java::text(env, Some(&status))?);
            env.call(authenticator, "isCredentialsUpdateSuggested", &types, args)
        },
    )
}
