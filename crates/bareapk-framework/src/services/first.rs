//! The way from another process to the services, for Rust code. The screens of the system have a process of their own beside the
//! app, and what they show and change belongs to the services in the first one.

use std::sync::Arc;

use bareapk_vm::{Env, Ref, Thrown, Vm};

use crate::java;
use crate::natives::os::{binder, remote};
use crate::session::session;

/// Runs something where the services are: here, or on this thread in the runtime of the first process. Objects cannot go along.
pub(crate) fn at_first<R>(env: &Env, run: impl FnOnce(&Env) -> Result<R, Thrown>) -> Result<R, Thrown> {
    let own = session(env);
    if own.other().is_none() {
        return run(env);
    }
    let first = own.processes.first_runtime().ok_or_else(|| env.throw_state("the services have ended"))?;
    there(env, &first, run)
}

/// Runs something on this thread in the runtime of another process.
fn there<R>(env: &Env, vm: &Arc<Vm>, run: impl FnOnce(&Env) -> Result<R, Thrown>) -> Result<R, Thrown> {
    let done = env.blocking(|| {
        let there = vm.attach_java("screen", true).map_err(|e| e.to_string())?;
        run(&there).map_err(|thrown| there.describe(there.catch(thrown)))
    });
    done.map_err(|why| env.throw_state(&why))
}

/// Runs something where the caller of a service is. Its thread waits for the answer meanwhile.
pub(crate) fn at_caller<R>(env: &Env, run: impl FnOnce(&Env) -> Result<R, Thrown>) -> Result<R, Thrown> {
    match session(env).processes.runtime(binder::calling_pid(env)) {
        Some(vm) => there(env, &vm, run),
        None => run(env),
    }
}

/// A copy of a `Parcelable` of the services. `make` finds it there, and can give null.
pub(crate) fn from_first(
    env: &Env,
    class: &str,
    make: impl FnOnce(&Env) -> Result<Ref, Thrown>,
) -> Result<Ref, Thrown> {
    if session(env).other().is_none() {
        return make(env);
    }
    let packed = at_first(env, |env| {
        let Some(object) = make(env)?.non_null() else { return Ok(None) };
        remote::pack(env, |parcel| java::write_to(env, parcel, object)).map(Some)
    })?;
    packed.map_or(Ok(Ref::NULL), |packed| {
        remote::unpack(env, packed, |parcel| java::read_from(env, parcel, class))
    })
}
