//! `IDomainVerificationManager`: the web addresses that an app wants to open, and if it may.

use std::collections::BTreeSet;
use std::sync::Arc;

use bareapk_vm::{Env, Ref, Thrown};

use super::Context;
use crate::app::InstalledApp;
use crate::services::keystore;
use crate::session::Session;

const STATE: &str = "android/content/pm/verify/domain/DomainVerificationUserState";
/// `DOMAIN_STATE_NONE`: the owner of the address does not confirm the app, and nobody has chosen it.
const NOT_CHOSEN: i32 = 0;

/// The hosts of all filters for web links. A phone looks for the same three parts.
fn hosts(app: &InstalledApp) -> BTreeSet<&str> {
    let has = |all: &[String], name: &str| all.iter().any(|one| one == name);
    let filters = app.manifest.activities.iter().flat_map(|activity| &activity.filters);
    filters
        .filter(|f| has(&f.actions, "android.intent.action.VIEW"))
        .filter(|f| has(&f.categories, "android.intent.category.BROWSABLE"))
        .filter(|f| has(&f.schemes, "http") || has(&f.schemes, "https"))
        .flat_map(|f| f.authorities.iter().map(|a| a.host.as_str()))
        .collect()
}

/// `getDomainVerificationUserState`. Null for an app without web links.
fn state(session: &Arc<Session>, env: &Env, package: String, user: i32) -> Result<Ref, Thrown> {
    /// `DomainVerificationManager.ERROR_NAME_NOT_FOUND`, which becomes a `NameNotFoundException`.
    const NOT_FOUND: i32 = 1;
    let Some(app) = session.package(&package) else {
        return Err(keystore::refuse(env, NOT_FOUND, &package));
    };
    let hosts = hosts(&app);
    if hosts.is_empty() {
        return Ok(Ref::NULL);
    }
    let map = env.new_object("java/util/TreeMap", "()V", ())?;
    let state: Ref =
        env.call_static("java/lang/Integer", "valueOf", "(I)Ljava/lang/Integer;", (NOT_CHOSEN,))?;
    for host in hosts {
        let types = "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;";
        env.call::<Ref>(map, "put", types, (env.new_string(host)?, state))?;
    }
    let name: Vec<i8> = package.bytes().map(|b| b as i8).collect();
    let name = env.new_array_from(&name)?;
    let id: Ref = env.call_static("java/util/UUID", "nameUUIDFromBytes", "([B)Ljava/util/UUID;", (name,))?;
    let user: Ref = env.call_static("android/os/UserHandle", "of", "(I)Landroid/os/UserHandle;", (user,))?;
    let types = "(Ljava/util/UUID;Ljava/lang/String;Landroid/os/UserHandle;ZLjava/util/Map;)V";
    env.new_object(STATE, types, (id, env.new_string(&package)?, user, true, map))
}

pub(crate) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    context
        .service(context.session.clone())
        .method("getDomainVerificationUserState", state)
        // No app of the device confirms addresses for others.
        .method("queryValidVerificationPackageNames", |_: &Arc<Session>, env: &Env| {
            env.new_object("java/util/ArrayList", "()V", ())
        })
        .build(env)
}
