//! Ends one package of a process that others share with it. On a phone `am force-stop` ends the process of an app. Here a tool
//! that controls the app runs beside it, and has to go on.

use std::collections::HashMap;

use bareapk_vm::{Env, Ref, Thrown, Value};
use parking_lot::Mutex;

use super::broadcasts::broadcasts;
use super::loading;
use super::services::services;
use super::stack;
use crate::callback::callback;
use crate::java;
use crate::services::{alarm, jobs, notification, tiles};
use crate::session::{Session, session};

/// Packages that end, and whether the main thread has done all that it had to do for them.
#[derive(Default)]
struct Ending(Mutex<HashMap<String, bool>>);

/// Takes away what a package shows and does. The last of it is gone a little later, see [`is_over`].
pub(crate) fn begin(env: &Env, package: &str) -> Result<(), Thrown> {
    let session = session(env);
    loading::stop(&session, package);
    env.vm().extension::<Ending>().0.lock().insert(package.to_owned(), false);
    services(env).stop_package(env, package)?;
    broadcasts(env).stop_package(package);
    clear(env, &session, package)?;
    stack(env).stop_package(env, package)?;
    // Messages for its services can wait since before.
    let own = package.to_owned();
    let last = callback(env, "java/lang/Runnable", move |env, _| {
        env.vm().extension::<Ending>().0.lock().insert(own.clone(), true);
        Ok(Value::Void)
    })?;
    let looper: Ref = env.call_static("android/os/Looper", "getMainLooper", "()Landroid/os/Looper;", ())?;
    let handler = env.new_object("android/os/Handler", "(Landroid/os/Looper;)V", (looper,))?;
    env.call::<bool>(handler, "post", "(Ljava/lang/Runnable;)Z", (last,)).map(drop)
}

/// Takes away what a package has planned and what it shows, after all its processes have ended.
pub(crate) fn remove(env: &Env, package: &str) -> Result<(), Thrown> {
    let session = session(env);
    broadcasts(env).stop_package(package);
    clear(env, &session, package)?;
    if session.processes.only_serves() && loading::is_loaded(env.vm(), package) {
        // It was here until now, and nothing of it runs here again.
        forget_objects(env, &session, package)?;
        loading::forget(env.vm(), package);
    }
    stack(env).drop_package(env, package)
}

/// The device keeps these for the app of the session, whoever has made them.
fn clear(env: &Env, session: &Session, package: &str) -> Result<(), Thrown> {
    if package == session.app.package() {
        alarm::clear(env);
        jobs::clear(env)?;
        notification::clear(env, session);
        tiles::tiles(env).stop(env)?;
    }
    Ok(())
}

/// If the last activity of a package is gone, and the main thread has no message for it any more.
pub(crate) fn is_over(env: &Env, package: &str) -> bool {
    let is_done = env.vm().extension::<Ending>().0.lock().get(package).copied().unwrap_or(true);
    is_done && !stack(env).has(package)
}

/// Lets the next start of a package begin anew, with another `Application` and with classes that remember nothing. Threads that
/// the package has started go on until they end by themselves.
pub(crate) fn forget(env: &Env, package: &str) -> Result<(), Thrown> {
    // Settings that are still to be written go to their files first. The platform keeps what the files say for the process.
    env.call_static::<()>("android/app/QueuedWork", "waitToFinish", "()V", ())?;
    forget_objects(env, &session(env), package)?;
    loading::forget(env.vm(), package);
    env.vm().extension::<Ending>().0.lock().remove(package);
    Ok(())
}

/// Takes away what the platform keeps of a package in this process: its `Application`, its classes, its settings and its providers.
fn forget_objects(env: &Env, session: &Session, package: &str) -> Result<(), Thrown> {
    let types = "()Landroid/app/ActivityThread;";
    let thread: Ref = env.call_static("android/app/ActivityThread", "currentActivityThread", types, ())?;
    let name = env.new_string(package)?;
    let remove = |map: Ref| {
        let types = "(Ljava/lang/Object;)Ljava/lang/Object;";
        env.call::<Ref>(map, "remove", types, (name,))
    };
    let application = remove(env.static_field("android/app/LoadedApk", "sApplications")?)?;
    let all: Ref = env.field(thread, "mAllApplications")?;
    env.call::<bool>(all, "remove", "(Ljava/lang/Object;)Z", (application,))?;
    for packages in ["mPackages", "mResourcePackages"] {
        remove(env.field(thread, packages)?)?;
    }
    let settings: Ref = env.static_field("android/app/ContextImpl", "sSharedPrefsCache")?;
    if !settings.is_null() {
        remove(settings)?;
    }
    for providers in ["mProviderMap", "mLocalProviders", "mLocalProvidersByName"] {
        remove_each(env, env.field(thread, providers)?, |_, record| {
            let info: Ref = env.field(env.field::<Ref>(record, "mHolder")?, "info")?;
            Ok(java::text_field(env, info, "packageName")?.as_deref() == Some(package))
        })?;
    }
    let types = "()Landroid/app/ApplicationLoaders;";
    let loaders: Ref = env.call_static("android/app/ApplicationLoaders", "getDefault", types, ())?;
    let mut folders = vec![format!("/data/data/{package}/"), format!("/data/user/0/{package}/")];
    folders.extend(session.package(package).map(|app| format!("{}/", app.dir)));
    let is_own = |path: &str| folders.iter().any(|folder| path.starts_with(folder.as_str()));
    remove_each(env, env.field(loaders, "mLoaders")?, |key, _| {
        // A loader for several files has all of them in its name.
        Ok(java::string(env, key)?.unwrap_or_default().split(':').any(is_own))
    })?;
    session.code.forget(is_own);
    Ok(())
}

/// Removes the entries of an `ArrayMap` that `is_wanted` chooses by their key and value.
fn remove_each(
    env: &Env,
    map: Ref,
    is_wanted: impl Fn(Ref, Ref) -> Result<bool, Thrown>,
) -> Result<(), Thrown> {
    let at = |name: &str, i: i32| env.call::<Ref>(map, name, "(I)Ljava/lang/Object;", (i,));
    for i in (0..env.call::<i32>(map, "size", "()I", ())?).rev() {
        if is_wanted(at("keyAt", i)?, at("valueAt", i)?)? {
            at("removeAt", i)?;
        }
    }
    Ok(())
}
