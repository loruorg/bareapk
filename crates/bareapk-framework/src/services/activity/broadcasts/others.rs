//! Broadcasts between the processes of the app. The first one has all receivers that code has added, and the order of the
//! broadcasts. A receiver of the manifest runs in the process that it names.

use std::sync::Arc;

use bareapk_vm::{Env, Ref, Thrown};

use super::{Options, Outcome, Sender, Target, broadcasts, exist};
use crate::java;
use crate::natives::os::remote;
use crate::processes::{Errand, FIRST};
use crate::services::given::binder_of;
use crate::session::session;

fn write_text(env: &Env, parcel: Ref, text: Option<&str>) -> Result<(), Thrown> {
    env.call(parcel, "writeString", "(Ljava/lang/String;)V", (java::text(env, text)?,))
}

fn read_text(env: &Env, parcel: Ref) -> Result<Option<String>, Thrown> {
    java::string(env, env.call(parcel, "readString", "()Ljava/lang/String;", ())?)
}

fn write_int(env: &Env, parcel: Ref, value: i32) -> Result<(), Thrown> {
    env.call(parcel, "writeInt", "(I)V", (value,))
}

fn read_int(env: &Env, parcel: Ref) -> Result<i32, Thrown> {
    env.call(parcel, "readInt", "()I", ())
}

fn write_outcome(env: &Env, parcel: Ref, outcome: &Outcome) -> Result<(), Thrown> {
    write_int(env, parcel, outcome.code)?;
    write_text(env, parcel, outcome.data.as_deref())?;
    let extras = outcome.extras.as_ref().map_or(Ref::NULL, |extras| extras.get(env));
    env.call(parcel, "writeBundle", "(Landroid/os/Bundle;)V", (extras,))
}

fn read_outcome(env: &Env, parcel: Ref) -> Result<Outcome, Thrown> {
    let (code, data) = (read_int(env, parcel)?, read_text(env, parcel)?);
    let extras: Ref = env.call(parcel, "readBundle", "()Landroid/os/Bundle;", ())?;
    Ok(Outcome { code, data, extras: extras.non_null().map(|extras| Arc::new(env.global(extras))) })
}

/// Lets the first process send a broadcast.
pub(super) fn send(env: &Env, intent: Ref, options: &Options) -> Result<(), Thrown> {
    let thread = options.thread.non_null().unwrap_or_else(|| super::super::stack(env).thread(env));
    let packed = remote::pack(env, |parcel| {
        java::write_to(env, parcel, intent)?;
        write_text(env, parcel, options.mime.as_deref())?;
        for object in [options.result_to, thread] {
            let types = "(Landroid/os/IBinder;)V";
            env.call::<()>(parcel, "writeStrongBinder", types, (binder_of(env, object),))?;
        }
        write_outcome(env, parcel, &options.outcome)?;
        write_int(env, parcel, options.ordered.into())?;
        write_int(env, parcel, options.sticky.into())?;
        for names in [&options.permissions, &options.excluded] {
            let names = env.new_string_array(names)?;
            env.call::<()>(parcel, "writeStringArray", "([Ljava/lang/String;)V", (names,))?;
        }
        write_int(env, parcel, (options.from == Sender::System).into())
    })?;
    session(env).processes.ask_first(Errand::Broadcast(packed)).map_err(|why| env.throw_state(&why))
}

/// Sends what [`send`] of another process has packed.
pub(crate) fn take(env: &Env, parcel: Ref) -> Result<(), Thrown> {
    let interface = |class: &str| -> Result<Ref, Thrown> {
        let binder: Ref = env.call(parcel, "readStrongBinder", "()Landroid/os/IBinder;", ())?;
        let types = format!("(Landroid/os/IBinder;)L{class};");
        env.call_static(&format!("{class}$Stub"), "asInterface", &types, (binder,))
    };
    let names = || java::strings(env, env.call(parcel, "createStringArray", "()[Ljava/lang/String;", ())?);
    let intent = java::read_from(env, parcel, "android/content/Intent")?;
    let options = Options {
        mime: read_text(env, parcel)?,
        result_to: interface("android/content/IIntentReceiver")?,
        thread: interface("android/app/IApplicationThread")?,
        outcome: read_outcome(env, parcel)?,
        ordered: read_int(env, parcel)? != 0,
        sticky: read_int(env, parcel)? != 0,
        permissions: names()?,
        excluded: names()?,
        from: if read_int(env, parcel)? != 0 { Sender::System } else { Sender::App },
    };
    broadcasts(env).send(env, intent, options).map(drop)
}

/// A broadcast for a receiver of the manifest in another process. `info` is its `ActivityInfo`.
pub(super) fn pack(
    env: &Env,
    intent: Ref,
    info: Ref,
    outcome: &Outcome,
    ordered: bool,
) -> Result<Errand, Thrown> {
    let packed = remote::pack(env, |parcel| {
        java::write_to(env, parcel, intent)?;
        java::write_to(env, parcel, info)?;
        write_outcome(env, parcel, outcome)?;
        write_int(env, parcel, ordered.into())
    })?;
    Ok(Errand::Receive(packed))
}

/// Runs the receiver that [`pack`] of the first process has named. Its answer goes there by `finishReceiver`.
pub(crate) fn receive(env: &Env, parcel: Ref) -> Result<(), Thrown> {
    let intent = java::read_from(env, parcel, "android/content/Intent")?;
    let info = java::read_from(env, parcel, "android/content/pm/ActivityInfo")?;
    let outcome = read_outcome(env, parcel)?;
    let ordered = read_int(env, parcel)? != 0;
    broadcasts(env).deliver_declared(env, intent, info, &outcome, ordered)
}

/// A process has ended or could not start. What its receiver of the manifest has now goes on without it.
pub(crate) fn ended(env: &Env, process: &str, number: u64) -> Result<(), Thrown> {
    if session(env).other().is_some() || !exist(env.vm()) {
        return Ok(());
    }
    let all = broadcasts(env);
    let is_its = |target: &Target| match target {
        Target::Manifest(d) => d.process.as_deref().map_or(number == FIRST, |own| own == process),
        Target::Registered(_) => false,
    };
    if all.waits_for(is_its) { all.skip(env) } else { Ok(()) }
}
