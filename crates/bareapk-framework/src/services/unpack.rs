//! Calls of other processes to services that cannot unpack them. An app with one process has its services without the class of the
//! platform for that, because it would make each start longer. A tool beside the app can call them all the same, and then each of
//! them gets an object in front of it that has the class.

use std::sync::Arc;

use bareapk_vm::{Env, Global, Ref, Thrown, Weak};
use parking_lot::Mutex;

use crate::callback;

/// The services that somebody has called so far, with the objects in front of them.
#[derive(Default)]
struct Fronts(Mutex<Vec<(Weak, Arc<Global>)>>);

/// The object that unpacks calls for this binder: another one for a service without the class, and for all others the binder itself.
pub(crate) fn front_of(env: &Env, binder: Ref) -> Result<Ref, Thrown> {
    let class = env.class_of(binder);
    let has_none = class.superclass().is_some_and(|class| class.descriptor() == b"Landroid/os/Binder;");
    if !has_none || !class.descriptor().starts_with(b"Lcom/bareapk/service/") {
        return Ok(binder);
    }
    let fronts = env.vm().extension::<Fronts>();
    let known =
        fronts.0.lock().iter().find(|(of, _)| of.get(env) == Some(binder)).map(|(_, front)| front.clone());
    if let Some(known) = known {
        return Ok(known.get(env));
    }
    let Some(interface) = class.interfaces().next().map(|interface| interface.name().replace('.', "/"))
    else {
        return Ok(binder);
    };
    // The caller holds the service during a call, and nobody else needs the front.
    let service = env.weak(binder);
    let front = callback::binder(env, &interface, move |env, call| {
        call.on(env, service.get(env).unwrap_or(Ref::NULL))
    })?;
    let new = (env.weak(binder), Arc::new(env.global(front)));
    let gone: Vec<_> = {
        let mut all = fronts.0.lock();
        let gone = all.extract_if(.., |(of, _)| of.get(env).is_none()).collect();
        all.push(new);
        gone
    };
    drop(gone);
    Ok(front)
}
