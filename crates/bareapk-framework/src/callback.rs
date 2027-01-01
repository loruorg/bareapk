//! Java objects that are Rust closures: listeners, runnables and small subclasses of the platform's classes.

use std::collections::HashSet;
use std::sync::Arc;

use bareapk_vm::{ClassSpec, Env, Invocation, Peer, Ref, Thrown, Value};
use parking_lot::Mutex;

/// The superclass of a callback, whose number names the closure.
const NUMBER: &str = "java/util/concurrent/atomic/AtomicLong";

type Code = Box<dyn Fn(&Env, &Invocation<'_>) -> Result<Value, Thrown> + Send + Sync>;

struct Closure(Code);

/// The classes that exist, one for each interface.
#[derive(Default)]
struct Classes(Mutex<HashSet<String>>);

/// An object that implements an interface with one closure for all methods of it. The closure lives as long as the object.
///
/// The class extends `AtomicLong`, whose value names the closure.
pub(crate) fn callback(
    env: &Env,
    interface: &str,
    code: impl Fn(&Env, &Invocation<'_>) -> Result<Value, Thrown> + Send + Sync + 'static,
) -> Result<Ref, Thrown> {
    let name = format!("com/bareapk/callback/{}", interface.replace('/', "_"));
    let classes = env.vm().extension::<Classes>();
    if !classes.0.lock().contains(&name) {
        make(env, &classes, &name, interface)?;
    }
    let object = env.new_object(&name, "()V", ())?;
    let peer = Peer::new(env, Closure(Box::new(code)));
    env.call::<()>(object, "set", "(J)V", (peer.raw(),))?;
    free_with(env, object, peer.raw())?;
    Ok(object)
}

fn make(env: &Env, classes: &Classes, name: &str, interface: &str) -> Result<(), Thrown> {
    let spec = ClassSpec { name, superclass: NUMBER, interfaces: &[interface], constructor_of: NUMBER };
    let run = |env: &Env, call: &Invocation<'_>| {
        let raw: i64 = env.call(call.this(), "get", "()J", ())?;
        let closure = Peer::<Closure>::from_raw(env, raw);
        closure.ok_or_else(|| env.throw_state("the closure of a callback is gone"))?.0(env, call)
    };
    let made = env.make_class(&spec, Arc::new(run)).map(|_| ());
    if let Err(thrown) = made {
        // Another thread was faster if the class is there now.
        env.catch(thrown);
        env.find_class(name)?;
    }
    classes.0.lock().insert(name.to_owned());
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
