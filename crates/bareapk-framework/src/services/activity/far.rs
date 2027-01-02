//! Connections between the processes of the app: one of them binds a service that runs in another one.
//!
//! The process with the service has it in its own list, as for a connection of its own. What it calls there is the
//! `IServiceConnection` of the other process, so the binder of the service goes straight to the one who asked.

use std::sync::Arc;

use bareapk_os::binder::Packed;
use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::loading;
use super::services::{Ask, BIND_AUTO_CREATE, services};
use crate::java;
use crate::natives::os::remote;
use crate::processes::Errand;
use crate::services::alarm;
use crate::session::session;

/// A connection of this process to a service in another one.
#[derive(Clone)]
struct Sent {
    connection: Arc<Global>,
    process: String,
    class: String,
    instance: Option<String>,
    /// `ComponentName` of the service.
    name: Arc<Global>,
    intent: Arc<Global>,
    flags: i64,
    /// The service is there, or will be when its process is. One that is switched off does not come back.
    is_alive: bool,
}

impl Sent {
    fn is_like(&self, env: &Env, other: &Self) -> bool {
        (&self.process, &self.class) == (&other.process, &other.class)
            && self.connection.get(env) == other.connection.get(env)
    }
}

/// The service that a connection is for.
pub(super) struct Target<'a> {
    pub process: &'a str,
    pub class: &'a str,
    /// `ComponentName`.
    pub name: Ref,
    /// The name of the instance, for an isolated service.
    pub instance: Option<&'a str>,
}

#[derive(Default)]
struct Far {
    sent: Mutex<Vec<Sent>>,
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

/// Binds a service in another process. None for a connection that no other process can call.
pub(super) fn bind(
    env: &Env,
    to: &Target<'_>,
    intent: Ref,
    connection: Ref,
    flags: i64,
) -> Result<Option<Errand>, Thrown> {
    let binder = binder_of(env, connection)?;
    if binder.is_null() {
        return Ok(None);
    }
    let own = session(env).process.clone();
    let packed = remote::pack(env, |parcel| {
        java::write_to(env, parcel, intent)?;
        env.call::<()>(parcel, "writeStrongBinder", "(Landroid/os/IBinder;)V", (binder,))?;
        env.call::<()>(parcel, "writeLong", "(J)V", (flags,))?;
        for text in [to.instance, Some(&*own)] {
            env.call::<()>(parcel, "writeString", "(Ljava/lang/String;)V", (java::text(env, text)?,))?;
        }
        Ok(())
    })?;
    let copy = env.new_object("android/content/Intent", "(Landroid/content/Intent;)V", (intent,))?;
    let new = Sent {
        connection: Arc::new(env.global(connection)),
        process: to.process.to_owned(),
        class: to.class.to_owned(),
        instance: to.instance.map(str::to_owned),
        name: Arc::new(env.global(to.name)),
        intent: Arc::new(env.global(copy)),
        flags,
        is_alive: true,
    };
    let far = env.vm().extension::<Far>();
    let mut sent = far.sent.lock();
    match sent.iter_mut().find(|s| s.is_like(env, &new)) {
        Some(known) => known.is_alive = true,
        None => sent.push(new),
    }
    Ok(Some(Errand::Bind(packed)))
}

/// A service is switched off, so its connections are not bound again when its process ends.
pub(super) fn switched_off(env: &Env, package: &str, class: &str) -> Result<(), Thrown> {
    let far = env.vm().extension::<Far>();
    for one in far.sent.lock().iter_mut().filter(|one| one.class == class) {
        if java::text_field(env, one.name.get(env), "mPackage")?.as_deref() == Some(package) {
            one.is_alive = false;
        }
    }
    Ok(())
}

/// Ends the bindings of a connection in other processes, or only those to one service. Gives an errand for each service and the process
/// that it is for.
pub(super) fn unbind(
    env: &Env,
    connection: Ref,
    only: Option<&str>,
) -> Result<Vec<(String, Errand)>, Thrown> {
    let far = env.vm().extension::<Far>();
    let is_it =
        |s: &mut Sent| only.is_none_or(|class| s.class == class) && s.connection.get(env) == connection;
    let gone: Vec<_> = far.sent.lock().extract_if(.., is_it).collect();
    if gone.is_empty() {
        return Ok(vec![]);
    }
    let binder = binder_of(env, connection)?;
    let errand = |Sent { process, class, .. }| {
        let packed = remote::pack(env, |parcel| {
            env.call::<()>(parcel, "writeStrongBinder", "(Landroid/os/IBinder;)V", (binder,))?;
            env.call(parcel, "writeString", "(Ljava/lang/String;)V", (env.new_string(&class)?,))
        })?;
        Ok((process, Errand::Unbind(packed)))
    };
    gone.into_iter().map(errand).collect()
}

/// A process with services for this one has ended. They are bound again after the time that `wait` gives for a class. None stands for
/// a service that does not come back.
pub(super) fn ended(env: &Env, process: &str, wait: impl Fn(&str) -> Option<i64>) -> Result<(), Thrown> {
    let far = env.vm().extension::<Far>();
    let all: Vec<Sent> =
        far.sent.lock().iter().filter(|s| s.process == process && s.is_alive).cloned().collect();
    let session = session(env);
    for one in all {
        let package = java::text_field(env, one.name.get(env), "mPackage")?;
        let is_stopped = package.is_some_and(|package| loading::is_stopped(&session, &package));
        match wait(&one.class).filter(|_| !is_stopped) {
            None => give_up(env, &one)?,
            Some(wait) if one.flags & BIND_AUTO_CREATE != 0 => {
                alarm::after(env, wait, move |env| bind_again(env, &one));
            }
            // It hears of the service when somebody else starts it.
            Some(_) => {}
        }
    }
    Ok(())
}

fn bind_again(env: &Env, one: &Sent) -> Result<(), Thrown> {
    // The app can have given it up meanwhile.
    if !env.vm().extension::<Far>().sent.lock().iter().any(|s| s.is_like(env, one)) {
        return Ok(());
    }
    let (name, instance) = (one.name.get(env), one.instance.as_deref());
    let to = Target { process: &one.process, class: &one.class, name, instance };
    if let Some(errand) = bind(env, &to, one.intent.get(env), one.connection.get(env), one.flags)? {
        services(env).send(env, &one.process, errand);
    }
    Ok(())
}

/// The process has ended. The others hear it from the binders of its connections, and nothing of theirs is bound again for it.
pub(super) fn forget_all(env: &Env) {
    let far = env.vm().extension::<Far>();
    let gone = (std::mem::take(&mut *far.sent.lock()), std::mem::take(&mut *far.taken.lock()));
    drop(gone);
}

/// A process could not start, so nobody answers the connections to it.
pub(crate) fn lost(env: &Env, process: &str) -> Result<(), Thrown> {
    ended(env, process, |_| None)
}

/// Tells a connection that its service does not come back.
fn give_up(env: &Env, one: &Sent) -> Result<(), Thrown> {
    env.vm().extension::<Far>().sent.lock().retain(|s| !s.is_like(env, one));
    let text = "(Landroid/content/ComponentName;Landroid/os/IBinder;Z)V";
    env.call(one.connection.get(env), "connected", text, (one.name.get(env), Ref::NULL, true))
}

/// Binds a service of this process for a connection of another one. The parcel has the rest that [`bind`] has packed.
pub(crate) fn take_bind(env: &Env, intent: Ref, parcel: Ref) -> Result<(), Thrown> {
    let binder: Ref = env.call(parcel, "readStrongBinder", "()Landroid/os/IBinder;", ())?;
    let flags: i64 = env.call(parcel, "readLong", "()J", ())?;
    let text = || java::string(env, env.call(parcel, "readString", "()Ljava/lang/String;", ())?);
    let (instance, from) = (text()?, text()?);
    if binder.is_null() {
        // The process that has asked is gone.
        return Ok(());
    }
    let connection = connection_of(env, binder)?;
    let asked = Ask { mime: None, flags, from: from.as_deref(), instance: instance.as_deref() };
    if services(env).bind(env, intent, connection, &asked)? == 0 {
        session(env).log_error("ActivityManager", "another process binds a service that is not there");
    }
    Ok(())
}

/// Ends the binding of a connection of another process to one service.
pub(crate) fn take_unbind(env: &Env, parcel: Ref) -> Result<(), Thrown> {
    let binder: Ref = env.call(parcel, "readStrongBinder", "()Landroid/os/IBinder;", ())?;
    let class = java::string(env, env.call(parcel, "readString", "()Ljava/lang/String;", ())?)?;
    let far = env.vm().extension::<Far>();
    let known = far.taken.lock().iter().find(|(known, _)| known.get(env) == binder).map(|(_, c)| c.clone());
    let Some(connection) = known else { return Ok(()) };
    services(env).unbind(env, connection.get(env), class.as_deref())?;
    // A connection that came for several services stays until the last one.
    if services(env).is_bound_by(env, connection.get(env)) { Ok(()) } else { forget(env, binder) }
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
    let of = Arc::downgrade(&pair.0);
    far.taken.lock().push(pair);
    // A process that ends unbinds nothing any more.
    remote::when_gone(env, binder, move |env| {
        // Without the list nobody has the connection, and this must not keep it.
        let Some(of) = of.upgrade() else { return };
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
