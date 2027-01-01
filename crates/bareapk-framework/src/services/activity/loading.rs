//! Packages beside the first one of a process. Each gets its own `Application` before its first part runs, as on a device
//! where several packages share a process. And the packages that somebody has stopped.

use std::collections::HashSet;
use std::sync::Arc;

use bareapk_vm::{Env, Ref, Thrown, Vm};
use parking_lot::Mutex;

use crate::app::InstalledApp;
use crate::natives::os::looper::{self, Looper};
use crate::services::package::{info, platform, providers_of};
use crate::session::{Session, session};
use crate::system;

/// Names of the packages that run in a process, with the one that it began with.
#[derive(Default)]
struct Loaded(Mutex<HashSet<String>>);

/// Names of the packages that somebody has stopped, for all processes.
#[derive(Default)]
struct Stopped(Mutex<HashSet<String>>);

/// Names of the packages that run in the first process, beginning with the one that it was started for. The system is not among them.
pub(crate) fn running_here(vm: &Vm, session: &Session) -> Vec<String> {
    if session.processes.only_serves() {
        return Vec::new();
    }
    let mut all: Vec<String> = vm.extension::<Loaded>().0.lock().iter().cloned().collect();
    all.retain(|name| name != system::PACKAGE);
    let first = session.first_package().package();
    all.sort_unstable_by(|a, b| (a != first, a).cmp(&(b != first, b)));
    all
}

/// The same for all processes.
pub(crate) fn running(vm: &Vm, session: &Session) -> Vec<String> {
    let mut all = running_here(vm, session);
    for package in session.processes.packages() {
        if !all.contains(&package) {
            all.push(package);
        }
    }
    all
}

/// The process begins with a package.
pub(super) fn begin(vm: &Vm, package: &str) {
    vm.extension::<Loaded>().0.lock().insert(package.to_owned());
}

/// If code of a package may run.
pub(crate) fn is_loaded(vm: &Vm, package: &str) -> bool {
    vm.extension::<Loaded>().0.lock().contains(package)
}

/// Nothing starts a part of the package any more until somebody opens one of its activities.
pub(crate) fn stop(session: &Session, package: &str) {
    session.state::<Stopped>().0.lock().insert(package.to_owned());
}

/// If somebody has stopped a package. Its services do not start, and it hears no broadcasts.
pub(crate) fn is_stopped(session: &Session, package: &str) -> bool {
    session.state::<Stopped>().0.lock().contains(package)
}

/// A package can run again: somebody opens it, or it has another version.
pub(crate) fn allow(session: &Session, package: &str) {
    session.state::<Stopped>().0.lock().remove(package);
}

/// The next part of a package makes it ready again.
pub(super) fn forget(vm: &Vm, package: &str) {
    vm.extension::<Loaded>().0.lock().remove(package);
}

/// Lets a package be ready before its next part runs on the main thread. For those that are ready it does nothing.
pub(crate) fn prepare(env: &Env, package: &str) -> Result<(), Thrown> {
    let session = session(env);
    if is_stopped(&session, package) {
        return Err(env.throw_state(&format!("{package} is stopped. Open one of its activities first")));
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
