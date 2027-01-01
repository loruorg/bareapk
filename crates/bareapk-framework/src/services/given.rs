//! Interfaces that a part of the app gives to a service, such as listeners and receivers.

use std::sync::Arc;

use bareapk_vm::{Env, Global, Ref};

/// One of them. Another process hands over a new object around the same binder in each call, so only the binder tells two of them
/// apart.
#[derive(Clone)]
pub(crate) struct Given {
    object: Arc<Global>,
    binder: Arc<Global>,
}

/// The binder of an interface. It calls Java code, so no lock may be held. An object without a binder stands for itself: it never
/// leaves its process.
pub(crate) fn binder_of(env: &Env, object: Ref) -> Ref {
    if object.is_null() {
        return object;
    }
    let binder: Ref = env.call(object, "asBinder", "()Landroid/os/IBinder;", ()).unwrap_or_else(|thrown| {
        env.catch(thrown);
        Ref::NULL
    });
    if binder.is_null() { object } else { binder }
}

impl Given {
    pub fn new(env: &Env, object: Ref) -> Self {
        let binder = Arc::new(env.global(binder_of(env, object)));
        Self { object: Arc::new(env.global(object)), binder }
    }

    /// The interface, to call it.
    pub fn get(&self, env: &Env) -> Ref {
        self.object.get(env)
    }

    /// If this is its binder, as [`binder_of`] gives it.
    pub fn has(&self, env: &Env, binder: Ref) -> bool {
        self.binder.get(env) == binder
    }

    pub fn is(&self, env: &Env, other: &Self) -> bool {
        self.has(env, other.binder.get(env))
    }
}
