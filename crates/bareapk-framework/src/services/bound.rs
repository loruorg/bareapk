//! Services of the app that the system itself binds, for example a tile or a service for accessibility.

use std::sync::Arc;

use bareapk_apk::manifest::Component;
use bareapk_vm::{Env, Global, Ref, Thrown, Value};

use super::activity::services;
use crate::callback::far_callback;
use crate::java;
use crate::session::Session;

/// A connection that holds a service.
pub(crate) struct Bound(Arc<Global>);

/// The services of the manifest that answer an action.
pub(crate) fn components<'a>(session: &'a Session, action: &'a str) -> impl Iterator<Item = &'a Component> {
    let app = &session.app;
    let answers = move |c: &&Component| c.filters.iter().any(|f| f.actions.iter().any(|a| a == action));
    app.manifest.services.iter().filter(answers).filter(|c| app.is_enabled(c))
}

/// An intent for a component of the app.
pub(crate) fn intent_for(env: &Env, session: &Session, action: &str, class: &str) -> Result<Ref, Thrown> {
    let action = env.new_string(action)?;
    let intent = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (action,))?;
    let names = (env.new_string(session.app.package())?, env.new_string(class)?);
    let types = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
    env.call::<Ref>(intent, "setClassName", types, names)?;
    Ok(intent)
}

/// The application object of the app.
pub(crate) fn application(env: &Env) -> Result<Ref, Thrown> {
    env.call_static("android/app/ActivityThread", "currentApplication", "()Landroid/app/Application;", ())
}

/// A context with the resources of a package. The process of a service need not be one of that package.
pub(crate) fn context_of(env: &Env, package: &str) -> Result<Ref, Thrown> {
    const THREAD: &str = "android/app/ActivityThread";
    let thread: Ref =
        env.call_static(THREAD, "currentActivityThread", "()Landroid/app/ActivityThread;", ())?;
    let system: Ref = env.call(thread, "getSystemContext", "()Landroid/app/ContextImpl;", ())?;
    let types = "(Ljava/lang/String;I)Landroid/content/Context;";
    env.call(system, "createPackageContext", types, (env.new_string(package)?, 0))
}

/// The running application if it is that of a package. A first process that only serves has that of the system.
pub(crate) fn application_of(env: &Env, package: &str) -> Result<Option<Ref>, Thrown> {
    let app = application(env)?;
    if app.is_null() {
        return Ok(None);
    }
    let name: Ref = env.call(app, "getPackageName", "()Ljava/lang/String;", ())?;
    Ok((java::string(env, name)?.as_deref() == Some(package)).then_some(app))
}

/// The `Resources` of a package.
pub(crate) fn resources_of(env: &Env, package: &str) -> Result<Ref, Thrown> {
    let context = match application_of(env, package)? {
        Some(own) => own,
        None => context_of(env, package)?,
    };
    env.call(context, "getResources", "()Landroid/content/res/Resources;", ())
}

impl Bound {
    /// Starts a service and holds it. `connected` gets its binder when it is there.
    pub fn new(
        env: &Env,
        intent: Ref,
        connected: impl Fn(&Env, Ref) -> Result<(), Thrown> + Send + Sync + 'static,
    ) -> Result<Self, Thrown> {
        Self::that_ends(env, intent, connected, |_, _| Ok(()))
    }

    /// The same for a service that is to be there always. `ended` hears when it is gone with its process, and if that was because
    /// somebody has stopped the app. Then the connection is over.
    pub fn that_ends(
        env: &Env,
        intent: Ref,
        connected: impl Fn(&Env, Ref) -> Result<(), Thrown> + Send + Sync + 'static,
        ended: impl Fn(&Env, bool) -> Result<(), Thrown> + Send + Sync + 'static,
    ) -> Result<Self, Thrown> {
        let connection = far_callback(env, "android/app/IServiceConnection", move |env, call| {
            if call.method().name() == "connected" {
                let binder: Ref = call.get(env, 1)?;
                if binder.is_null() {
                    ended(env, call.get(env, 2)?)?;
                } else {
                    connected(env, binder)?;
                }
                return Ok(Value::Void);
            }
            // `asBinder`, in an app with one process. Nobody needs one there.
            Ok(Value::Ref(Ref::NULL))
        })?;
        let held = Arc::new(env.global(connection));
        let ask = services::Ask::plain(services::BIND_AUTO_CREATE);
        services::services(env).bind(env, intent, connection, &ask)?;
        Ok(Self(held))
    }

    pub fn end(self, env: &Env) -> Result<(), Thrown> {
        services::services(env).unbind(env, self.0.get(env), None).map(|_| ())
    }
}
