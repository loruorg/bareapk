//! What `ServiceManager.getService` gives to an app: a `BinderProxy`, as on a phone. Each method of a service is an object of Java here, so a
//! caller that wants the interface gets the service itself and pays nothing for a parcel. Only a call by number goes through one.

use std::sync::OnceLock;

use bareapk_vm::{Env, Global, Peer, Ref, Thrown};

use super::program_call;
use crate::{java, services};

/// The native part of such a proxy.
struct Front {
    service: Global,
    /// The name of the interface, with dots.
    interface: String,
    /// The object that reads the parcels of calls by number.
    unpacker: OnceLock<Global>,
}

/// Makes the proxy of a service. It lives as long as the runtime, as the service does.
pub(crate) fn make(env: &Env, service: Ref, interface: &str) -> Result<Ref, Thrown> {
    let interface = interface.replace('/', ".");
    let front = Front { service: env.global(service), interface, unpacker: OnceLock::new() };
    let front = Peer::new(env, front);
    env.new_object("android/os/BinderProxy", "(J)V", (front.raw(),))
}

fn of(env: &Env, object: Ref) -> Result<Option<Peer<Front>>, Thrown> {
    if object.is_null() || !env.is_instance(object, env.find_class("android/os/BinderProxy")?) {
        return Ok(None);
    }
    Ok(Peer::from_raw(env, env.field::<i64>(object, "mNativeData")?))
}

/// The service behind a proxy of this file. `None` for all other objects.
pub(crate) fn behind(env: &Env, object: Ref) -> Result<Option<Ref>, Thrown> {
    Ok(of(env, object)?.map(|front| front.service.get(env)))
}

/// `BinderProxy.queryLocalInterface`, which finds nothing behind a binder of another process.
pub(super) fn local(env: &Env, this: Ref, interface: Ref) -> Result<Ref, Thrown> {
    let Some(front) = of(env, this)? else { return Ok(Ref::NULL) };
    let is_it = java::string(env, interface)?.is_some_and(|name| name == front.interface);
    Ok(if is_it { front.service.get(env) } else { Ref::NULL })
}

pub(super) fn interface(env: &Env, this: Ref) -> Result<Option<String>, Thrown> {
    Ok(of(env, this)?.map(|front| front.interface.clone()))
}

/// A call by number. `None` if the object is no proxy of this file.
pub(super) fn transact(
    env: &Env,
    this: Ref,
    code: i32,
    data: Ref,
    reply: Ref,
    flags: i32,
) -> Result<Option<bool>, Thrown> {
    let Some(front) = of(env, this)? else { return Ok(None) };
    let unpacker = match front.unpacker.get() {
        Some(known) => known.get(env),
        None => {
            let new = services::unpacker_of(env, front.service.get(env))?;
            front.unpacker.get_or_init(|| env.global(new)).get(env)
        }
    };
    if data.is_null() {
        return Err(env.throw_null("data"));
    }
    program_call::execute(env, unpacker, code, data, reply, flags).map(Some)
}
