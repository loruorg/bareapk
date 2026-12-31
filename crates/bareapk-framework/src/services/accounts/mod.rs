//! `IAccountManager`: the accounts of the app, kept in the profile. The app's own authenticator adds and checks them.

mod questions;
mod steps;
mod visibility;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use bareapk_apk::manifest::Component;
use bareapk_vm::{Env, Ref, Service, Thrown};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use super::bound::{self, Bound};
use super::{Context, tag};
use crate::callback::callback;
use crate::java;
use crate::natives::os::binder;
use crate::session::Session;

const AUTHENTICATOR: &str = "android.accounts.AccountAuthenticator";
const RESPONSE: &str = "Landroid/accounts/IAccountAuthenticatorResponse;";
const FILE: &str = "accounts.json";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Account {
    name: String,
    kind: String,
    password: Option<String>,
    data: BTreeMap<String, String>,
    tokens: BTreeMap<String, String>,
    /// The name before the last change.
    #[serde(default)]
    old_name: Option<String>,
    /// Which packages may know the account, as `AccountManager.VISIBILITY_*`.
    #[serde(default)]
    visibility: BTreeMap<String, i32>,
}

struct Accounts {
    session: Arc<Session>,
    file: PathBuf,
    all: Mutex<Vec<Account>>,
    /// The types that the authenticators of the app know.
    own_types: OnceLock<Vec<String>>,
    /// What authenticators have said in the first of two steps, until the caller comes with the second one.
    steps: steps::Steps,
}

/// If the device has an account.
pub(super) fn has_account(session: &Session, name: &str, kind: &str) -> bool {
    let read = std::fs::read(session.options.profile.join(FILE)).ok();
    let all: Option<Vec<Account>> = read.and_then(|text| serde_json::from_slice(&text).ok());
    all.is_some_and(|all| all.iter().any(|a| a.name == name && a.kind == kind))
}

/// Name and type of an `android.accounts.Account`.
fn read(env: &Env, account: Ref) -> Result<(String, String), Thrown> {
    let part = |name: &str| java::text_field(env, account, name).map(Option::unwrap_or_default);
    Ok((part("name")?, part("type")?))
}

fn object(env: &Env, name: &str, kind: &str) -> Result<Ref, Thrown> {
    let names = (env.new_string(name)?, env.new_string(kind)?);
    env.new_object("android/accounts/Account", "(Ljava/lang/String;Ljava/lang/String;)V", names)
}

fn bundle(env: &Env, texts: &[(&str, &str)]) -> Result<Ref, Thrown> {
    let out = env.new_object("android/os/Bundle", "()V", ())?;
    for (key, value) in texts {
        let pair = (env.new_string(key)?, env.new_string(value)?);
        env.call::<()>(out, "putString", "(Ljava/lang/String;Ljava/lang/String;)V", pair)?;
    }
    Ok(out)
}

fn put_flag(env: &Env, bundle: Ref, key: &str, value: bool) -> Result<(), Thrown> {
    env.call(bundle, "putBoolean", "(Ljava/lang/String;Z)V", (env.new_string(key)?, value))
}

/// Sends a result to an `IAccountManagerResponse`.
fn answer(env: &Env, response: Ref, result: Ref) -> Result<(), Thrown> {
    if response.is_null() {
        return Ok(());
    }
    env.call(response, "onResult", "(Landroid/os/Bundle;)V", (result,))
}

fn refuse(env: &Env, response: Ref, code: i32, text: &str) -> Result<(), Thrown> {
    if response.is_null() {
        return Ok(());
    }
    env.call(response, "onError", "(ILjava/lang/String;)V", (code, env.new_string(text)?))
}

/// `AccountManager.ERROR_CODE_*`
const INVALID_RESPONSE: i32 = 5;
const BAD_ARGUMENTS: i32 = 7;
const BAD_REQUEST: i32 = 8;

fn text_in(env: &Env, bundle: Ref, key: &str) -> Result<Option<String>, Thrown> {
    let types = "(Ljava/lang/String;)Ljava/lang/String;";
    java::string(env, env.call::<Ref>(bundle, "getString", types, (env.new_string(key)?,))?)
}

/// Hands on what an authenticator has said. Nothing and a fault inside of the bundle are faults for the caller.
fn hand_on(
    env: &Env,
    response: Ref,
    bundle: Ref,
    done: impl FnOnce() -> Result<(), Thrown>,
) -> Result<(), Thrown> {
    if bundle.is_null() {
        return refuse(env, response, INVALID_RESPONSE, "null bundle returned");
    }
    let code: i32 =
        env.call(bundle, "getInt", "(Ljava/lang/String;I)I", (env.new_string("errorCode")?, -1))?;
    let key = env.new_string("intent")?;
    if code > 0 && !env.call::<bool>(bundle, "containsKey", "(Ljava/lang/String;)Z", (key,))? {
        let text = text_in(env, bundle, "errorMessage")?.unwrap_or_default();
        return refuse(env, response, code, &text);
    }
    done()?;
    answer(env, response, bundle)
}

/// The options of a call, with who calls.
fn with_caller(env: &Env, options: Ref) -> Result<Ref, Thrown> {
    let out = env.new_object("android/os/Bundle", "()V", ())?;
    if !options.is_null() {
        env.call::<()>(out, "putAll", "(Landroid/os/Bundle;)V", (options,))?;
    }
    let os = env.vm().os();
    for (key, value) in [("callerUid", os.getuid() as i32), ("callerPid", os.getpid())] {
        env.call::<()>(out, "putInt", "(Ljava/lang/String;I)V", (env.new_string(key)?, value))?;
    }
    Ok(out)
}

impl Accounts {
    fn save(&self, all: &[Account]) {
        // A profile that cannot be written loses this only at its next start.
        if let Ok(text) = serde_json::to_vec(all) {
            let _ = std::fs::write(&self.file, text);
        }
    }

    /// Changes an account and saves all. Gives false if it does not exist.
    fn change(&self, env: &Env, account: Ref, change: impl FnOnce(&mut Account)) -> Result<bool, Thrown> {
        let (name, kind) = read(env, account)?;
        let mut all = self.all.lock();
        let Some(found) = all.iter_mut().find(|a| a.name == name && a.kind == kind) else { return Ok(false) };
        change(found);
        self.save(&all);
        Ok(true)
    }

    fn look<T>(
        &self,
        env: &Env,
        account: Ref,
        look: impl FnOnce(&Account) -> Option<T>,
    ) -> Result<Option<T>, Thrown> {
        let (name, kind) = read(env, account)?;
        Ok(self.all.lock().iter().find(|a| a.name == name && a.kind == kind).and_then(look))
    }

    /// Refuses an app that has no authenticator for a type.
    fn check_own(&self, env: &Env, kind: &str, what: &str) -> Result<(), Thrown> {
        if self.own_types.get().is_none() {
            let mut types = Vec::new();
            for (_, description) in self.authenticators(env)? {
                types.extend(java::text_field(env, description, "type")?);
            }
            let _ = self.own_types.set(types);
        }
        if self.own_types.get().is_some_and(|types| types.iter().any(|t| t == kind)) {
            return Ok(());
        }
        let text = format!("uid {} cannot {what} of type: {kind}", env.vm().os().getuid());
        Err(env.throw("java/lang/SecurityException", &text))
    }

    /// The same for the type of an account.
    fn check(&self, env: &Env, account: Ref, what: &str) -> Result<(), Thrown> {
        if account.is_null() {
            return Err(env.throw("java/lang/NullPointerException", "account cannot be null"));
        }
        self.check_own(env, &read(env, account)?.1, what)
    }

    fn list(&self, env: &Env, kind: Option<&str>) -> Result<Ref, Thrown> {
        let all: Vec<Account> =
            self.all.lock().iter().filter(|a| kind.is_none_or(|k| a.kind == k)).cloned().collect();
        java::array(env, "android/accounts/Account", all, |a| object(env, &a.name, &a.kind))
    }

    fn of_user(&self, env: &Env, kind: Option<String>) -> Result<Ref, Thrown> {
        self.list(env, kind.as_deref())
    }

    fn of_package(&self, env: &Env, kind: Option<String>, _package: Ref) -> Result<Ref, Thrown> {
        self.list(env, kind.as_deref())
    }

    fn add(&self, env: &Env, account: Ref, password: Option<String>, extras: Ref) -> Result<bool, Thrown> {
        self.check(env, account, "explicitly add accounts")?;
        let (name, kind) = read(env, account)?;
        let mut data = BTreeMap::new();
        if !extras.is_null() {
            let keys: Ref = env.call(extras, "keySet", "()Ljava/util/Set;", ())?;
            let keys = env.new_object("java/util/ArrayList", "(Ljava/util/Collection;)V", (keys,))?;
            java::for_each(env, keys, |key| {
                let types = "(Ljava/lang/String;)Ljava/lang/String;";
                if let Some(value) = java::string(env, env.call(extras, "getString", types, (key,))?)? {
                    data.insert(env.string(key)?, value);
                }
                Ok(())
            })?;
        }
        {
            let mut all = self.all.lock();
            if all.iter().any(|a| a.name == name && a.kind == kind) {
                return Ok(false);
            }
            all.push(Account {
                name: name.clone(),
                kind: kind.clone(),
                password,
                data,
                ..Account::default()
            });
            self.save(&all);
        }
        self.changed(env)?;
        super::sync::account_added(env, &name, &kind)?;
        Ok(true)
    }

    fn remove(&self, env: &Env, account: Ref) -> Result<bool, Thrown> {
        let (name, kind) = read(env, account)?;
        let removed = {
            let mut all = self.all.lock();
            let before = all.len();
            all.retain(|a| a.name != name || a.kind != kind);
            self.save(&all);
            before != all.len()
        };
        if removed {
            super::sync::account_removed(env, &name, &kind)?;
            super::provider::forget_account(env, &self.session, &name, &kind)?;
            self.changed(env)?;
            let broadcasts = super::activity::broadcasts::broadcasts(env);
            broadcasts.send_system(env, "android.accounts.action.ACCOUNT_REMOVED", |intent| {
                let types = "(Landroid/os/Bundle;)Landroid/content/Intent;";
                let extras = bundle(env, &[("authAccount", &name), ("accountType", &kind)])?;
                env.call::<Ref>(intent, "putExtras", types, (extras,)).map(drop)
            })?;
        }
        Ok(removed)
    }

    fn changed(&self, env: &Env) -> Result<(), Thrown> {
        let broadcasts = super::activity::broadcasts::broadcasts(env);
        broadcasts.send_system(env, "android.accounts.LOGIN_ACCOUNTS_CHANGED", |_| Ok(()))?;
        // The listeners of `AccountManager` wait for this one.
        broadcasts.send_system(env, "android.accounts.action.VISIBLE_ACCOUNTS_CHANGED", |_| Ok(()))
    }

    /// The services of the app that check accounts, with the type that each one knows.
    fn authenticators(&self, env: &Env) -> Result<Vec<(&Component, Ref)>, Thrown> {
        let mut out = Vec::new();
        for service in &self.session.app.manifest.services {
            let is_one = service.filters.iter().any(|f| f.actions.iter().any(|a| a == AUTHENTICATOR));
            let meta = service.meta_data.iter().find(|m| m.name == AUTHENTICATOR && m.is_resource());
            if let (true, Some(meta)) = (is_one, meta) {
                out.push((service, self.describe(env, meta.value.data as i32)?));
            }
        }
        Ok(out)
    }

    /// Reads the XML file of an authenticator as an `AuthenticatorDescription`.
    fn describe(&self, env: &Env, xml: i32) -> Result<Ref, Thrown> {
        tag::read(env, xml, "AccountAuthenticator", |tag| {
            let kind = java::text(env, tag.text("accountType")?.as_deref())?;
            let package = env.new_string(self.session.app.package())?;
            let (label, icon) = (tag.resource("label")?, tag.resource("icon")?);
            let (small, page) = (tag.resource("smallIcon")?, tag.resource("accountPreferences")?);
            let types = "(Ljava/lang/String;Ljava/lang/String;IIIIZ)V";
            let args = (kind, package, label, icon, small, page, false);
            env.new_object("android/accounts/AuthenticatorDescription", types, args)
        })
    }

    fn descriptions(&self, env: &Env) -> Result<Ref, Thrown> {
        let all = self.authenticators(env)?;
        java::array(env, "android/accounts/AuthenticatorDescription", all, |(_, d)| Ok(d))
    }

    /// Binds the authenticator for a type and runs `ask` with it and with an object for its answer, which goes to
    /// `response` after `done` has seen it.
    fn with_authenticator(
        self: &Arc<Self>,
        env: &Env,
        kind: &str,
        response: Ref,
        done: impl Fn(&Accounts, &Env, Ref) -> Result<(), Thrown> + Send + Sync + 'static,
        ask: impl Fn(&Env, Ref, Ref) -> Result<(), Thrown> + Send + Sync + 'static,
    ) -> Result<(), Thrown> {
        let mut found = None;
        for (service, description) in self.authenticators(env)? {
            if java::text_field(env, description, "type")?.as_deref() == Some(kind) {
                found = Some(service.name.clone());
            }
        }
        let Some(class) = found else {
            return refuse(env, response, BAD_ARGUMENTS, &format!("no authenticator for {kind}"));
        };
        let to = Arc::new(env.global(response));
        let own = self.clone();
        let result = move |env: &Env, call: &bareapk_vm::Invocation<'_>| {
            let to = to.get(env);
            match &*call.method().name() {
                "onResult" => {
                    let bundle: Ref = call.get(env, 0)?;
                    hand_on(env, to, bundle, || done(&own, env, bundle))?;
                }
                "onError" => refuse(env, to, call.get(env, 0)?, &call.get::<String>(env, 1)?)?,
                _ => {}
            }
            Ok(bareapk_vm::Value::Void)
        };
        let result = env.global(callback(env, "android/accounts/IAccountAuthenticatorResponse", result)?);
        let intent = bound::intent_for(env, &self.session, AUTHENTICATOR, &class)?;
        // It stays bound, as the next question usually comes soon.
        Bound::new(env, intent, move |env, binder| {
            let types = "(Landroid/os/IBinder;)Landroid/accounts/IAccountAuthenticator;";
            let class = "android/accounts/IAccountAuthenticator$Stub";
            let authenticator: Ref = env.call_static(class, "asInterface", types, (binder,))?;
            binder::as_system(env, || ask(env, authenticator, result.get(env)))
        })
        .map(drop)
    }
}

type A = Arc<Accounts>;

fn start_adding(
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
    let own = kind.clone();
    a.with_authenticator(
        env,
        &kind,
        response,
        |_, _, _| Ok(()),
        move |env, authenticator, result| {
            let types = format!(
                "({RESPONSE}Ljava/lang/String;Ljava/lang/String;[Ljava/lang/String;Landroid/os/Bundle;)V"
            );
            let [token, features, options] = [0, 1, 2].map(|i: usize| kept[i].get(env));
            let args = (result, env.new_string(&own)?, token, features, options);
            env.call(authenticator, "addAccount", &types, args)
        },
    )
}

fn token(
    a: &A,
    env: &Env,
    response: Ref,
    account: Ref,
    kind: String,
    _notify: bool,
    _launch: bool,
    options: Ref,
) -> Result<(), Thrown> {
    let (name, account_kind) = read(env, account)?;
    if let Some(known) = a.look(env, account, |a| a.tokens.get(&kind).cloned())? {
        let texts = [("authtoken", known.as_str()), ("authAccount", &name), ("accountType", &account_kind)];
        return answer(env, response, bundle(env, &texts)?);
    }
    let (kept, wanted) = ([account, with_caller(env, options)?].map(|o| env.global(o)), kind.clone());
    let save = move |a: &Accounts, env: &Env, result: Ref| {
        if let Some(token) = text_in(env, result, "authtoken")? {
            let account = object(env, &name, &account_kind)?;
            a.change(env, account, |a| {
                a.tokens.insert(kind.clone(), token);
            })?;
        }
        Ok(())
    };
    let account_type = read(env, account)?.1;
    a.with_authenticator(env, &account_type, response, save, move |env, authenticator, result| {
        let types = format!("({RESPONSE}Landroid/accounts/Account;Ljava/lang/String;Landroid/os/Bundle;)V");
        let args = (result, kept[0].get(env), env.new_string(&wanted)?, kept[1].get(env));
        env.call(authenticator, "getAuthToken", &types, args)
    })
}

fn remove_and_tell(a: &A, env: &Env, response: Ref, account: Ref) -> Result<(), Thrown> {
    let removed = a.remove(env, account)?;
    let out = bundle(env, &[])?;
    put_flag(env, out, questions::RESULT, removed)?;
    answer(env, response, out)
}

fn rename(a: &A, env: &Env, response: Ref, account: Ref, name: String) -> Result<(), Thrown> {
    a.check(env, account, "rename accounts")?;
    let (old, kind) = read(env, account)?;
    a.change(env, account, |a| {
        a.name.clone_from(&name);
        a.old_name = Some(old);
    })?;
    a.changed(env)?;
    answer(env, response, bundle(env, &[("authAccount", &name), ("accountType", &kind)])?)
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let file = context.session.options.profile.join(FILE);
    let all = std::fs::read(&file).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default();
    let service: Service<A> =
        context.service(Arc::new(Accounts {
            session: context.session.clone(),
            file,
            all: Mutex::new(all),
            own_types: OnceLock::new(),
            steps: steps::Steps::default(),
        }));
    service
        .method("getAccountsAsUser", |a: &A, env: &Env, kind: Option<String>| a.of_user(env, kind))
        .method("getAccountsForPackage", |a: &A, env: &Env, _package: Ref| a.list(env, None))
        .method("getAccountsByTypeForPackage", |a: &A, env: &Env, kind: Option<String>, p: Ref| {
            a.of_package(env, kind, p)
        })
        .method(
            "addAccountExplicitly",
            |a: &A, env: &Env, account: Ref, password: Option<String>, extras: Ref| {
                a.add(env, account, password, extras)
            },
        )
        .method(
            "addAccountExplicitlyWithVisibility",
            |a: &A, env: &Env, account: Ref, password: Option<String>, extras: Ref, seen: Ref| {
                let is_new = a.add(env, account, password, extras)?;
                if is_new {
                    visibility::set_all(a, env, account, seen)?;
                }
                Ok::<_, Thrown>(is_new)
            },
        )
        .method("removeAccountExplicitly", |a: &A, env: &Env, account: Ref| {
            a.check(env, account, "explicitly remove accounts")?;
            a.remove(env, account)
        })
        .method("removeAccountAsUser", remove_and_tell)
        .method("renameAccount", rename)
        .method("getPassword", |a: &A, env: &Env, account: Ref| {
            a.check(env, account, "get secrets for accounts")?;
            a.look(env, account, |a| a.password.clone())
        })
        .method("setPassword", |a: &A, env: &Env, account: Ref, password: Option<String>| {
            a.check(env, account, "set secrets for accounts")?;
            a.change(env, account, |a| a.password = password).map(|_| ())
        })
        .method("clearPassword", |a: &A, env: &Env, account: Ref| {
            a.check(env, account, "clear passwords for accounts")?;
            a.change(env, account, |a| a.password = None).map(|_| ())
        })
        .method("getUserData", |a: &A, env: &Env, account: Ref, key: String| {
            a.check(env, account, "get user data for accounts")?;
            a.look(env, account, |a| a.data.get(&key).cloned())
        })
        .method("setUserData", |a: &A, env: &Env, account: Ref, key: String, value: Option<String>| {
            a.check(env, account, "set user data for accounts")?;
            a.change(env, account, |a| match value {
                Some(value) => drop(a.data.insert(key, value)),
                None => drop(a.data.remove(&key)),
            })
            .map(|_| ())
        })
        .method("peekAuthToken", |a: &A, env: &Env, account: Ref, kind: String| {
            a.check(env, account, "peek the authtokens associated with accounts")?;
            a.look(env, account, |a| a.tokens.get(&kind).cloned())
        })
        .method("setAuthToken", |a: &A, env: &Env, account: Ref, kind: String, token: Option<String>| {
            a.check(env, account, "set auth tokens associated with accounts")?;
            a.change(env, account, |a| match token {
                Some(token) => drop(a.tokens.insert(kind, token)),
                None => drop(a.tokens.remove(&kind)),
            })
            .map(|_| ())
        })
        .method("invalidateAuthToken", |a: &A, _: &Env, kind: String, token: Option<String>| {
            let mut all = a.all.lock();
            all.iter_mut()
                .filter(|a| a.kind == kind)
                .for_each(|a| a.tokens.retain(|_, t| Some(&*t) != token.as_ref()));
            a.save(&all);
        })
        .method("getAuthenticatorTypes", |a: &A, env: &Env| a.descriptions(env))
        .method("addAccount", start_adding)
        .method("addAccountAsUser", start_adding)
        .method("getAuthToken", token)
        .method("getAccountsByFeatures", questions::with_features)
        .method("getAccountByTypeAndFeatures", questions::one_with_features)
        .method("getPreviousName", |a: &A, env: &Env, account: Ref| {
            a.look(env, account, |a| a.old_name.clone())
        })
        .method("startAddAccountSession", steps::start_adding)
        .method("startUpdateCredentialsSession", steps::start_updating)
        .method("finishSessionAsUser", steps::finish)
        .method("isCredentialsUpdateSuggested", steps::is_suggested)
        .method("hasFeatures", questions::has_features)
        .method("confirmCredentialsAsUser", questions::confirm)
        .method("updateCredentials", questions::update)
        .method("editProperties", questions::edit)
        .method("accountAuthenticated", |_: &A, _: &Env| true)
        .method("hasAccountAccess", |_: &A, _: &Env| true)
        .method("someUserHasAccount", |a: &A, env: &Env, account: Ref| {
            Ok::<_, Thrown>(a.look(env, account, |_| Some(()))?.is_some())
        })
        .method("getAccountVisibility", visibility::get)
        .method("setAccountVisibility", visibility::set)
        .method("getPackagesAndVisibilityForAccount", visibility::of_account)
        .method("getAccountsAndVisibilityForPackage", visibility::of_package)
        .method("registerAccountListener", |_: &A, _: &Env| {})
        .method("unregisterAccountListener", |_: &A, _: &Env| {})
        .method("onAccountAccessed", |_: &A, _: &Env| {})
        .build(env)
}
