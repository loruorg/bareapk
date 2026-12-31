//! What the app may do: permissions, app operations and changes of behaviour by target platform.

use std::collections::HashSet;
use std::sync::Arc;

use bareapk_apk::manifest::Manifest;
use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::Context;
use super::needs::check;
use super::package::{info, platform};
use crate::app::InstalledApp;
use crate::java;
use crate::permission;
use crate::session::Session;

const GRANTED: i32 = 0;
const DENIED: i32 = -1;
/// `AppOpsManager.MODE_ALLOWED`.
const ALLOWED: i32 = 0;

struct Permissions(Arc<Session>);

impl Permissions {
    fn info(&self, env: &Env, name: String, _package: Ref, flags: i32) -> Result<Ref, Thrown> {
        let mut out = Ref::NULL;
        self.each(env, |m| {
            if let Some(own) = m.defined_permissions.iter().find(|p| p.name == name)
                && out.is_null()
            {
                out = info::permission(env, &m.package, own, flags.into())?;
            }
            Ok(())
        })?;
        Ok(out)
    }

    /// Runs `each` for everything that defines permissions: the packages of the process and the platform.
    fn each(&self, env: &Env, mut each: impl FnMut(&Manifest) -> Result<(), Thrown>) -> Result<(), Thrown> {
        for app in self.0.packages() {
            each(&app.manifest)?;
        }
        platform::platform(env).map_or(Ok(()), |platform| each(&platform.manifest))
    }

    fn group(&self, env: &Env, name: String, flags: i32) -> Result<Ref, Thrown> {
        let mut out = Ref::NULL;
        self.each(env, |m| {
            if let Some(own) = m.permission_groups.iter().find(|p| p.name == name)
                && out.is_null()
            {
                out = info::permission_group(env, &m.package, own, flags.into())?;
            }
            Ok(())
        })?;
        Ok(out)
    }

    fn groups(&self, env: &Env, flags: i32) -> Result<Ref, Thrown> {
        let out = env.new_object("java/util/ArrayList", "()V", ())?;
        self.each(env, |m| {
            for own in &m.permission_groups {
                java::add(env, out, info::permission_group(env, &m.package, own, flags.into())?)?;
            }
            Ok(())
        })?;
        java::slice(env, out)
    }

    /// The permissions of a group, or those that have none. Null says that there is no such group.
    fn of_group(&self, env: &Env, group: Option<String>, flags: i32) -> Result<Ref, Thrown> {
        let out = env.new_object("java/util/ArrayList", "()V", ())?;
        let mut is_known = group.is_none();
        self.each(env, |m| {
            is_known |= m.permission_groups.iter().any(|g| Some(&g.name) == group.as_ref());
            for own in m.defined_permissions.iter().filter(|p| p.group == group) {
                java::add(env, out, info::permission(env, &m.package, own, flags.into())?)?;
            }
            Ok(())
        })?;
        if is_known { java::slice(env, out) } else { Ok(Ref::NULL) }
    }

    fn app(&self, env: &Env, package: &str) -> Result<Arc<InstalledApp>, Thrown> {
        let unknown = || env.throw_argument(&format!("Unknown package: {package}"));
        self.0.package(package).ok_or_else(unknown)
    }

    fn change(&self, env: &Env, package: String, name: String, granted: bool) -> Result<(), Thrown> {
        check(env, &self.0, &[if granted { "GRANT_RUNTIME_PERMISSIONS" } else { "REVOKE_RUNTIME_PERMISSIONS" }])?;
        self.app(env, &package)?.set_permission(name, granted);
        permissions_changed(env)
    }

    fn flags(&self, env: &Env, package: String, name: String) -> Result<i32, Thrown> {
        check(env, &self.0, &KEEPERS)?;
        Ok(self.0.package(&package).map_or(0, |app| app.permission_flags(&name)))
    }

    fn set_flags(
        &self,
        env: &Env,
        package: String,
        name: String,
        mask: i32,
        values: i32,
    ) -> Result<(), Thrown> {
        check(env, &self.0, &KEEPERS[..2])?;
        self.app(env, &package)?.set_permission_flags(&name, mask, values);
        permissions_changed(env)
    }
}

/// Who may look at the flags of permissions. The first two may change them, too.
const KEEPERS: [&str; 3] =
    ["GRANT_RUNTIME_PERMISSIONS", "REVOKE_RUNTIME_PERMISSIONS", "GET_RUNTIME_PERMISSIONS"];

/// `IOnPermissionsChangeListener`s.
#[derive(Default)]
struct Watchers(Mutex<Vec<Arc<Global>>>);

/// Tells those who watch permissions that an app of the process has others now.
pub(super) fn permissions_changed(env: &Env) -> Result<(), Thrown> {
    let all = env.vm().extension::<Watchers>().0.lock().clone();
    let uid = env.vm().os().getuid() as i32;
    all.iter().try_for_each(|watcher| env.call(watcher.get(env), "onPermissionsChanged", "(I)V", (uid,)))
}

/// Refuses an app that wants to hear of all people who use the device.
pub(super) fn check_user(env: &Env, session: &Session, user: i32) -> Result<(), Thrown> {
    /// `UserHandle.USER_ALL`.
    const ALL: i32 = -1;
    const NEEDED: &str = "android.permission.INTERACT_ACROSS_USERS_FULL";
    if user != ALL || session.may(NEEDED) {
        return Ok(());
    }
    Err(env.throw("java/lang/SecurityException", &format!("Permission Denial: it needs {NEEDED}")))
}

/// If all of some permissions go only to apps with the key of the app that defines them.
pub(super) fn need_signature(env: &Env, session: &Session, names: &[String]) -> bool {
    /// `PermissionInfo.PROTECTION_MASK_BASE` with `PROTECTION_FLAG_PRIVILEGED`, and `PROTECTION_SIGNATURE`.
    const MASK: i32 = 0x1f;
    const SIGNATURE: i32 = 2;
    let level = |name: &String| {
        let of = |m: &Manifest| m.defined_permissions.iter().find(|p| p.name == *name).map(|p| p.protection);
        let own = session.packages().iter().find_map(|app| of(&app.manifest));
        own.or_else(|| of(&platform::platform(env)?.manifest))
    };
    !names.is_empty() && names.iter().all(|name| level(name).is_some_and(|l| l & MASK == SIGNATURE))
}

pub(super) fn permission_manager(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type P = Permissions;
    /// Which permissions bring others, one line for each pair.
    fn splits(_: &P, env: &Env) -> Result<Ref, Thrown> {
        let out = env.new_object("java/util/ArrayList", "()V", ())?;
        for (name, before, new) in permission::splits() {
            let brought = java::list(env, &[new], |new| env.new_string(new))?;
            let types = "(Ljava/lang/String;Ljava/util/List;I)V";
            let class = "android/content/pm/permission/SplitPermissionInfoParcelable";
            java::add(env, out, env.new_object(class, types, (env.new_string(&name)?, brought, before))?)?;
        }
        Ok(out)
    }
    context
        .service(Permissions(context.session.clone()))
        .method("getPermissionInfo", P::info)
        .method("grantRuntimePermission", |p: &P, env: &Env, package: String, name: String| {
            p.change(env, package, name, true)
        })
        .method("revokeRuntimePermission", |p: &P, env: &Env, package: String, name: String| {
            p.change(env, package, name, false)
        })
        .method("getPermissionFlags", P::flags)
        .method("updatePermissionFlags", P::set_flags)
        .method("addOnPermissionsChangeListener", |p: &P, env: &Env, watcher: Ref| {
            check(env, &p.0, &["OBSERVE_GRANT_REVOKE_PERMISSIONS"])?;
            env.vm().extension::<Watchers>().0.lock().push(Arc::new(env.global(watcher)));
            Ok(())
        })
        .method("removeOnPermissionsChangeListener", |_: &P, env: &Env, watcher: Ref| {
            env.vm().extension::<Watchers>().0.lock().retain(|own| own.get(env) != watcher);
        })
        .method("getSplitPermissions", splits)
        .method("getPermissionGroupInfo", P::group)
        .method("getAllPermissionGroups", P::groups)
        .method("queryPermissionsByGroup", P::of_group)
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
        if name.is_some_and(|n| session.may(&n)) { GRANTED } else { DENIED }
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
    if is_old && session.may("android.permission.READ_PHONE_STATE") {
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
