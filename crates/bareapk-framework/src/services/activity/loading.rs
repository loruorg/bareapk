//! Packages beside the first one of a process. Each gets its own `Application` before its first part runs, as on a device
//! where several packages share a process.

use std::collections::HashSet;
use std::sync::Arc;

use bareapk_vm::{Env, Ref, Thrown, Vm};
use parking_lot::Mutex;

use crate::app::InstalledApp;
use crate::natives::os::looper::{self, Looper};
use crate::services::package::{info, platform, providers_of};
use crate::session::session;
use crate::system;

/// Names of the packages that were loaded beside the first one.
#[derive(Default)]
struct Loaded(Mutex<HashSet<String>>);

/// If code of a package beside the first one may run.
pub(crate) fn is_loaded(vm: &Vm, package: &str) -> bool {
    vm.extension::<Loaded>().0.lock().contains(package)
}

/// Lets a package be ready before its next part runs on the main thread. For the first package of the process and for those
/// that are ready it does nothing.
pub(crate) fn prepare(env: &Env, package: &str) -> Result<(), Thrown> {
    let session = session(env);
    if package == session.first_package().package() {
        return Ok(());
    }
    let app = session.package(package);
    // A package that is not there has no parts.
    if app.is_none() && package != system::PACKAGE {
        return Ok(());
    }
    if !env.vm().extension::<Loaded>().0.lock().insert(package.to_owned()) {
        return Ok(());
    }
    let Some(main) = looper::main(env.vm()) else { return Ok(()) };
    if Looper::of_this_thread(env.vm()).is_some_and(|own| Arc::ptr_eq(&own, &main)) {
        return load(env, app.as_deref());
    }
    // The part itself comes with a later message.
    main.post(move |env| load(env, app.as_deref()));
    Ok(())
}

/// The steps of `ActivityThread.handleBindApplication` for one more package. Without an app it is the package of the system,
/// which has screens and nothing that starts with them.
fn load(env: &Env, app: Option<&InstalledApp>) -> Result<(), Thrown> {
    let types = "()Landroid/app/ActivityThread;";
    let thread: Ref = env.call_static("android/app/ActivityThread", "currentActivityThread", types, ())?;
    let Some(app) = app else {
        let description = platform::application(env, system::PACKAGE)?;
        make_application(env, thread, description)?;
        return Ok(());
    };
    let application = make_application(env, thread, info::application(env, app, 0)?)?;
    let process = &app.manifest.application.process;
    let providers = providers_of(env, app, Some(process), info::get::META_DATA | info::get::URI_PATTERNS)?;
    let types = "(Landroid/content/Context;Ljava/util/List;)V";
    env.call::<()>(thread, "installContentProviders", types, (application, providers))?;
    let instrumentation: Ref = env.field(thread, "mInstrumentation")?;
    let types = "(Landroid/app/Application;)V";
    env.call(instrumentation, "callApplicationOnCreate", types, (application,))
}

/// Makes the `Application` of a package from its `ApplicationInfo`.
fn make_application(env: &Env, thread: Ref, description: Ref) -> Result<Ref, Thrown> {
    let compat =
        env.static_field::<Ref>("android/content/res/CompatibilityInfo", "DEFAULT_COMPATIBILITY_INFO")?;
    let types = "(Landroid/content/pm/ApplicationInfo;Landroid/content/res/CompatibilityInfo;)\
                 Landroid/app/LoadedApk;";
    let loaded: Ref = env.call(thread, "getPackageInfoNoCheck", types, (description, compat))?;
    // Newer versions of the platform keep the old name for apps that look for it.
    let has = |name: &str| env.class_of(loaded).declared_methods().iter().any(|m| m.name() == name);
    let make = if has("makeApplicationInner") { "makeApplicationInner" } else { "makeApplication" };
    let types = "(ZLandroid/app/Instrumentation;)Landroid/app/Application;";
    with_own_network_rules(env, || env.call(loaded, make, types, (false, Ref::NULL)))?
}

/// Runs `make`, which reads the rules that a package has for its connections. A device gives them to the process of the package.
/// Here the process keeps those of its first package, and the platform finds no conflict between the two.
fn with_own_network_rules<R>(env: &Env, make: impl FnOnce() -> R) -> Result<R, Thrown> {
    const CLASS: &str = "android/security/net/config/ApplicationConfig";
    let set = |rules: Ref| {
        let types = "(Landroid/security/net/config/ApplicationConfig;)V";
        env.call_static::<()>(CLASS, "setDefaultInstance", types, (rules,))
    };
    let types = "()Landroid/security/net/config/ApplicationConfig;";
    let first: Ref = env.call_static(CLASS, "getDefaultInstance", types, ())?;
    set(Ref::NULL)?;
    let made = make();
    set(first)?;
    Ok(made)
}
