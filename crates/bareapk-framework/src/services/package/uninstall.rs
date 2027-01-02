//! An app removes another one. A person must agree, unless the app has the rights of a tool.

use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::news;
use crate::java;
use crate::services::activity::pending::senders;
use crate::services::provider::Uri;
use crate::session::{Session, app_user, session};

/// Rights of a tool, and what other apps must have in their manifest since Android 9.
const SILENT: &str = "android.permission.DELETE_PACKAGES";
const ASKS: &str = "android.permission.REQUEST_DELETE_PACKAGES";
const ANDROID_9: i32 = 28;
/// `PackageInstaller.STATUS_*`.
const PENDING_USER_ACTION: i32 = -1;
const SUCCESS: i32 = 0;
const FAILURE: i32 = 1;
const ABORTED: i32 = 3;

pub(crate) const ACTION: &str = "android.intent.action.UNINSTALL_PACKAGE";
/// Extra with the number of the question.
pub(crate) const NUMBER: &str = "com.bareapk.extra.NUMBER";

struct Asked {
    number: i32,
    package: String,
    /// `IIntentSender` that hears how it ends.
    status: Arc<Global>,
}

#[derive(Default)]
struct Questions {
    last: AtomicI32,
    open: Mutex<Vec<Asked>>,
}

/// Removes a package that was installed beside the app. The reason of a failure has the form of the package manager.
pub(crate) fn remove(env: &Env, package: &str) -> Result<Result<(), String>, Thrown> {
    let own = session(env);
    if package == own.app.package() {
        return Ok(Err("DELETE_FAILED_INTERNAL_ERROR: an app cannot remove itself while it runs".into()));
    }
    let Some(runtime) = crate::engine::shell::engine(env.vm()) else {
        return Ok(Err("DELETE_FAILED_INTERNAL_ERROR: the session is not ready".into()));
    };
    let done = env.blocking(|| crate::engine::device::uninstall(&runtime, package));
    if done.is_ok() {
        news::removed(env, package, app_user(env) as i32)?;
    }
    Ok(done)
}

fn tell(env: &Env, asked: &Asked, status: i32, message: &str, screen: Option<Ref>) -> Result<(), Thrown> {
    const EXTRA: &str = "android.content.pm.extra.";
    let intent = env.new_object("android/content/Intent", "()V", ())?;
    let types = "(Ljava/lang/String;I)Landroid/content/Intent;";
    env.call::<Ref>(intent, "putExtra", types, (env.new_string(&format!("{EXTRA}STATUS"))?, status))?;
    for (name, value) in [("STATUS_MESSAGE", message), ("PACKAGE_NAME", asked.package.as_str())] {
        let types = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
        let pair = (env.new_string(&format!("{EXTRA}{name}"))?, env.new_string(value)?);
        env.call::<Ref>(intent, "putExtra", types, pair)?;
    }
    if let Some(screen) = screen {
        let types = "(Ljava/lang/String;Landroid/os/Parcelable;)Landroid/content/Intent;";
        env.call::<Ref>(intent, "putExtra", types, (env.new_string("android.intent.extra.INTENT")?, screen))?;
    }
    senders(env).send(env, asked.status.get(env), 0, intent, None, Ref::NULL).map(drop)
}

fn finish(env: &Env, asked: &Asked) -> Result<(), Thrown> {
    match remove(env, &asked.package)? {
        Ok(()) => tell(env, asked, SUCCESS, "DELETE_SUCCEEDED", None),
        Err(reason) => tell(env, asked, FAILURE, &reason, None),
    }
}

/// `IPackageInstaller.uninstall`.
pub(super) fn start(
    own: &Arc<Session>,
    env: &Env,
    target: Ref,
    _caller: Ref,
    _flags: i32,
    sender: Ref,
) -> Result<(), Thrown> {
    let package: Ref = env.call(target, "getPackageName", "()Ljava/lang/String;", ())?;
    let status: Ref = env.call(sender, "getTarget", "()Landroid/content/IIntentSender;", ())?;
    let questions = env.vm().extension::<Questions>();
    let asked = Asked {
        number: questions.last.fetch_add(1, Ordering::Relaxed) + 1,
        package: java::string(env, package)?.unwrap_or_default(),
        status: Arc::new(env.global(status)),
    };
    if own.may(SILENT) {
        return finish(env, &asked);
    }
    if own.app.manifest.target_sdk >= ANDROID_9 && !own.may(ASKS) {
        let uid = app_user(env);
        let text = format!("Neither user {uid} nor current process has {ASKS}.");
        return Err(env.throw("java/lang/SecurityException", &text));
    }
    let action = env.new_string(ACTION)?;
    let address = Uri::object(env, &format!("package:{}", asked.package))?;
    let types = "(Ljava/lang/String;Landroid/net/Uri;)V";
    let screen = env.new_object("android/content/Intent", types, (action, address))?;
    let types = "(Ljava/lang/String;I)Landroid/content/Intent;";
    env.call::<Ref>(screen, "putExtra", types, (env.new_string(NUMBER)?, asked.number))?;
    tell(env, &asked, PENDING_USER_ACTION, "", Some(screen))?;
    questions.open.lock().push(asked);
    Ok(())
}

/// A person has answered. Gives the reason if the package is still there although the person agreed. `number` is 0 for a
/// question that did not come from the installer.
pub(crate) fn answer(
    env: &Env,
    number: i32,
    package: &str,
    agrees: bool,
) -> Result<Result<(), String>, Thrown> {
    let questions = env.vm().extension::<Questions>();
    let asked = {
        let mut open = questions.open.lock();
        open.iter().position(|asked| asked.number == number).map(|at| open.remove(at))
    };
    match asked {
        Some(asked) if agrees => finish(env, &asked).map(Ok),
        Some(asked) => {
            tell(env, &asked, ABORTED, "DELETE_FAILED_ABORTED: User rejected", None)?;
            Ok(Ok(()))
        }
        None if agrees => remove(env, package),
        None => Ok(Ok(())),
    }
}
