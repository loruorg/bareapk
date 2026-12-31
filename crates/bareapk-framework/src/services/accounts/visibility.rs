//! Which packages may know an account. The app sees its own ones always.

use bareapk_vm::{Env, Ref, Thrown};

use super::{A, Account, object, read};
use crate::java;

/// `AccountManager.VISIBILITY_*`
const VISIBLE: i32 = 1;
const USER_VISIBLE: i32 = 2;
const NOT_VISIBLE: i32 = 3;
const USER_NOT_VISIBLE: i32 = 4;

/// These stand for the packages that asked for accounts in the way of older systems, and for all others.
const OLD_VISIBLE: &str = "android:accounts:key_legacy_visible";
const OLD_NOT_VISIBLE: &str = "android:accounts:key_legacy_not_visible";

const WHAT: &str = "get secrets for accounts";

fn of(a: &A, account: Option<&Account>, package: &str) -> i32 {
    let kept = account.and_then(|account| account.visibility.get(package)).copied().filter(|v| *v != 0);
    match package {
        OLD_VISIBLE => kept.unwrap_or(USER_VISIBLE),
        OLD_NOT_VISIBLE => kept.unwrap_or(USER_NOT_VISIBLE),
        "android" => VISIBLE,
        _ if package == a.session.app.package() => VISIBLE,
        _ if a.session.packages().iter().any(|app| app.package() == package) => {
            kept.unwrap_or(USER_NOT_VISIBLE)
        }
        _ => NOT_VISIBLE,
    }
}

pub(super) fn get(a: &A, env: &Env, account: Ref, package: String) -> Result<i32, Thrown> {
    a.check(env, account, WHAT)?;
    let (name, kind) = read(env, account)?;
    let all = a.all.lock();
    Ok(of(a, all.iter().find(|a| a.name == name && a.kind == kind), &package))
}

pub(super) fn set(a: &A, env: &Env, account: Ref, package: String, new: i32) -> Result<bool, Thrown> {
    a.check(env, account, WHAT)?;
    a.change(env, account, |a| {
        a.visibility.insert(package, new);
    })
}

/// Keeps the values of a `Map<String, Integer>` for a new account.
pub(super) fn set_all(a: &A, env: &Env, account: Ref, map: Ref) -> Result<(), Thrown> {
    if map.is_null() {
        return Ok(());
    }
    java::for_each_entry(env, map, |package, value| {
        let (package, value) = (env.string(package)?, env.call(value, "intValue", "()I", ())?);
        a.change(env, account, |a| {
            a.visibility.insert(package, value);
        })
        .map(drop)
    })
}

fn map<K>(env: &Env, all: Vec<(K, i32)>, key: impl Fn(K) -> Result<Ref, Thrown>) -> Result<Ref, Thrown> {
    let out = env.new_object("java/util/LinkedHashMap", "()V", ())?;
    for (one, value) in all {
        let value: Ref =
            env.call_static("java/lang/Integer", "valueOf", "(I)Ljava/lang/Integer;", (value,))?;
        let types = "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;";
        env.call::<Ref>(out, "put", types, (key(one)?, value))?;
    }
    Ok(out)
}

pub(super) fn of_account(a: &A, env: &Env, account: Ref) -> Result<Ref, Thrown> {
    a.check(env, account, WHAT)?;
    let kept = a.look(env, account, |a| Some(a.visibility.clone()))?.unwrap_or_default();
    map(env, kept.into_iter().collect(), |package| env.new_string(&package))
}

pub(super) fn of_package(a: &A, env: &Env, package: String, kind: Option<String>) -> Result<Ref, Thrown> {
    a.check_own(env, kind.as_deref().unwrap_or_default(), WHAT)?;
    let all: Vec<_> = {
        let all = a.all.lock();
        let own = all.iter().filter(|account| Some(&account.kind) == kind.as_ref());
        own.map(|account| ((account.name.clone(), account.kind.clone()), of(a, Some(account), &package)))
            .filter(|(_, visibility)| *visibility != NOT_VISIBLE)
            .collect()
    };
    map(env, all, |(name, kind)| object(env, &name, &kind))
}
