//! Questions about accounts that only the authenticator of the app can answer.

use std::sync::Arc;

use bareapk_vm::{Env, Global, Ref, Thrown, Value};
use parking_lot::Mutex;

use super::{A, RESPONSE, answer, bundle, object, put_flag, read};
use crate::callback::far_callback;
use crate::java;

/// `AccountManager.KEY_BOOLEAN_RESULT`.
pub(super) const RESULT: &str = "booleanResult";
const ACCOUNT: &str = "Landroid/accounts/Account;";

/// Sends a question about an account on to its authenticator, whose answer goes to the caller as it is.
fn ask(
    a: &A,
    env: &Env,
    response: Ref,
    account: Ref,
    call: impl Fn(&Env, Ref, Ref, Ref) -> Result<(), Thrown> + Send + Sync + 'static,
) -> Result<(), Thrown> {
    let kind = read(env, account)?.1;
    let account = env.global(account);
    let nothing_more = |_: &super::Accounts, _: &Env, _: Ref| Ok(());
    a.with_authenticator(env, &kind, response, nothing_more, move |env, authenticator, result| {
        call(env, authenticator, result, account.get(env))
    })
}

pub(super) fn has_features(
    a: &A,
    env: &Env,
    response: Ref,
    account: Ref,
    features: Ref,
) -> Result<(), Thrown> {
    if features.is_null() || env.elements::<Ref>(features)?.is_empty() {
        let out = bundle(env, &[])?;
        put_flag(env, out, RESULT, true)?;
        return answer(env, response, out);
    }
    let features = env.global(features);
    ask(a, env, response, account, move |env, authenticator, result, account| {
        let types = format!("({RESPONSE}{ACCOUNT}[Ljava/lang/String;)V");
        env.call(authenticator, "hasFeatures", &types, (result, account, features.get(env)))
    })
}

pub(super) fn confirm(
    a: &A,
    env: &Env,
    response: Ref,
    account: Ref,
    options: Ref,
    _launch: bool,
) -> Result<(), Thrown> {
    let options = env.global(options);
    ask(a, env, response, account, move |env, authenticator, result, account| {
        let types = format!("({RESPONSE}{ACCOUNT}Landroid/os/Bundle;)V");
        env.call(authenticator, "confirmCredentials", &types, (result, account, options.get(env)))
    })
}

pub(super) fn update(
    a: &A,
    env: &Env,
    response: Ref,
    account: Ref,
    token: Ref,
    _launch: bool,
    options: Ref,
) -> Result<(), Thrown> {
    let (token, options) = (env.global(token), env.global(options));
    ask(a, env, response, account, move |env, authenticator, result, account| {
        let types = format!("({RESPONSE}{ACCOUNT}Ljava/lang/String;Landroid/os/Bundle;)V");
        let args = (result, account, token.get(env), options.get(env));
        env.call(authenticator, "updateCredentials", &types, args)
    })
}

pub(super) fn edit(a: &A, env: &Env, response: Ref, kind: String, _launch: bool) -> Result<(), Thrown> {
    let own = kind.clone();
    a.with_authenticator(
        env,
        &kind,
        response,
        |_, _, _| Ok(()),
        move |env, authenticator, result| {
            let types = format!("({RESPONSE}Ljava/lang/String;)V");
            env.call(authenticator, "editProperties", &types, (result, env.new_string(&own)?))
        },
    )
}

/// Accounts of which some still have to be asked for.
struct Search {
    response: Global,
    features: Global,
    /// Name and type, the next one last.
    left: Mutex<Vec<(String, String)>>,
    found: Mutex<Vec<(String, String)>>,
}

/// Accounts of a type that have all of some features.
pub(super) fn with_features(
    a: &A,
    env: &Env,
    response: Ref,
    kind: Option<String>,
    features: Ref,
) -> Result<(), Thrown> {
    let mut left: Vec<(String, String)> =
        a.all.lock().iter().map(|a| (a.name.clone(), a.kind.clone())).collect();
    left.retain(|(_, own)| kind.as_ref().is_none_or(|k| k == own));
    left.reverse();
    let search = Search {
        response: env.global(response),
        features: env.global(features),
        left: Mutex::new(left),
        found: Mutex::default(),
    };
    go_on(a, env, &Arc::new(search))
}

/// The only account of a type that has all of some features. A phone lets a person choose when there are several.
pub(super) fn one_with_features(
    a: &A,
    env: &Env,
    response: Ref,
    kind: Option<String>,
    features: Ref,
) -> Result<(), Thrown> {
    let to = env.global(response);
    let told = far_callback(env, "android/accounts/IAccountManagerResponse", move |env, call| {
        if &*call.method().name() == "onResult" {
            let key = env.new_string("accounts")?;
            let types = "(Ljava/lang/String;)[Landroid/os/Parcelable;";
            let found: Ref = env.call(call.get::<Ref>(env, 0)?, "getParcelableArray", types, (key,))?;
            let found = env.elements::<Ref>(found)?;
            let out = match found.iter().next() {
                Some(first) => {
                    let (name, kind) = read(env, first)?;
                    bundle(env, &[("authAccount", &name), ("accountType", &kind)])?
                }
                None => bundle(env, &[])?,
            };
            answer(env, to.get(env), out)?;
        }
        Ok(Value::Void)
    })?;
    with_features(a, env, told, kind, features)
}

/// Asks about the next account, or answers when there is none left.
fn go_on(a: &A, env: &Env, search: &Arc<Search>) -> Result<(), Thrown> {
    let next = search.left.lock().pop();
    let Some((name, kind)) = next else {
        let found = search.found.lock().clone();
        let found = java::array(env, "android/accounts/Account", found, |(n, k)| object(env, &n, &k))?;
        let out = env.new_object("android/os/Bundle", "()V", ())?;
        let types = "(Ljava/lang/String;[Landroid/os/Parcelable;)V";
        env.call::<()>(out, "putParcelableArray", types, (env.new_string("accounts")?, found))?;
        return answer(env, search.response.get(env), out);
    };
    let account = object(env, &name, &kind)?;
    let (own, search_on) = (a.clone(), search.clone());
    let told = far_callback(env, "android/accounts/IAccountManagerResponse", move |env, call| {
        let has = match &*call.method().name() {
            "onResult" => {
                let result: Ref = call.get(env, 0)?;
                let key = env.new_string(RESULT)?;
                !result.is_null() && env.call(result, "getBoolean", "(Ljava/lang/String;)Z", (key,))?
            }
            "onError" => false,
            _ => return Ok(Value::Ref(Ref::NULL)),
        };
        if has {
            search_on.found.lock().push((name.clone(), kind.clone()));
        }
        go_on(&own, env, &search_on).map(|()| Value::Void)
    })?;
    has_features(a, env, told, account, search.features.get(env))
}
