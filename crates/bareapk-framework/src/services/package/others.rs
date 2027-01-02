//! The other apps of the phone in the answers of the package manager, and what happens when somebody opens one.
//!
//! An app sees only them, as on a phone. The system itself asks for what really runs here, and for its own screens, which do the work
//! that an app of a phone would do: BareAPK opens its settings when an app opens those of the phone.

use std::sync::Arc;

use bareapk_apk::manifest::ComponentKind;
use bareapk_apk::sign::Signature;
use bareapk_vm::{Env, Ref, Thrown};

use super::info::{self, get};
use super::intents::{self, Found};
use super::{Packages, component_name, platform, resolve_info};
use crate::app::InstalledApp;
use crate::java;
use crate::phone::packages::{self as listed, Role};
use crate::services::needs::{as_system, is_system};
use crate::session::session;
use crate::system;

/// The class in which a person chooses who opens something, as the platform has it.
const RESOLVER: &str = "com.android.internal.app.ResolverActivity";
const CHOOSER: &str = "com.android.internal.app.ChooserActivity";

/// The entries that whoever asks may see. None when the system itself asks.
pub(super) fn seen(env: &Env) -> Vec<Arc<InstalledApp>> {
    if is_system() { Vec::new() } else { listed::seen(env) }
}

pub(crate) fn find(env: &Env, package: &str) -> Option<Arc<InstalledApp>> {
    if is_system() { None } else { listed::find(env, package) }
}

/// If the caller is an app on a phone with other apps. Then it sees those and not the screens of BareAPK.
pub(super) fn exist(env: &Env) -> bool {
    !is_system() && listed::exist(&session(env))
}

/// Who has signed a package.
pub(super) fn signature(env: &Env, app: &InstalledApp) -> Option<Signature> {
    if app.listed.is_some() { listed::signature(env, app) } else { app.signature.clone() }
}

/// `PackageInfo` of an app that is installed or an entry.
pub(crate) fn package_info(env: &Env, app: &InstalledApp, flags: i64) -> Result<Ref, Thrown> {
    let out = info::package(env, app, flags)?;
    if let Some((name, code)) = env.blocking(|| listed::version_of_browser(&session(env), app)) {
        java::set_text(env, out, "versionName", Some(&name))?;
        env.set_field(out, "versionCode", code)?;
        let application: Ref = env.field(out, "applicationInfo")?;
        env.set_field(application, "versionCode", code)?;
        env.set_field(application, "longVersionCode", i64::from(code))?;
    }
    Ok(out)
}

/// The place of a package in the lists of a phone, which has them in the order of the hashes of their names.
pub(super) fn place(package: &str) -> i32 {
    package.encode_utf16().fold(0, |hash: i32, unit| hash.wrapping_mul(31).wrapping_add(unit.into()))
}

/// The packages that are there without an APK of their own here.
pub(super) fn of_platform(env: &Env) -> &'static [&'static str] {
    if exist(env) { &[system::PACKAGE, platform::SHELL] } else { &[system::PACKAGE] }
}

/// The activities that an app finds for an intent, best first.
fn found<'a>(
    env: &Env,
    all: &'a [Arc<InstalledApp>],
    intent: Ref,
    mime: Option<&str>,
    flags: i64,
) -> Result<Vec<Found<'a>>, Thrown> {
    intents::query(env, all, ComponentKind::Activity, intent, mime, flags)
}

/// `resolveIntent` for an app on a phone with other apps.
pub(super) fn resolve(env: &Env, intent: Ref, mime: Option<&str>, flags: i64) -> Result<Ref, Thrown> {
    let mut all = session(env).packages();
    all.extend(seen(env));
    let found = found(env, &all, intent, mime, flags)?;
    match &found[..] {
        [] if java::text_field(env, intent, "mAction")?.as_deref()
            == Some("android.intent.action.CHOOSER") =>
        {
            chooser(env, CHOOSER)
        }
        [] => Ok(Ref::NULL),
        [first, second, ..] if first.is_equal(second) => chooser(env, RESOLVER),
        [first, ..] => first.resolve_info(env, flags),
    }
}

/// The screen of the platform where a person chooses an app.
fn chooser(env: &Env, class: &str) -> Result<Ref, Thrown> {
    let screen = system::resolver(env)?;
    java::set_text(env, screen, "name", Some(class))?;
    java::set_text(env, screen, "nonLocalizedLabel", Some("Android System"))?;
    resolve_info(env, screen)
}

/// What opens when an app starts an activity that nothing here has by itself.
pub(crate) enum Opens {
    Nothing,
    /// `ActivityInfo` of a screen that does the same.
    Screen(Ref),
    /// An app that is only an entry. The app that opens it goes on, as if the other one did not react.
    Nobody,
}

/// The app of the phone that an intent is for, and the permission that others need to open it.
struct Target {
    app: Arc<InstalledApp>,
    permission: Option<String>,
}

/// The one that an intent names, or the best one that takes it.
fn target(env: &Env, intent: Ref, mime: Option<&str>) -> Result<Option<Target>, Thrown> {
    let all = listed::all(&session(env));
    let found = found(env, &all, intent, mime, get::DEFAULT_ONLY)?;
    if let Some(best) = found.first() {
        let permission = best.permission().map(str::to_owned);
        return Ok(Some(Target { app: best.app().clone(), permission }));
    }
    // A page of the settings that only its class names.
    let Some((package, _)) = component_name(env, env.field(intent, "mComponent")?)? else { return Ok(None) };
    let is_settings = |app: &&Arc<InstalledApp>| {
        app.package() == package && app.listed.as_deref().is_some_and(|listed| listed.role == Role::Settings)
    };
    Ok(all.iter().find(is_settings).map(|app| Target { app: app.clone(), permission: None }))
}

/// Finds out what opens for an intent that the system itself did not find anything for.
pub(crate) fn open(env: &Env, intent: Ref, mime: Option<&str>) -> Result<Opens, Thrown> {
    let session = session(env);
    if !listed::exist(&session) {
        return Ok(Opens::Nothing);
    }
    let Some(Target { app, permission }) = target(env, intent, mime)? else { return Ok(Opens::Nothing) };
    if let Some(wanted) = permission.filter(|wanted| !session.may(wanted)) {
        let (os, text) = (env.vm().os(), java::string(env, intent)?.unwrap_or_default());
        let (pid, uid) = (os.getpid(), crate::session::app_user(env));
        let text = format!("Permission Denial: starting {text} from pid={pid}, uid={uid} requires {wanted}");
        return Err(env.throw("java/lang/SecurityException", &text));
    }
    let Some(role) = app.listed.as_deref().map(|listed| listed.role) else { return Ok(Opens::Nothing) };
    if let Some(screen) = screen(env, role, intent, mime)? {
        return Ok(Opens::Screen(screen));
    }
    let text = format!(
        "This app wants to open {} ({}). That is another app of the phone, and BareAPK has only its name.",
        app.label,
        app.package()
    );
    session.needs_app(app.package(), &text);
    Ok(Opens::Nobody)
}

/// The screen of BareAPK that does what an app of the phone would do with an intent.
fn screen(env: &Env, role: Role, intent: Ref, mime: Option<&str>) -> Result<Option<Ref>, Thrown> {
    let action = java::text_field(env, intent, "mAction")?;
    if action.as_deref().is_none_or(|action| action == super::MAIN) {
        return system::screen_of(env, role);
    }
    // The same intent, without the name of the app that is not here.
    let open = env.new_object("android/content/Intent", "(Landroid/content/Intent;)V", (intent,))?;
    for (method, types) in [
        ("setPackage", "(Ljava/lang/String;)Landroid/content/Intent;"),
        ("setComponent", "(Landroid/content/ComponentName;)Landroid/content/Intent;"),
    ] {
        env.call::<Ref>(open, method, types, (Ref::NULL,))?;
    }
    let found = as_system(|| {
        let packages = Packages { session: session(env) };
        packages.resolve_activity(env, open, mime.map(str::to_owned), 0)
    })?;
    if found.is_null() {
        return Ok(None);
    }
    let activity: Ref = env.field(found, "activityInfo")?;
    let is_screen = java::text_field(env, activity, "packageName")?.as_deref() == Some(system::PACKAGE);
    Ok(is_screen.then_some(activity))
}

/// `ResolveInfo` of the keyboard of the phone. Each app gets it, because it is the one that is chosen.
pub(crate) fn keyboard(env: &Env) -> Result<Option<Ref>, Thrown> {
    let Some(app) = listed::with_role(env, Role::Keyboard) else { return Ok(None) };
    let Some(service) = app.manifest.services.first() else { return Ok(None) };
    let out = env.new_object("android/content/pm/ResolveInfo", "()V", ())?;
    env.set_field(out, "serviceInfo", info::component(env, &app, service, get::META_DATA)?)?;
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::place;

    #[test]
    fn packages_have_the_hash_of_java() {
        assert_eq!((place("android"), place("com.android.settings")), (-861_391_249, 1_156_888_975));
    }
}
