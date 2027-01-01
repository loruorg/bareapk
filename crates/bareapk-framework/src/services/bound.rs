//! Services of the app that the system itself binds, for example a tile or a service for accessibility.

use std::sync::Arc;

use bareapk_apk::manifest::Component;
use bareapk_vm::{Env, Global, Ref, Thrown, Value};

use super::activity::services;
use crate::callback::far_callback;
use crate::session::Session;

/// `Context.BIND_AUTO_CREATE`.
const BIND_AUTO_CREATE: i64 = 1;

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

impl Bound {
    /// Starts a service and holds it. `connected` gets its binder when it is there.
    pub fn new(
        env: &Env,
        intent: Ref,
        connected: impl Fn(&Env, Ref) -> Result<(), Thrown> + Send + Sync + 'static,
    ) -> Result<Self, Thrown> {
        let connection = far_callback(env, "android/app/IServiceConnection", move |env, call| {
            if call.method().name() == "connected" {
                let binder: Ref = call.get(env, 1)?;
                if !binder.is_null() {
                    connected(env, binder)?;
                }
                return Ok(Value::Void);
            }
            // `asBinder`, in an app with one process. Nobody needs one there.
            Ok(Value::Ref(Ref::NULL))
        })?;
        let held = Arc::new(env.global(connection));
        services::services(env).bind(env, intent, None, connection, BIND_AUTO_CREATE)?;
        Ok(Self(held))
    }

    pub fn end(self, env: &Env) -> Result<(), Thrown> {
        services::services(env).unbind(env, self.0.get(env), None).map(|_| ())
    }
}
