//! `IAppOpsService`: what an app may do at this moment, by the numbers of `AppOpsManager`. Most operations follow a permission.
//! Tools can set one by itself with `appops set`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::Mutex;

use super::Context;
use super::given::Audience;
use super::needs::check;
use crate::app::InstalledApp;
use crate::kept;
use crate::processes::News;
use crate::session::{Session, app_user};
use crate::{java, permission};

const MANAGER: &str = "android/app/AppOpsManager";
/// `AppOpsManager.MODE_*`.
const ALLOWED: i32 = 0;
const IGNORED: i32 = 1;
const ERRORED: i32 = 2;
const FOREGROUND: i32 = 4;
const MODES: [&str; 5] = ["allow", "ignore", "deny", "default", "foreground"];
/// `AppOpsManager.OP_NONE`: a watcher of all operations of a package.
const ANY: i32 = -1;
/// Users below this one belong to the system.
const FIRST_APP: i32 = 10_000;
/// File in the profile with the modes that somebody has set.
const FILE: &str = "app_ops.json";

const LOCATION: [&str; 2] =
    ["android.permission.ACCESS_FINE_LOCATION", "android.permission.ACCESS_COARSE_LOCATION"];
const BACKGROUND_LOCATION: &str = "android.permission.ACCESS_BACKGROUND_LOCATION";

/// What a watcher wants to hear of.
#[derive(Clone)]
struct Watched {
    op: i32,
    package: Option<String>,
}

/// What somebody has set, for all processes of the app.
struct Modes {
    file: PathBuf,
    /// By `package/number`.
    all: Mutex<BTreeMap<String, i32>>,
}

#[derive(Default)]
struct Slot(OnceLock<Arc<Modes>>);

/// The operations as one process sees them.
pub(crate) struct AppOps {
    session: Arc<Session>,
    modes: Arc<Modes>,
    /// `IAppOpsCallback`.
    watchers: Audience<Watched>,
}

pub(crate) fn app_ops(env: &Env) -> Arc<AppOps> {
    if let Some(known) = env.vm().known_extension::<AppOps>() {
        return known;
    }
    let session = crate::session::session(env);
    let make = |file, all| Arc::new(Modes { file, all: Mutex::new(all) });
    let modes = kept::slot(&session.state::<Slot>().0, || session.options.profile.join(FILE), make).clone();
    env.vm().extension_or(|| AppOps { session, modes, watchers: Audience::default() })
}

/// The operation that decides about another one.
fn deciding(env: &Env, op: i32) -> Result<i32, Thrown> {
    env.call_static(MANAGER, "opToSwitch", "(I)I", (op,))
}

fn permission_of(env: &Env, op: i32) -> Result<Option<String>, Thrown> {
    let name: Ref = env.call_static(MANAGER, "opToPermission", "(I)Ljava/lang/String;", (op,))?;
    java::string(env, name)
}

fn count(env: &Env) -> Result<i32, Thrown> {
    env.static_field(MANAGER, "_NUM_OP")
}

fn is_legacy_storage(env: &Env, op: i32) -> Result<bool, Thrown> {
    Ok(env.static_field::<i32>(MANAGER, "OP_LEGACY_STORAGE")? == op)
}

impl AppOps {
    fn key(package: &str, op: i32) -> String {
        format!("{package}/{op}")
    }

    /// What a permission says about the operations behind it. None leaves them as they are on a new device.
    fn by_permission(app: &InstalledApp, name: &str) -> Option<i32> {
        if !app.manifest.permissions.iter().any(|asked| asked.name == name) {
            return None;
        }
        let has = app.has_permission(name);
        if permission::is_switched(name) {
            return has.then_some(ALLOWED);
        }
        if !permission::is_dangerous(name) {
            return None;
        }
        let only_in_front = LOCATION.contains(&name)
            && app.manifest.target_sdk >= 29
            && !app.has_permission(BACKGROUND_LOCATION);
        Some(match has {
            true if only_in_front => FOREGROUND,
            true => ALLOWED,
            false => IGNORED,
        })
    }

    /// The mode as it is kept.
    fn mode(&self, env: &Env, op: i32, uid: i32, package: Option<&str>) -> Result<i32, Thrown> {
        if uid < FIRST_APP {
            return Ok(ALLOWED);
        }
        // The packages of a process share its user, and one without a name means the app.
        let app = match package {
            Some(name) => self.session.package(name),
            None => Some(self.session.app.clone()),
        };
        let Some(app) = app else { return Ok(IGNORED) };
        let op = deciding(env, op)?;
        if let Some(mode) = self.modes.all.lock().get(&Self::key(app.package(), op)) {
            return Ok(*mode);
        }
        let usual = || env.call_static::<i32>(MANAGER, "opToDefaultMode", "(I)I", (op,));
        if is_legacy_storage(env, op)? {
            return if app.has_old_storage() { Ok(ALLOWED) } else { usual() };
        }
        let Some(name) = permission_of(env, op)? else { return usual() };
        // One operation decides about both kinds of location, so the more exact permission counts for it too.
        let names = if LOCATION.contains(&name.as_str()) { LOCATION.to_vec() } else { vec![name.as_str()] };
        let modes: Vec<i32> = names.iter().filter_map(|name| Self::by_permission(&app, name)).collect();
        let best = [ALLOWED, FOREGROUND, IGNORED].into_iter().find(|mode| modes.contains(mode));
        best.map_or_else(usual, Ok)
    }

    /// The mode for an app that a person sees now.
    fn present(&self, env: &Env, op: i32, uid: i32, package: Option<&str>) -> Result<i32, Thrown> {
        Ok(match self.mode(env, op, uid, package)? {
            FOREGROUND => ALLOWED,
            mode => mode,
        })
    }

    /// If the app may do what an operation names now, such as `android:manage_media`.
    pub fn allows(&self, env: &Env, name: &str) -> Result<bool, Thrown> {
        let op = env.call_static(MANAGER, "strOpToOp", "(Ljava/lang/String;)I", (env.new_string(name)?,))?;
        Ok(self.present(env, op, FIRST_APP, None)? == ALLOWED)
    }

    /// If somebody has forbidden the app to work while nobody sees it, as the settings of a phone let a person do.
    pub fn is_restricted(&self, env: &Env) -> Result<bool, Thrown> {
        let op: i32 = env.static_field(MANAGER, "OP_RUN_ANY_IN_BACKGROUND")?;
        Ok(self.mode(env, op, FIRST_APP, None)? != ALLOWED)
    }

    /// `SyncNotedAppOp` for an operation that an app wants to do.
    fn note(&self, env: &Env, op: i32, uid: i32, package: Option<&str>) -> Result<Ref, Thrown> {
        let mode = self.present(env, op, uid, package)?;
        let types = "(IILjava/lang/String;Ljava/lang/String;)V";
        let package = java::text(env, package)?;
        env.new_object("android/app/SyncNotedAppOp", types, (mode, op, Ref::NULL, package))
    }

    /// The same for one that works for another app, which its `AttributionSource` names.
    fn note_for(&self, env: &Env, op: i32, source: Ref) -> Result<Ref, Thrown> {
        let uid: i32 = env.call(source, "getUid", "()I", ())?;
        let package = env.call(source, "getPackageName", "()Ljava/lang/String;", ())?;
        self.note(env, op, uid, java::string(env, package)?.as_deref())
    }

    fn check_package(&self, uid: i32, package: Option<&str>) -> i32 {
        // The screens of the system have the user of the app here, and ask its providers with the name of their own package.
        let is_known = |name: &str| name == crate::system::PACKAGE || self.session.package(name).is_some();
        let is_own = package.is_none_or(is_known);
        if uid < FIRST_APP || is_own { ALLOWED } else { ERRORED }
    }

    /// Sets the mode of an operation. A permission with a switch in the settings follows it.
    fn set(&self, env: &Env, op: i32, app: &InstalledApp, mode: i32) -> Result<(), Thrown> {
        let op = deciding(env, op)?;
        let switch = permission_of(env, op)?.filter(|name| permission::is_switched(name));
        let asks = |name: &String| app.manifest.permissions.iter().any(|asked| asked.name == *name);
        let key = Self::key(app.package(), op);
        if let Some(name) = switch.filter(asks) {
            app.set_permission(name, mode == ALLOWED);
            self.keep(|modes| if mode == ALLOWED { modes.remove(&key) } else { modes.insert(key, mode) });
        } else {
            self.keep(|modes| modes.insert(key, mode));
        }
        let news = News::Operation { package: app.package().to_owned(), op };
        self.session.processes.tell(&self.session, &news);
        self.tell(env, op, app.package())
    }

    /// Another process of the app has set the mode of an operation.
    pub fn changed_elsewhere(&self, env: &Env, op: i32, package: &str) -> Result<(), Thrown> {
        self.tell(env, op, package)
    }

    fn keep<R>(&self, change: impl FnOnce(&mut BTreeMap<String, i32>) -> R) {
        let mut modes = self.modes.all.lock();
        change(&mut modes);
        kept::write(&self.modes.file, &*modes);
    }

    fn tell(&self, env: &Env, op: i32, package: &str) -> Result<(), Thrown> {
        let all = self.watchers.with(|w| {
            (w.op == op || w.op == ANY) && w.package.as_deref().is_none_or(|wanted| wanted == package)
        });
        let uid = app_user(env) as i32;
        all.iter().try_for_each(|(callback, _)| {
            let name = env.new_string(package)?;
            let types = "(IILjava/lang/String;)V";
            callback.tell(env, |callback| env.call(callback, "opChanged", types, (op, uid, name)))
        })
    }

    /// A person or a tool has given or taken a permission.
    pub fn permission_changed(&self, env: &Env, package: &str, name: &str) -> Result<(), Thrown> {
        if self.watchers.is_empty() && self.modes.all.lock().is_empty() {
            return Ok(());
        }
        let mut own = Vec::new();
        for op in 0..count(env)? {
            if permission_of(env, op)?.as_deref() == Some(name) && deciding(env, op)? == op {
                own.push(op);
            }
        }
        // The switch counts now, not what a tool has set before.
        let keys: Vec<String> = own.iter().map(|op| Self::key(package, *op)).collect();
        if self.modes.all.lock().keys().any(|key| keys.contains(key)) {
            self.keep(|modes| modes.retain(|key, _| !keys.contains(key)));
        }
        own.into_iter().try_for_each(|op| self.tell(env, op, package))
    }

    fn watch(&self, env: &Env, op: i32, package: Option<String>, callback: Ref) -> Result<(), Thrown> {
        let op = if op == ANY { ANY } else { deciding(env, op)? };
        self.watchers.add(env, callback, Watched { op, package })
    }

    /// `appops get` and, with a mode, `appops set`. Gives the line for the terminal.
    pub fn command(&self, env: &Env, package: &str, op: &str, mode: Option<&str>) -> Result<String, Thrown> {
        let app = self.session.package(package);
        let app = app.ok_or_else(|| env.throw_argument(&format!("Unknown package: {package}")))?;
        let name = env.new_string(op)?;
        // Tools use the short names, apps those with `android:`.
        let find = if op.contains(':') { "strOpToOp" } else { "strDebugOpToOp" };
        let number: i32 = match op.parse() {
            Ok(number) => number,
            Err(_) => env.call_static(MANAGER, find, "(Ljava/lang/String;)I", (name,))?,
        };
        if let Some(mode) = mode {
            let at = MODES.iter().position(|known| *known == mode);
            let at = at.ok_or_else(|| env.throw_argument(&format!("Mode is not valid: {mode}")))?;
            self.set(env, number, &app, at as i32)?;
            return Ok(String::new());
        }
        let uid = app_user(env) as i32;
        let mode = usize::try_from(self.mode(env, number, uid, Some(package))?).unwrap_or_default();
        let name: Ref = env.call_static(MANAGER, "opToName", "(I)Ljava/lang/String;", (number,))?;
        let name = java::string(env, name)?.unwrap_or_default();
        Ok(format!("{name}: {}\n", MODES.get(mode).unwrap_or(&"default")))
    }

    /// Forgets what somebody has set, for one package or for all.
    pub fn reset(&self, package: Option<&str>) {
        let is_other = |key: &String| {
            package.is_some_and(|own| key.rsplit_once('/').is_none_or(|(package, _)| package != own))
        };
        self.keep(|modes| modes.retain(|key, _| is_other(key)));
    }
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type A = Arc<AppOps>;
    const MANAGE: &[&str] = &["MANAGE_APP_OPS_MODES"];
    let set = |a: &A, env: &Env, op: i32, _uid: i32, package: Option<String>, mode: i32| {
        check(env, &a.session, MANAGE)?;
        let app = package.map_or(Some(a.session.app.clone()), |name| a.session.package(&name));
        app.map_or(Ok(()), |app| a.set(env, op, &app, mode))
    };
    let set_all = |a: &A, env: &Env, op: i32, _uid: i32, mode: i32| {
        check(env, &a.session, MANAGE)?;
        a.session.packages().iter().try_for_each(|app| a.set(env, op, app, mode))
    };
    context
        .service(app_ops(env))
        .method("checkOperation", |a: &A, env: &Env, op: i32, uid: i32, package: Option<String>| {
            a.present(env, op, uid, package.as_deref())
        })
        .method("checkOperationRaw", |a: &A, env: &Env, op: i32, uid: i32, package: Option<String>| {
            a.mode(env, op, uid, package.as_deref())
        })
        .method(
            "checkAudioOperation",
            |a: &A, env: &Env, op: i32, _usage: i32, uid: i32, package: Option<String>| {
                a.present(env, op, uid, package.as_deref())
            },
        )
        .method("checkPackage", |a: &A, _: &Env, uid: i32, package: Option<String>| {
            a.check_package(uid, package.as_deref())
        })
        .method("permissionToOpCode", |_: &A, env: &Env, name: Ref| {
            env.call_static::<i32>(MANAGER, "permissionToOpCode", "(Ljava/lang/String;)I", (name,))
        })
        .method("noteOperation", |a: &A, env: &Env, op: i32, uid: i32, package: Option<String>| {
            a.note(env, op, uid, package.as_deref())
        })
        .method(
            "startOperation",
            |a: &A, env: &Env, _token: Ref, op: i32, uid: i32, package: Option<String>| {
                a.note(env, op, uid, package.as_deref())
            },
        )
        .method("noteProxyOperation", |a: &A, env: &Env, op: i32, source: Ref| a.note_for(env, op, source))
        .method("startProxyOperation", |a: &A, env: &Env, _token: Ref, op: i32, source: Ref| {
            a.note_for(env, op, source)
        })
        .method("finishOperation", |_: &A, _: &Env| {})
        .method("finishProxyOperation", |_: &A, _: &Env| {})
        .method("setMode", set)
        .method("setUidMode", set_all)
        .method("resetAllModes", |a: &A, env: &Env, _user: i32, package: Option<String>| {
            check(env, &a.session, MANAGE)?;
            a.reset(package.as_deref());
            Ok(())
        })
        .method("shouldCollectNotes", |_: &A, _: &Env| false)
        .method("extractAsyncOps", |_: &A, env: &Env| env.new_object("java/util/ArrayList", "()V", ()))
        .method("startWatchingMode", |a: &A, env: &Env, op: i32, package: Option<String>, callback: Ref| {
            a.watch(env, op, package, callback)
        })
        .method(
            "startWatchingModeWithFlags",
            |a: &A, env: &Env, op: i32, package: Option<String>, _flags: i32, callback: Ref| {
                a.watch(env, op, package, callback)
            },
        )
        .method("stopWatchingMode", |a: &A, env: &Env, callback: Ref| {
            a.watchers.remove(env, callback);
        })
        // Nobody else works here whose operations somebody could watch.
        .method("startWatchingAsyncNoted", |_: &A, _: &Env| {})
        .method("stopWatchingAsyncNoted", |_: &A, _: &Env| {})
        .method("startWatchingActive", |_: &A, _: &Env| {})
        .method("startWatchingStarted", |_: &A, _: &Env| {})
        .method("startWatchingNoted", |_: &A, _: &Env| {})
        .build(env)
}
