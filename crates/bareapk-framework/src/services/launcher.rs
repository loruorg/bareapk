//! `ILauncherApps`: what a launcher shows. The device has the app itself and the screens of the system.

use std::sync::Arc;

use bareapk_vm::{Env, Ref, Thrown};

use super::Context;
use super::activity::stack::StartOptions;
use super::activity::tasks;
use super::package::component_name;
use crate::java;
use crate::session::Session;

const LAUNCHER: &str = "android.intent.category.LAUNCHER";

type S = Arc<Session>;

/// `ActivityInfo` objects of everything that belongs on a home screen. `package` and `class` pick some.
fn activities(env: &Env, package: Option<&str>, class: Option<&str>) -> Result<Vec<Ref>, Thrown> {
    let action = env.new_string("android.intent.action.MAIN")?;
    let intent = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (action,))?;
    let types = "(Ljava/lang/String;)Landroid/content/Intent;";
    env.call::<Ref>(intent, "addCategory", types, (env.new_string(LAUNCHER)?,))?;
    let packages = super::find(env, "package")?;
    let types = "(Landroid/content/Intent;Ljava/lang/String;JI)Landroid/content/pm/ParceledListSlice;";
    let found: Ref = env.call(packages, "queryIntentActivities", types, (intent, Ref::NULL, 0i64, 0))?;
    let mut out = Vec::new();
    java::for_each(env, env.call(found, "getList", "()Ljava/util/List;", ())?, |one| {
        let info: Ref = env.field(one, "activityInfo")?;
        let fits = |field: &str, wanted: Option<&str>| -> Result<bool, Thrown> {
            Ok(wanted.is_none() || java::text_field(env, info, field)?.as_deref() == wanted)
        };
        if fits("packageName", package)? && fits("name", class)? {
            out.push(info);
        }
        Ok(())
    })?;
    Ok(out)
}

/// `LauncherActivityInfoInternal` for an activity.
fn launcher_info(env: &Env, info: Ref) -> Result<Ref, Thrown> {
    let state =
        env.new_object("android/content/pm/IncrementalStatesInfo", "(ZFJ)V", (false, 1.0f32, 0i64))?;
    let user: Ref = env.static_field("android/os/UserHandle", "SYSTEM")?;
    let types = "(Landroid/content/pm/ActivityInfo;Landroid/content/pm/IncrementalStatesInfo;Landroid/os/UserHandle;)V";
    env.new_object("android/content/pm/LauncherActivityInfoInternal", types, (info, state, user))
}

fn list(_: &S, env: &Env, _caller: Ref, package: Option<String>) -> Result<Ref, Thrown> {
    let list = java::list(env, activities(env, package.as_deref(), None)?, |info| launcher_info(env, info))?;
    java::slice(env, list)
}

fn find(env: &Env, component: Ref) -> Result<Option<Ref>, Thrown> {
    let Some((package, class)) = component_name(env, component)? else { return Ok(None) };
    Ok(activities(env, Some(&package), Some(&class))?.first().copied())
}

fn resolve(_: &S, env: &Env, _caller: Ref, component: Ref) -> Result<Ref, Thrown> {
    find(env, component)?.map_or(Ok(Ref::NULL), |info| launcher_info(env, info))
}

fn intent_for(env: &Env, component: Ref) -> Result<Ref, Thrown> {
    let action = env.new_string("android.intent.action.MAIN")?;
    let intent = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (action,))?;
    let types = "(Ljava/lang/String;)Landroid/content/Intent;";
    env.call::<Ref>(intent, "addCategory", types, (env.new_string(LAUNCHER)?,))?;
    let types = "(Landroid/content/ComponentName;)Landroid/content/Intent;";
    env.call::<Ref>(intent, "setComponent", types, (component,))?;
    // `FLAG_ACTIVITY_NEW_TASK`.
    env.call::<Ref>(intent, "addFlags", "(I)Landroid/content/Intent;", (0x1000_0000,))?;
    Ok(intent)
}

fn start(_: &S, env: &Env, _thread: Ref, _caller: Ref, _feature: Ref, component: Ref) -> Result<(), Thrown> {
    let options = StartOptions { request_code: -1, ..StartOptions::default() };
    tasks::open(env, intent_for(env, component)?, None, options).map(|_| ())
}

/// The page of the settings about an app.
fn details(
    _: &S,
    env: &Env,
    _thread: Ref,
    _caller: Ref,
    _feature: Ref,
    component: Ref,
) -> Result<(), Thrown> {
    let package = component_name(env, component)?.map(|(package, _)| package).unwrap_or_default();
    let action = env.new_string("android.settings.APPLICATION_DETAILS_SETTINGS")?;
    let address = env.new_string(&format!("package:{package}"))?;
    let types = "(Ljava/lang/String;)Landroid/net/Uri;";
    let data: Ref = env.call_static("android/net/Uri", "parse", types, (address,))?;
    let types = "(Ljava/lang/String;Landroid/net/Uri;)V";
    let intent = env.new_object("android/content/Intent", types, (action, data))?;
    let options = StartOptions { request_code: -1, ..StartOptions::default() };
    tasks::open(env, intent, None, options).map(|_| ())
}

fn application(_: &S, env: &Env, _caller: Ref, package: Ref, flags: i32) -> Result<Ref, Thrown> {
    let packages = super::find(env, "package")?;
    let types = "(Ljava/lang/String;JI)Landroid/content/pm/ApplicationInfo;";
    env.call(packages, "getApplicationInfo", types, (package, i64::from(flags), 0))
}

fn is_known(session: &S, _: &Env, _caller: Ref, package: String) -> bool {
    package == session.app.package() || package == crate::system::PACKAGE
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    fn quiet(_: &S, _: &Env) {}
    fn nothing(_: &S, env: &Env) -> Result<Ref, Thrown> {
        java::empty_slice(env)
    }
    context
        .service(context.session.clone())
        // Nobody installs or removes an app while the session runs.
        .method("addOnAppsChangedListener", quiet)
        .method("removeOnAppsChangedListener", quiet)
        .method("registerPackageInstallerCallback", quiet)
        .method("registerShortcutChangeCallback", quiet)
        .method("unregisterShortcutChangeCallback", quiet)
        .method("getLauncherActivities", list)
        .method("resolveLauncherActivityInternal", resolve)
        .method("startActivityAsUser", start)
        .method("showAppDetailsAsUser", details)
        .method("getApplicationInfo", application)
        .method("isPackageEnabled", is_known)
        .method("isActivityEnabled", |_: &S, env: &Env, _caller: Ref, component: Ref| {
            Ok::<_, Thrown>(find(env, component)?.is_some())
        })
        .method("shouldHideFromSuggestions", |_: &S, _: &Env| false)
        .method("hasShortcutHostPermission", |_: &S, _: &Env| false)
        .method("getShortcuts", nothing)
        .method("getShortcutConfigActivities", nothing)
        .method("getAllSessions", nothing)
        .build(env)
}
