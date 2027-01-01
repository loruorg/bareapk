//! `IPackageInstaller`: an app that brings its own update, or another app. Once a person agrees, the new version takes the
//! place of the app, and the host makes a session for another app.

use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use bareapk_control::Event;
use bareapk_os::abi::{AT_FDCWD, O_CLOEXEC, O_CREAT, O_RDONLY, O_WRONLY};
use bareapk_vm::{Env, Global, Ref, Thrown, Value};
use parking_lot::Mutex;

use super::{news, uninstall};
use crate::callback::far_callback;
use crate::files;
use crate::java;
use crate::services::activity::pending::senders;
use crate::services::provider::file_object;
use crate::session::{Other, Prepared, Session, app_user};

const INTERFACE: &str = "android/content/pm/IPackageInstaller";
/// `PackageInstaller.STATUS_*`.
const PENDING_USER_ACTION: i32 = -1;
const SUCCESS: i32 = 0;
const FAILURE: i32 = 1;
const ABORTED: i32 = 3;
const INVALID: i32 = 4;
const CONFLICT: i32 = 5;
const STORAGE: i32 = 6;
const INCOMPATIBLE: i32 = 7;
/// Takes the place of a session whose question has its answer.
const ANSWERED: i32 = -1;
/// `PackageInstaller.EXTRA_*` begin with this.
const EXTRA: &str = "android.content.pm.extra.";
/// `PackageInstaller.SessionParams.MODE_*`.
const FULL: i32 = 1;
const INHERIT: i32 = 2;

/// A session of the installer.
struct Draft {
    id: i32,
    mode: i32,
    /// `PackageInstaller.SessionParams` as the app gave them.
    params: Arc<Global>,
    /// In milliseconds since 1970.
    since: i64,
    /// `IIntentSender` that hears how it ends.
    status: Option<Arc<Global>>,
    /// The files, once they are checked.
    prepared: Option<Prepared>,
}

/// The sessions of the app.
#[derive(Default)]
pub(crate) struct Drafts {
    list: Mutex<Vec<Draft>>,
    last: AtomicI32,
    /// The session of each question to the host, whose number is the place in this list plus one.
    asked: Mutex<Vec<i32>>,
}

type I = Arc<Session>;

fn drafts(env: &Env) -> Arc<Drafts> {
    env.vm().extension::<Drafts>()
}

/// Folder of a session. It is in the cache of the app, which has the rights to write there.
fn folder(session: &Session, id: i32) -> String {
    format!("{}/code_cache/install-{id}", session.app.data_dir())
}

/// The files of a session, in the order of their names.
fn names(env: &Env, session: &Session, id: i32) -> Vec<String> {
    let mut all = env.disk(|os| files::list(os, &folder(session, id)));
    all.sort();
    all
}

fn remove(env: &Env, session: &Session, id: i32) {
    drafts(env).list.lock().retain(|d| d.id != id);
    // Folders of old sessions do no harm.
    let _ = env.disk(|os| files::remove_all(os, &folder(session, id)));
}

/// The status for a reason of the package manager.
fn status_of(reason: &str) -> i32 {
    let kinds = [
        ("INSTALL_PARSE_FAILED", INVALID),
        ("INSTALL_FAILED_INVALID_APK", INVALID),
        ("INSTALL_FAILED_VERSION_DOWNGRADE", INVALID),
        ("INSTALL_FAILED_UPDATE_INCOMPATIBLE", CONFLICT),
        ("INSTALL_FAILED_INSUFFICIENT_STORAGE", STORAGE),
        ("INSTALL_FAILED_OLDER_SDK", INCOMPATIBLE),
    ];
    kinds.iter().find(|(start, _)| reason.starts_with(start)).map_or(FAILURE, |(_, status)| *status)
}

/// Tells the app how a session goes on.
fn tell(
    env: &Env,
    session: &Session,
    id: i32,
    status: i32,
    message: &str,
    screen: Option<Ref>,
) -> Result<(), Thrown> {
    let found =
        drafts(env).list.lock().iter().find(|d| d.id == id).map(|d| (d.status.clone(), d.prepared.clone()));
    let Some((Some(to), prepared)) = found else { return Ok(()) };
    let package = match prepared {
        Some(Prepared::Other(other)) => other.package,
        _ => session.app.package().to_owned(),
    };
    let intent = env.new_object("android/content/Intent", "()V", ())?;
    for (name, value) in [("SESSION_ID", id), ("STATUS", status)] {
        let types = "(Ljava/lang/String;I)Landroid/content/Intent;";
        env.call::<Ref>(intent, "putExtra", types, (env.new_string(&format!("{EXTRA}{name}"))?, value))?;
    }
    for (name, value) in [("STATUS_MESSAGE", message), ("PACKAGE_NAME", package.as_str())] {
        let types = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
        let pair = (env.new_string(&format!("{EXTRA}{name}"))?, env.new_string(value)?);
        env.call::<Ref>(intent, "putExtra", types, pair)?;
    }
    if let Some(screen) = screen {
        let types = "(Ljava/lang/String;Landroid/os/Parcelable;)Landroid/content/Intent;";
        env.call::<Ref>(intent, "putExtra", types, (env.new_string("android.intent.extra.INTENT")?, screen))?;
    }
    senders(env).send(env, to.get(env), 0, intent, None, Ref::NULL).map(|_| ())
}

/// Checks the files of a session. A person must agree next.
fn commit(env: &Env, session: &I, id: i32, sender: Ref) -> Result<(), Thrown> {
    let target: Ref = env.call(sender, "getTarget", "()Landroid/content/IIntentSender;", ())?;
    let mode = {
        let drafts = drafts(env);
        let mut list = drafts.list.lock();
        let Some(draft) = list.iter_mut().find(|d| d.id == id) else {
            return Err(env.throw("java/lang/SecurityException", &format!("there is no session {id}")));
        };
        draft.status = Some(Arc::new(env.global(target)));
        draft.mode
    };
    let place = folder(session, id);
    let all: Vec<String> = names(env, session, id).iter().map(|n| format!("{place}/{n}")).collect();
    let checked = if mode == FULL {
        env.blocking(|| session.prepare_install(&all))
    } else {
        Err("INSTALL_FAILED_INVALID_APK: only whole versions can be installed here".into())
    };
    match checked {
        Ok(prepared) => {
            let other = match &prepared {
                Prepared::Other(other) if session.may(SILENT) => Some(other.clone()),
                _ => None,
            };
            if let Some(draft) = drafts(env).list.lock().iter_mut().find(|d| d.id == id) {
                draft.prepared = Some(prepared);
            }
            if let Some(other) = other {
                let replaces = session.package(&other.package).is_some();
                let done = env.blocking(|| install_silently(env, &other));
                if done.is_ok() {
                    news::added(env, &other.package, replaces)?;
                }
                let (status, text) = match &done {
                    Ok(()) => (SUCCESS, "INSTALL_SUCCEEDED"),
                    Err(reason) => (status_of(reason), reason.as_str()),
                };
                tell(env, session, id, status, text, None)?;
                remove(env, session, id);
                return Ok(());
            }
            let screen = crate::system::install_intent(env, id)?;
            tell(env, session, id, PENDING_USER_ACTION, "", Some(screen))
        }
        Err(reason) => {
            tell(env, session, id, status_of(&reason), &reason, None)?;
            remove(env, session, id);
            Ok(())
        }
    }
}

/// Tests with the rights of the shell install without a question.
const SILENT: &str = "android.permission.INSTALL_PACKAGES";

fn install_silently(env: &Env, other: &Other) -> Result<(), String> {
    let own = crate::engine::shell::engine(env.vm());
    let own = own.ok_or("INSTALL_FAILED_INTERNAL_ERROR: the session is not ready")?;
    crate::engine::device::install_here(&own, other, false)
}

/// What waits for the answer of a person.
pub(crate) fn waiting(env: &Env, id: i32) -> Option<Prepared> {
    drafts(env).list.lock().iter().find(|d| d.id == id)?.prepared.clone()
}

/// A person agreed to another app. The host makes a session for it. `id` is 0 for an app that came without a session of the
/// installer.
pub(crate) fn ask_host(env: &Env, id: i32, other: Other) {
    let drafts = drafts(env);
    let number = {
        let mut asked = drafts.asked.lock();
        asked.push(id);
        asked.len() as u32
    };
    let Other { files, package, label } = other;
    // The host has them from now on, and can run the app from there.
    files.stay();
    let files = files.files.clone();
    crate::session::session(env).host.event(Event::InstallApp { number, files, package, label });
}

/// The host has installed another app, or says why not. Gives false for a question that nobody asked.
pub(crate) fn host_answers(env: &Env, number: u32, error: Option<String>) -> Result<bool, Thrown> {
    let id = {
        let drafts = drafts(env);
        let mut asked = drafts.asked.lock();
        let slot = (number as usize).checked_sub(1).and_then(|n| asked.get_mut(n));
        slot.map(|id| std::mem::replace(id, ANSWERED))
    };
    let Some(id) = id.filter(|id| *id != ANSWERED) else { return Ok(false) };
    if id != 0 {
        let session = crate::session::session(env);
        let status = if error.is_some() { FAILURE } else { SUCCESS };
        tell(env, &session, id, status, error.as_deref().unwrap_or("INSTALL_SUCCEEDED"), None)?;
        remove(env, &session, id);
    }
    Ok(true)
}

/// A person does not want the update.
pub(crate) fn refuse(env: &Env, id: i32) -> Result<(), Thrown> {
    let session = crate::session::session(env);
    tell(env, &session, id, ABORTED, "INSTALL_FAILED_ABORTED: User rejected permissions", None)?;
    remove(env, &session, id);
    Ok(())
}

fn create(s: &I, env: &Env, params: Ref) -> Result<i32, Thrown> {
    let mode = env.field(params, "mode")?;
    if ![FULL, INHERIT].contains(&mode) {
        return Err(env.throw_argument(&format!("Invalid install mode: {mode}")));
    }
    // `PackageManager.INSTALL_REASON_ROLLBACK`.
    if env.field::<i32>(params, "installReason")? == 5 {
        crate::services::needs::check(env, s, &["INSTALL_PACKAGES"])?;
    }
    let drafts = drafts(env);
    let id = drafts.last.fetch_add(1, Ordering::Relaxed) + 1;
    // One of the last run can be there still.
    let parent = folder(s, id).rsplit_once('/').map(|(up, _)| up.to_owned()).unwrap_or_default();
    env.disk(|os| {
        let _ = files::remove_all(os, &folder(s, id));
        for path in [parent, folder(s, id)] {
            // It can be there, and a real fault comes back when a file is opened.
            let _ = os.mkdirat(AT_FDCWD, &path, 0o700);
        }
    });
    let params = Arc::new(env.global(java::copy(env, params)?));
    let since = std::time::UNIX_EPOCH.elapsed().map_or(0, |t| t.as_millis() as i64);
    drafts.list.lock().push(Draft { id, mode, params, since, status: None, prepared: None });
    Ok(id)
}

/// Opens a file of a session. Names come from the app.
fn file(env: &Env, session: &Session, id: i32, name: &str, flags: i32) -> Result<Ref, Thrown> {
    if name.is_empty() || name.contains('/') || name.starts_with('.') {
        return Err(env.throw_argument(&format!("invalid name: {name}")));
    }
    let path = format!("{}/{name}", folder(session, id));
    match env.disk(|os| os.open(&path, flags | O_CLOEXEC, 0o600)) {
        Ok(fd) => file_object(env, fd),
        Err(e) => Err(env.throw("java/io/IOException", &format!("{name}: {}", e.message()))),
    }
}

/// `IPackageInstallerSession`.
fn open(s: &I, env: &Env, id: i32) -> Result<Ref, Thrown> {
    if !drafts(env).list.lock().iter().any(|d| d.id == id) {
        return Err(env.throw("java/lang/SecurityException", &format!("there is no session {id}")));
    }
    let session = s.clone();
    far_callback(env, "android/content/pm/IPackageInstallerSession", move |env, call| {
        let value = match &*call.method().name() {
            "getNames" => Value::Ref(env.new_string_array(&names(env, &session, id))?),
            "openWrite" => {
                let (name, offset) = (call.get::<String>(env, 0)?, call.get::<i64>(env, 1)?);
                let object = file(env, &session, id, &name, O_WRONLY | O_CREAT)?;
                if offset > 0 {
                    let fd = env.call(object, "getFd", "()I", ())?;
                    // A place that cannot be reached shows when the app writes there.
                    let _ = env.vm().os().lseek(fd, offset, bareapk_os::abi::SEEK_SET);
                }
                Value::Ref(object)
            }
            "openRead" => Value::Ref(file(env, &session, id, &call.get::<String>(env, 0)?, O_RDONLY)?),
            "commit" => {
                commit(env, &session, id, call.get(env, 0)?)?;
                Value::Void
            }
            "abandon" => {
                remove(env, &session, id);
                Value::Void
            }
            "getParentSessionId" => Value::Int(-1),
            // Progress and labels are for screens that this device does not have.
            "close" | "setClientProgress" | "addClientProgress" | "asBinder" | "isMultiPackage"
            | "isStaged" | "getChildSessionIds" | "seal" => java::empty(env, call.method())?,
            other => {
                env.vm().note_missing(&format!("IPackageInstallerSession.{other}"));
                java::empty(env, call.method())?
            }
        };
        Ok(value)
    })
}

/// `PackageInstaller.SessionInfo`.
fn info(env: &Env, session: &Session, id: i32) -> Result<Ref, Thrown> {
    let found = {
        let drafts = drafts(env);
        let list = drafts.list.lock();
        let is_committed = |d: &Draft| d.status.is_some();
        list.iter().find(|d| d.id == id).map(|d| (d.params.clone(), d.since, is_committed(d)))
    };
    let Some((params, since, is_committed)) = found else { return Ok(Ref::NULL) };
    let params = params.get(env);
    let out = env.new_object("android/content/pm/PackageInstaller$SessionInfo", "()V", ())?;
    // Both classes have these.
    for name in [
        "autoRevokePermissionsMode",
        "installFlags",
        "installLocation",
        "installReason",
        "installScenario",
        "mode",
        "originatingUid",
        "packageSource",
        "requireUserAction",
        "rollbackDataPolicy",
    ] {
        java::set_known(env, out, name, env.field::<i32>(params, name)?)?;
    }
    for name in [
        "appIcon",
        "appLabel",
        "appPackageName",
        "originatingUri",
        "referrerUri",
        "whitelistedRestrictedPermissions",
    ] {
        java::set_known(env, out, name, env.field::<Ref>(params, name)?)?;
    }
    for name in ["isMultiPackage", "isStaged"] {
        java::set_known(env, out, name, env.field::<bool>(params, name)?)?;
    }
    env.set_field(out, "sizeBytes", env.field::<i64>(params, "sizeBytes")?)?;
    env.set_field(out, "sessionId", id)?;
    env.set_field(out, "parentSessionId", -1)?;
    java::set_known(env, out, "installerUid", app_user(env) as i32)?;
    for name in ["createdMillis", "updatedMillis"] {
        java::set_known(env, out, name, since)?;
    }
    env.set_field(out, "active", true)?;
    java::set_known(env, out, "isCommitted", is_committed)?;
    java::set_text(env, out, "installerPackageName", Some(session.app.package()))?;
    Ok(out)
}

/// The app gives a session another icon or name.
fn describe(env: &Env, id: i32, field: &str, value: Ref) -> Result<(), Thrown> {
    let params = drafts(env).list.lock().iter().find(|d| d.id == id).map(|d| d.params.clone());
    params.map_or(Ok(()), |params| env.set_field(params.get(env), field, value))
}

fn infos(s: &I, env: &Env) -> Result<Ref, Thrown> {
    let all: Vec<i32> = drafts(env).list.lock().iter().map(|d| d.id).collect();
    let list = java::list(env, all, |id| info(env, s, id))?;
    java::slice(env, list)
}

/// The installer of the device. It is in the first process, because the screen that asks a person looks there for the question.
pub(super) fn find(env: &Env, session: &I) -> Result<Ref, Thrown> {
    if session.other().is_none() {
        return make(env, session);
    }
    let types = "(Landroid/os/IBinder;)Landroid/content/pm/IPackageManager;";
    let packages = crate::services::ask_first(env, "package")?;
    let packages: Ref =
        env.call_static("android/content/pm/IPackageManager$Stub", "asInterface", types, (packages,))?;
    env.call(packages, "getPackageInstaller", "()Landroid/content/pm/IPackageInstaller;", ())
}

fn make(env: &Env, session: &I) -> Result<Ref, Thrown> {
    let class = "com/bareapk/service/package_installer";
    let service = crate::services::object(env, class, INTERFACE, session.clone())
        .otherwise(java::empty)
        .method("createSession", create)
        .method("openSession", open)
        .method("getSessionInfo", |s: &I, env: &Env, id: i32| info(env, s, id))
        .method("getAllSessions", infos)
        .method("getMySessions", infos)
        .method("getStagedSessions", |_: &I, env: &Env| java::empty_slice(env))
        .method("abandonSession", |s: &I, env: &Env, id: i32| remove(env, s, id))
        .method("updateSessionAppIcon", |_: &I, env: &Env, id: i32, icon: Ref| {
            describe(env, id, "appIcon", icon)
        })
        .method("updateSessionAppLabel", |_: &I, env: &Env, id: i32, label: Ref| {
            describe(env, id, "appLabel", label)
        })
        .method("uninstall", uninstall::start)
        .method("uninstallExistingPackage", |s: &I, env: &Env, target: Ref, caller: Ref, sender: Ref| {
            uninstall::start(s, env, target, caller, 0, sender)
        })
        .method("registerCallback", |_: &I, _: &Env| {})
        .method("unregisterCallback", |_: &I, _: &Env| {})
        .build(env)?;
    crate::services::publish(env, service, INTERFACE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasons_have_a_status() {
        assert_eq!(status_of("INSTALL_FAILED_INVALID_APK: x"), INVALID);
        assert_eq!(status_of("INSTALL_PARSE_FAILED_NOT_APK: x"), INVALID);
        assert_eq!(status_of("INSTALL_FAILED_UPDATE_INCOMPATIBLE: x"), CONFLICT);
        assert_eq!(status_of("something"), FAILURE);
    }
}
