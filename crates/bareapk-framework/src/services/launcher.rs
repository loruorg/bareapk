//! `ILauncherApps`: what an app for the home screen shows and starts. The device has the app and a few screens of its own.

use bareapk_vm::{Env, Ref, Thrown};

use super::Context;
use super::activity::{stack::StartOptions, tasks};
use super::given::Audience;
use super::package::{component_name, launchable, others};
use crate::java;
use crate::session::session;

struct Launcher;

/// `IOnAppsChangedListener`s of this process.
#[derive(Default)]
struct Listeners(Audience);

/// Tells them what happened to a package. `method` is the one of the interface.
pub(crate) fn tell(env: &Env, method: &str, package: &str) -> Result<(), Thrown> {
    let listeners = env.vm().extension::<Listeners>();
    if listeners.0.is_empty() {
        return Ok(());
    }
    let user: Ref = env.static_field("android/os/UserHandle", "SYSTEM")?;
    let types = "(Landroid/os/UserHandle;Ljava/lang/String;)V";
    listeners.0.tell(env, |listener| env.call(listener, method, types, (user, env.new_string(package)?)))
}

/// `LauncherActivityInfoInternal` for an `ActivityInfo`.
fn entry(env: &Env, activity: Ref, user: Ref) -> Result<Ref, Thrown> {
    // Installed completely.
    let state =
        env.new_object("android/content/pm/IncrementalStatesInfo", "(ZFJ)V", (false, 1.0f32, 0i64))?;
    let text = "(Landroid/content/pm/ActivityInfo;Landroid/content/pm/IncrementalStatesInfo;Landroid/os/UserHandle;)V";
    env.new_object("android/content/pm/LauncherActivityInfoInternal", text, (activity, state, user))
}

fn fits(env: &Env, activity: Ref, package: Option<&str>, class: Option<&str>) -> Result<bool, Thrown> {
    let is = |field: &str, wanted: Option<&str>| {
        let value = java::text_field(env, activity, field)?;
        Ok::<bool, Thrown>(wanted.is_none_or(|w| value.as_deref() == Some(w)))
    };
    Ok(is("packageName", package)? && is("name", class)?)
}

impl Launcher {
    fn activities(
        &self,
        env: &Env,
        _caller: Option<String>,
        package: Option<String>,
        user: Ref,
    ) -> Result<Ref, Thrown> {
        let list = env.new_object("java/util/ArrayList", "()V", ())?;
        launchable(env, |activity| {
            if fits(env, activity, package.as_deref(), None)? {
                env.call::<bool>(list, "add", "(Ljava/lang/Object;)Z", (entry(env, activity, user)?,))?;
            }
            Ok(())
        })?;
        java::slice(env, list)
    }

    fn find(&self, env: &Env, component: Ref) -> Result<Ref, Thrown> {
        let Some((package, class)) = component_name(env, component)? else { return Ok(Ref::NULL) };
        let mut found = Ref::NULL;
        launchable(env, |activity| {
            if fits(env, activity, Some(&package), Some(&class))? {
                found = activity;
            }
            Ok(())
        })?;
        Ok(found)
    }

    fn resolve(&self, env: &Env, _caller: Option<String>, component: Ref, user: Ref) -> Result<Ref, Thrown> {
        match self.find(env, component)? {
            Ref::NULL => Ok(Ref::NULL),
            activity => entry(env, activity, user),
        }
    }

    fn start(
        &self,
        env: &Env,
        _thread: Ref,
        _caller: Option<String>,
        _tag: Option<String>,
        component: Ref,
    ) -> Result<(), Thrown> {
        if self.find(env, component)?.is_null() {
            let text = java::string(env, component)?.unwrap_or_default();
            let text =
                format!("Attempt to launch activity without  category Intent.CATEGORY_LAUNCHER {text}");
            return Err(env.throw("java/lang/SecurityException", &text));
        }
        let action = env.new_string("android.intent.action.MAIN")?;
        let intent = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (action,))?;
        let category = env.new_string("android.intent.category.LAUNCHER")?;
        env.call::<Ref>(intent, "addCategory", "(Ljava/lang/String;)Landroid/content/Intent;", (category,))?;
        let text = "(Landroid/content/ComponentName;)Landroid/content/Intent;";
        env.call::<Ref>(intent, "setComponent", text, (component,))?;
        // `Intent.FLAG_ACTIVITY_NEW_TASK`.
        env.call::<Ref>(intent, "setFlags", "(I)Landroid/content/Intent;", (0x1000_0000,))?;
        let options = StartOptions { request_code: -1, ..StartOptions::default() };
        tasks::open(env, intent, None, options).map(drop)
    }

    fn details(
        &self,
        env: &Env,
        _thread: Ref,
        _caller: Option<String>,
        _tag: Option<String>,
        _component: Ref,
    ) -> Result<(), Thrown> {
        let action = env.new_string("android.settings.APPLICATION_DETAILS_SETTINGS")?;
        let intent = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (action,))?;
        let options = StartOptions { request_code: -1, ..StartOptions::default() };
        tasks::open(env, intent, None, options).map(drop)
    }
}

/// If the device has a package.
fn is_known(env: &Env, package: &str) -> bool {
    package == crate::system::PACKAGE
        || package == session(env).app.package()
        || others::find(env, package).is_some()
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let nothing = |_: &Launcher, env: &Env| java::empty_slice(env);
    context
        .service(Launcher)
        .method("getLauncherActivities", Launcher::activities)
        .method("resolveLauncherActivityInternal", Launcher::resolve)
        .method("startActivityAsUser", Launcher::start)
        .method("showAppDetailsAsUser", Launcher::details)
        .method("isPackageEnabled", |_: &Launcher, env: &Env, _caller: Option<String>, package: String| {
            is_known(env, &package)
        })
        .method("isActivityEnabled", |l: &Launcher, env: &Env, _caller: Option<String>, component: Ref| {
            Ok::<_, Thrown>(!l.find(env, component)?.is_null())
        })
        .method(
            "getApplicationInfo",
            |_: &Launcher, env: &Env, _caller: Option<String>, package: String, flags: i32| {
                super::package::application(env, &package, flags.into())
            },
        )
        // No app on this device has shortcuts that another one could show.
        .method("hasShortcutHostPermission", |_: &Launcher, _: &Env| false)
        .method("getShortcuts", nothing)
        .method("getShortcutConfigActivities", nothing)
        .method("getAllSessions", nothing)
        .method("getActivityOverrides", |_: &Launcher, env: &Env| {
            env.new_object("java/util/HashMap", "()V", ())
        })
        .method("getAppUsageLimit", |_: &Launcher, _: &Env| Ref::NULL)
        .method("getSuspendedPackageLauncherExtras", |_: &Launcher, _: &Env| Ref::NULL)
        .method("shouldHideFromSuggestions", |_: &Launcher, _: &Env| false)
        .method("addOnAppsChangedListener", |_: &Launcher, env: &Env, _caller: Ref, listener: Ref| {
            env.vm().extension::<Listeners>().0.add(env, listener, ())
        })
        .method("removeOnAppsChangedListener", |_: &Launcher, env: &Env, listener: Ref| {
            env.vm().extension::<Listeners>().0.remove(env, listener);
        })
        .method("registerPackageInstallerCallback", |_: &Launcher, _: &Env| {})
        .method("registerShortcutChangeCallback", |_: &Launcher, _: &Env| {})
        .method("unregisterShortcutChangeCallback", |_: &Launcher, _: &Env| {})
        .build(env)
}
