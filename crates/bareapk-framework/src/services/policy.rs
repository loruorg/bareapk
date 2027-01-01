//! What the app may do: permissions, app operations and changes of behaviour by target platform.

use std::collections::HashSet;
use std::sync::Arc;

use bareapk_apk::manifest::Manifest;
use bareapk_vm::{Env, Ref, Thrown};

use super::Context;
use super::app_ops::app_ops;
use super::given::Audience;
use super::needs::check;
use super::package::{info, platform};
use crate::app::InstalledApp;
use crate::java;
use crate::permission;
use crate::processes::News;
use crate::session::{Session, app_user};

const GRANTED: i32 = 0;
const DENIED: i32 = -1;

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
        let needed = if granted { "GRANT_RUNTIME_PERMISSIONS" } else { "REVOKE_RUNTIME_PERMISSIONS" };
        check(env, &self.0, &[needed])?;
        let app = self.app(env, &package)?;
        if self.info(env, name.clone(), Ref::NULL, 0)?.is_null() {
            return Err(env.throw_argument(&format!("Unknown permission: {name}")));
        }
        if !app.manifest.permissions.iter().any(|asked| asked.name == name) {
            let text = format!("Package {package} has not requested permission {name}");
            return Err(env.throw("java/lang/SecurityException", &text));
        }
        app.set_permission(name.clone(), granted);
        permission_changed(env, &package, &name)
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
        permission_changed(env, &package, &name)
    }
}

/// Who may look at the flags of permissions. The first two may change them, too.
const KEEPERS: [&str; 3] =
    ["GRANT_RUNTIME_PERMISSIONS", "REVOKE_RUNTIME_PERMISSIONS", "GET_RUNTIME_PERMISSIONS"];

/// `IOnPermissionsChangeListener`s.
#[derive(Default)]
struct Watchers(Audience);

/// Tells those who watch permissions and operations that a package has another one now.
pub(crate) fn permission_changed(env: &Env, package: &str, name: &str) -> Result<(), Thrown> {
    let session = crate::session::session(env);
    let news = News::Permission { package: package.to_owned(), name: name.to_owned() };
    session.processes.tell(&session, &news);
    permission_changed_elsewhere(env, package, name)
}

/// The same after a change that another process has told to this one.
pub(crate) fn permission_changed_elsewhere(env: &Env, package: &str, name: &str) -> Result<(), Thrown> {
    app_ops(env).permission_changed(env, package, name)?;
    let watchers = &env.vm().extension::<Watchers>().0;
    let uid = app_user(env) as i32;
    watchers.tell(env, |watcher| env.call(watcher, "onPermissionsChanged", "(I)V", (uid,)))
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
            env.vm().extension::<Watchers>().0.add(env, watcher, ())
        })
        .method("removeOnPermissionsChangeListener", |_: &P, env: &Env, watcher: Ref| {
            env.vm().extension::<Watchers>().0.remove(env, watcher);
        })
        .method("getSplitPermissions", splits)
        .method("getPermissionGroupInfo", P::group)
        .method("getAllPermissionGroups", P::groups)
        .method("queryPermissionsByGroup", P::of_group)
        .method("shouldShowRequestPermissionRationale", |p: &P, _: &Env, package: String, name: String| {
            p.0.package(&package).is_some_and(|app| app.may_explain(&name))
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

/// `Build.getSerial`: no app gets the number of the device, only the system and tools of the shell. Old apps that may read the state of
/// the phone hear that it is unknown, and all others hear why they may not ask.
fn serial_number(session: &Session, env: &Env) -> Result<String, Thrown> {
    const Q: i32 = 29;
    const UNKNOWN: &str = "unknown";
    if session.may("android.permission.READ_PRIVILEGED_PHONE_STATE") {
        return Ok(session.device.phone().identity.serial.clone().unwrap_or_else(|| UNKNOWN.to_owned()));
    }
    let is_old = session.app.manifest.target_sdk < Q;
    if is_old && session.may("android.permission.READ_PHONE_STATE") {
        return Ok(UNKNOWN.to_owned());
    }
    let user = app_user(env);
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
