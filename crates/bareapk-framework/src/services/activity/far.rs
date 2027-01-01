//! Connections between the processes of the app: one of them binds a service that runs in another one.
//!
//! The process with the service has it in its own list, as for a connection of its own. What it calls there is the
//! `IServiceConnection` of the other process, so the binder of the service goes straight to the one who asked.

use std::sync::Arc;

use bareapk_os::binder::Packed;
use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::services::services;
use crate::java;
use crate::natives::os::remote;
use crate::processes::Errand;
use crate::session::session;

#[derive(Default)]
struct Far {
    /// Connections of this process, each with the name of a process that has a service for it.
    sent: Mutex<Vec<(Arc<Global>, String)>>,
    /// Connections of other processes: the binder, and the `IServiceConnection` for it.
    taken: Mutex<Vec<(Arc<Global>, Arc<Global>)>>,
}

fn binder_of(env: &Env, connection: Ref) -> Result<Ref, Thrown> {
    env.call(connection, "asBinder", "()Landroid/os/IBinder;", ())
}

/// An errand with an intent alone.
pub(super) fn intent(env: &Env, intent: Ref, errand: fn(Packed) -> Errand) -> Result<Errand, Thrown> {
    remote::pack(env, |parcel| java::write_to(env, parcel, intent)).map(errand)
}

/// Binds a service in another process.
pub(super) fn bind(
    env: &Env,
    process: &str,
    intent: Ref,
    connection: Ref,
    flags: i64,
) -> Result<Errand, Thrown> {
    let binder = binder_of(env, connection)?;
    let packed = remote::pack(env, |parcel| {
        java::write_to(env, parcel, intent)?;
        env.call::<()>(parcel, "writeStrongBinder", "(Landroid/os/IBinder;)V", (binder,))?;
        env.call(parcel, "writeLong", "(J)V", (flags,))
    })?;
    let object = Arc::new(env.global(connection));
    let far = env.vm().extension::<Far>();
    let mut sent = far.sent.lock();
    if !sent.iter().any(|(known, to)| to == process && known.get(env) == connection) {
        sent.push((object, process.to_owned()));
    }
    Ok(Errand::BindService(packed))
}

/// Ends the bindings of a connection in other processes. Gives an errand for each process that has one.
pub(super) fn unbind(env: &Env, connection: Ref) -> Result<Vec<(String, Errand)>, Thrown> {
    let far = env.vm().extension::<Far>();
    let is_it = |known: &mut (Arc<Global>, String)| known.0.get(env) == connection;
    let gone: Vec<_> = far.sent.lock().extract_if(.., is_it).collect();
    if gone.is_empty() {
        return Ok(vec![]);
    }
    let binder = binder_of(env, connection)?;
    let write = |parcel| env.call(parcel, "writeStrongBinder", "(Landroid/os/IBinder;)V", (binder,));
    let errand = |(_, process)| Ok((process, Errand::UnbindService(remote::pack(env, write)?)));
    gone.into_iter().map(errand).collect()
}

/// Binds a service of this process for a connection of another one. The parcel has the binder of the connection, and its flags.
pub(crate) fn take_bind(env: &Env, intent: Ref, parcel: Ref) -> Result<(), Thrown> {
    let binder: Ref = env.call(parcel, "readStrongBinder", "()Landroid/os/IBinder;", ())?;
    let flags: i64 = env.call(parcel, "readLong", "()J", ())?;
    if binder.is_null() {
        // The process that has asked is gone.
        return Ok(());
    }
    let connection = connection_of(env, binder)?;
    if services(env).bind(env, intent, None, connection, flags)? == 0 {
        session(env).log_error("ActivityManager", "another process binds a service that is not there");
    }
    Ok(())
}

pub(crate) fn take_unbind(env: &Env, parcel: Ref) -> Result<(), Thrown> {
    let binder: Ref = env.call(parcel, "readStrongBinder", "()Landroid/os/IBinder;", ())?;
    forget(env, binder)
}

/// The same object for the same connection, as the list of services compares them.
fn connection_of(env: &Env, binder: Ref) -> Result<Ref, Thrown> {
    let far = env.vm().extension::<Far>();
    let known = far.taken.lock().iter().find(|(known, _)| known.get(env) == binder).map(|(_, c)| c.clone());
    if let Some(known) = known {
        return Ok(known.get(env));
    }
    let text = "(Landroid/os/IBinder;)Landroid/app/IServiceConnection;";
    let connection: Ref =
        env.call_static("android/app/IServiceConnection$Stub", "asInterface", text, (binder,))?;
    let pair = (Arc::new(env.global(binder)), Arc::new(env.global(connection)));
    let of = pair.0.clone();
    far.taken.lock().push(pair);
    // A process that ends unbinds nothing any more.
    remote::when_gone(env, binder, move |env| {
        if let Err(thrown) = forget(env, of.get(env)) {
            let why = env.describe(env.catch(thrown));
            session(env)
                .log_error("ActivityManager", &format!("a connection of a process that ended stays: {why}"));
        }
    })?;
    Ok(connection)
}

fn forget(env: &Env, binder: Ref) -> Result<(), Thrown> {
    let far = env.vm().extension::<Far>();
    let gone = {
        let mut taken = far.taken.lock();
        let at = taken.iter().position(|(known, _)| known.get(env) == binder);
        at.map(|at| taken.swap_remove(at))
    };
    match gone {
        Some((_, connection)) => services(env).unbind(env, connection.get(env), None).map(drop),
        None => Ok(()),
    }
}
