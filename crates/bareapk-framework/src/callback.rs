//! Java objects that are Rust closures: listeners, runnables and small subclasses of the platform's classes.

use std::collections::HashSet;
use std::sync::Arc;

use bareapk_vm::{ClassSpec, Env, Invocation, Peer, Ref, Thrown, Value};
use parking_lot::Mutex;

use crate::session::session;
use crate::{processes, services};

/// The field with the number of the closure.
const PEER: &str = "peer";

type Code = Box<dyn Fn(&Env, &Invocation<'_>) -> Result<Value, Thrown> + Send + Sync>;

struct Closure(Code);

/// The classes that exist, one for each interface.
#[derive(Default)]
struct Classes(Mutex<HashSet<String>>);

/// An object that implements an interface with one closure for all methods of it. The closure lives as long as the object.
pub(crate) fn callback(
    env: &Env,
    interface: &str,
    code: impl Fn(&Env, &Invocation<'_>) -> Result<Value, Thrown> + Send + Sync + 'static,
) -> Result<Ref, Thrown> {
    const OBJECT: &str = "java/lang/Object";
    let name = format!("com/android/internal/callback/{}", interface.replace('/', "_"));
    let spec = ClassSpec {
        name: &name,
        superclass: OBJECT,
        interfaces: &[interface],
        constructor_of: OBJECT,
        has_peer: true,
    };
    object(env, &spec, Box::new(code))
}

/// The same for an interface of the system that a part of the app gets, such as a connection to a service. That part can have a
/// process of its own, and then the object is a binder that other processes can call.
pub(crate) fn far_callback(
    env: &Env,
    interface: &str,
    code: impl Fn(&Env, &Invocation<'_>) -> Result<Value, Thrown> + Send + Sync + 'static,
) -> Result<Ref, Thrown> {
    if !processes::can_have_others(&session(env)) {
        return callback(env, interface, code);
    }
    binder(env, interface, code)
}

/// The binder of [`far_callback`], for an object that another process calls already.
pub(crate) fn binder(
    env: &Env,
    interface: &str,
    code: impl Fn(&Env, &Invocation<'_>) -> Result<Value, Thrown> + Send + Sync + 'static,
) -> Result<Ref, Thrown> {
    let name = format!("com/android/internal/far/{}", interface.replace('/', "_"));
    let spec = ClassSpec {
        name: &name,
        superclass: &services::unpacker(interface),
        interfaces: &[interface],
        constructor_of: services::BINDER,
        has_peer: true,
    };
    services::publish(env, object(env, &spec, Box::new(code))?, interface)
}

/// Makes an object of a class, and the class too when it does not exist yet.
fn object(env: &Env, spec: &ClassSpec<'_>, code: Code) -> Result<Ref, Thrown> {
    let classes = env.vm().extension::<Classes>();
    if !classes.0.lock().contains(spec.name) {
        make(env, &classes, spec)?;
    }
    let object = env.new_object(spec.name, "()V", ())?;
    let peer = Peer::new(env, Closure(code));
    env.set_field(object, PEER, peer.raw())?;
    free_with(env, object, peer.raw())?;
    Ok(object)
}

fn make(env: &Env, classes: &Classes, spec: &ClassSpec<'_>) -> Result<(), Thrown> {
    let run = |env: &Env, call: &Invocation<'_>| {
        let raw: i64 = env.field(call.this(), PEER)?;
        let closure = Peer::<Closure>::from_raw(env, raw);
        closure.ok_or_else(|| env.throw_state("the closure of a callback is gone"))?.0(env, call)
    };
    let made = env.make_class(spec, Arc::new(run)).map(|_| ());
    if let Err(thrown) = made {
        // Another thread was faster if the class is there now.
        env.catch(thrown);
        env.find_class(spec.name)?;
    }
    classes.0.lock().insert(spec.name.to_owned());
    Ok(())
}

/// Frees a Rust value when a Java object is dead.
pub(crate) fn free_with(env: &Env, object: Ref, raw: i64) -> Result<(), Thrown> {
    let class = "libcore/util/NativeAllocationRegistry";
    let free = Peer::<Closure>::finalizer(env);
    let registry = env.new_object(class, "(Ljava/lang/ClassLoader;JJ)V", (Ref::NULL, free, 64i64))?;
    let text = "(Ljava/lang/Object;J)Ljava/lang/Runnable;";
    env.call::<Ref>(registry, "registerNativeAllocation", text, (object, raw)).map(|_| ())
}
