//! A thread that carries events of media objects into Java code. The main thread of the app cannot do it, because it may wait
//! for the very event.

use std::collections::VecDeque;
use std::sync::{Arc, Weak};
use std::time::Duration;

use bareapk_vm::{Env, Global, Ref, Thrown, Vm};
use parking_lot::{Condvar, Mutex, ReentrantMutex};

use crate::natives::os::binder;

type Job = Box<dyn FnOnce(&Env) -> Result<(), Thrown> + Send>;

/// The thread ends when nothing has happened for this long.
const LINGER: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Queue {
    state: Mutex<(VecDeque<Job>, bool)>,
    changed: Condvar,
    /// Whoever has it carries the events, one after the other.
    turn: ReentrantMutex<()>,
}

/// The place of the queue in the extensions of a runtime.
#[derive(Default)]
struct Slot(Arc<Queue>);

/// Runs a job on the thread for events, after all that came before.
pub(super) fn post(vm: &Arc<Vm>, job: impl FnOnce(&Env) -> Result<(), Thrown> + Send + 'static) {
    let queue = vm.extension::<Slot>().0.clone();
    let mut state = queue.state.lock();
    state.0.push_back(Box::new(job));
    if !state.1 {
        let (own, vm) = (queue.clone(), Arc::downgrade(vm));
        let thread = std::thread::Builder::new().name("media events".into());
        state.1 = thread.spawn(move || run(&own, &vm)).is_ok();
    }
    drop(state);
    queue.changed.notify_all();
}

fn run(queue: &Queue, vm: &Weak<Vm>) {
    let attached = vm.upgrade().and_then(|vm| binder::attach(&vm).ok());
    let Some(env) = attached else {
        queue.state.lock().1 = false;
        return;
    };
    loop {
        let has_more = env.blocking(|| {
            let mut state = queue.state.lock();
            while state.0.is_empty() {
                if queue.changed.wait_for(&mut state, LINGER).timed_out() && state.0.is_empty() {
                    state.1 = false;
                    return false;
                }
            }
            true
        });
        if !has_more {
            return;
        }
        env.round(|| queue.empty(&env));
    }
}

/// Carries all events that wait now, on this thread. A call of the app ends with this when its own events must be in the
/// order that they have on a phone, before anything that the app does next.
pub(super) fn deliver(env: &Env) {
    env.vm().extension::<Slot>().0.empty(env);
}

impl Queue {
    fn empty(&self, env: &Env) {
        let _turn = env.blocking(|| self.turn.lock());
        loop {
            let job = self.state.lock().0.pop_front();
            let Some(job) = job else { return };
            if let Err(thrown) = job(env) {
                // The app never sees an exception from here, but its log does.
                let text = env.describe(env.catch(thrown));
                crate::session::session(env).log_error("Media", &format!("an event was lost: {text}"));
            }
        }
    }
}

/// A Java object that hears about events, through a static method of its class with the usual five arguments. The weak
/// reference of the object goes along.
pub(super) struct Listener {
    vm: Weak<Vm>,
    class: &'static str,
    object: Arc<Global>,
}

impl Listener {
    pub fn new(env: &Env, class: &'static str, object: Ref) -> Listener {
        Listener { vm: Arc::downgrade(env.vm()), class, object: Arc::new(env.global(object)) }
    }

    /// Calls the method. It only puts a message into the queue of the right thread.
    pub fn tell(&self, what: i32, first: i32, second: i32) {
        let Some(vm) = self.vm.upgrade() else { return };
        let (class, object) = (self.class, self.object.clone());
        post(&vm, move |env| {
            let text = "(Ljava/lang/Object;IIILjava/lang/Object;)V";
            env.call_static(
                class,
                "postEventFromNative",
                text,
                (object.get(env), what, first, second, Ref::NULL),
            )
        });
    }
}

impl Listener {
    /// The same for a class whose method has a number, a rate and bytes.
    pub fn tell_bytes(&self, what: i32, rate: i32, bytes: Vec<u8>) {
        let Some(vm) = self.vm.upgrade() else { return };
        let (class, object) = (self.class, self.object.clone());
        post(&vm, move |env| {
            let array = env.new_array_from::<i8>(bytemuck::cast_slice(&bytes))?;
            let text = "(Ljava/lang/Object;II[B)V";
            env.call_static(class, "postEventFromNative", text, (object.get(env), what, rate, array))
        });
    }

    /// The same for a class whose method has only the object.
    pub fn tell_plainly(&self) {
        let Some(vm) = self.vm.upgrade() else { return };
        let (class, object) = (self.class, self.object.clone());
        post(&vm, move |env| {
            env.call_static(class, "postEventFromNative", "(Ljava/lang/Object;)V", (object.get(env),))
        });
    }
}

/// The same for classes whose method is not static. The object is held by a `WeakReference`.
pub(super) struct Owner {
    vm: Weak<Vm>,
    object: Arc<Global>,
}

impl Owner {
    pub fn new(env: &Env, object: Ref) -> Result<Owner, Thrown> {
        let weak = env.new_object("java/lang/ref/WeakReference", "(Ljava/lang/Object;)V", (object,))?;
        Ok(Owner { vm: Arc::downgrade(env.vm()), object: Arc::new(env.global(weak)) })
    }

    /// Calls the method with an object that `make` gives.
    pub fn tell(
        &self,
        what: i32,
        first: i32,
        second: i32,
        make: impl FnOnce(&Env) -> Result<Ref, Thrown> + Send + 'static,
    ) {
        let Some(vm) = self.vm.upgrade() else { return };
        let object = self.object.clone();
        post(&vm, move |env| {
            let target = env.call::<Ref>(object.get(env), "get", "()Ljava/lang/Object;", ())?;
            if target.is_null() {
                return Ok(());
            }
            let extra = make(env)?;
            env.call(target, "postEventFromNative", "(IIILjava/lang/Object;)V", (what, first, second, extra))
        });
    }
}
