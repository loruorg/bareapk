//! What the app may do: permissions, app operations and changes of behaviour by target platform.

use std::collections::HashSet;
use std::sync::Arc;

use bareapk_vm::{Env, Ref, Thrown};

use super::Context;
use super::package::info;
use crate::java;
use crate::session::Session;

const GRANTED: i32 = 0;
const DENIED: i32 = -1;
/// `AppOpsManager.MODE_ALLOWED`.
const ALLOWED: i32 = 0;

struct Permissions(Arc<Session>);

impl Permissions {
    fn info(&self, env: &Env, name: String, _package: Ref, flags: i32) -> Result<Ref, Thrown> {
        let m = &self.0.app.manifest;
        let found = m.defined_permissions.iter().find(|p| p.name == name);
        found.map_or(Ok(Ref::NULL), |p| info::permission(env, &m.package, p, flags.into()))
    }

    fn grant(&self, _: &Env, _package: Ref, name: String) {
        self.0.app.set_permission(name, true);
    }

    fn revoke(&self, _: &Env, _package: Ref, name: String) {
        self.0.app.set_permission(name, false);
    }
}

pub(super) fn permission_manager(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type P = Permissions;
    let list = |_: &P, env: &Env| env.new_object("java/util/ArrayList", "()V", ());
    context
        .service(Permissions(context.session.clone()))
        .method("getPermissionInfo", P::info)
        .method("grantRuntimePermission", P::grant)
        .method("revokeRuntimePermission", P::revoke)
        .method("getSplitPermissions", list)
        .method("getAllPermissionGroups", |_: &P, env: &Env| java::empty_slice(env))
        .method("queryPermissionsByGroup", |_: &P, env: &Env| java::empty_slice(env))
        .method("shouldShowRequestPermissionRationale", |p: &P, _: &Env, _package: Ref, name: String| {
            p.0.app.may_explain(&name)
        })
        .method("isAutoRevokeExempted", |_: &P, _: &Env| true)
        .method("isRegisteredAttributionSource", |_: &P, _: &Env| true)
        .method("registerAttributionSource", |_: &P, _: &Env| {})
        .build(env)
}

/// Checks that come through `PermissionChecker`.
pub(super) fn permission_checker(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let session = context.session.clone();
    let check = move |_: &(), _: &Env, name: Option<String>| {
        if name.is_some_and(|n| session.app.has_permission(&n)) { GRANTED } else { DENIED }
    };
    context
        .service(())
        .method("checkPermission", check)
        .method("finishDataDelivery", |_: &(), _: &Env| {})
        .method("checkOp", |_: &(), _: &Env| GRANTED)
        .build(env)
}

/// `Build.getSerial`: no app gets the number of the device. Old apps that may read the state of the phone hear that it is
/// unknown, and all others hear why they may not ask.
fn serial_number(session: &Session, env: &Env) -> Result<&'static str, Thrown> {
    const Q: i32 = 29;
    let is_old = session.app.manifest.target_sdk < Q;
    if is_old && session.app.has_permission("android.permission.READ_PHONE_STATE") {
        return Ok("unknown");
    }
    let user = env.vm().os().getuid();
    let text =
        format!("getSerial: The user {user} does not meet the requirements to access device identifiers.");
    Err(env.throw("java/lang/SecurityException", &text))
}

pub(super) fn serial_numbers(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type S = Arc<Session>;
    context
        .service(context.session.clone())
        .method("getSerial", |s: &S, env: &Env| serial_number(s, env))
        .method("getSerialForPackage", |s: &S, env: &Env| serial_number(s, env))
        .build(env)
}

fn noted(env: &Env, op: i32, package: Ref) -> Result<Ref, Thrown> {
    let text = "(IILjava/lang/String;Ljava/lang/String;)V";
    env.new_object("android/app/SyncNotedAppOp", text, (ALLOWED, op, Ref::NULL, package))
}

/// Operations are allowed: a permission that the app lacks was refused before.
pub(super) fn app_ops(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let note = |_: &(), env: &Env, op: i32, _uid: i32, package: Ref| noted(env, op, package);
    let start = |_: &(), env: &Env, _token: Ref, op: i32, _uid: i32, package: Ref| noted(env, op, package);
    let proxy = |_: &(), env: &Env, op: i32| noted(env, op, Ref::NULL);
    let start_proxy = |_: &(), env: &Env, _token: Ref, op: i32| noted(env, op, Ref::NULL);
    context
        .service(())
        .method("checkOperation", |_: &(), _: &Env| ALLOWED)
        .method("checkOperationRaw", |_: &(), _: &Env| ALLOWED)
        .method("checkAudioOperation", |_: &(), _: &Env| ALLOWED)
        .method("checkPackage", |_: &(), _: &Env| ALLOWED)
        .method("noteOperation", note)
        .method("startOperation", start)
        .method("noteProxyOperation", proxy)
        .method("startProxyOperation", start_proxy)
        .method("finishOperation", |_: &(), _: &Env| {})
        .method("finishProxyOperation", |_: &(), _: &Env| {})
        .method("shouldCollectNotes", |_: &(), _: &Env| false)
        .method("extractAsyncOps", |_: &(), env: &Env| env.new_object("java/util/ArrayList", "()V", ()))
        // Nothing changes these while the app runs.
        .method("startWatchingMode", |_: &(), _: &Env| {})
        .method("startWatchingModeWithFlags", |_: &(), _: &Env| {})
        .method("startWatchingAsyncNoted", |_: &(), _: &Env| {})
        .method("startWatchingActive", |_: &(), _: &Env| {})
        .method("startWatchingStarted", |_: &(), _: &Env| {})
        .method("startWatchingNoted", |_: &(), _: &Env| {})
        .build(env)
}

pub(super) fn platform_compat(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let off: HashSet<i64> = context.session.disabled_changes().iter().copied().collect();
    let is_on = |off: &HashSet<i64>, _: &Env, change: i64| !off.contains(&change);
    context
        .service(off)
        .method("isChangeEnabled", is_on)
        .method("isChangeEnabledByPackageName", is_on)
        .method("isChangeEnabledByUid", is_on)
        .method("reportChange", |_: &HashSet<i64>, _: &Env| {})
        .method("reportChangeByUid", |_: &HashSet<i64>, _: &Env| {})
        .build(env)
}
