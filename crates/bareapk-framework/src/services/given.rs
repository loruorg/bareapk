//! Interfaces that a part of the app gives to a service, such as listeners and receivers.

use std::sync::Arc;

use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use crate::natives::os::remote;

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

/// The interface, or null when the process that has given it has ended.
pub(crate) fn living(env: &Env, object: Ref) -> Result<Ref, Thrown> {
    let binder = binder_of(env, object);
    // An object without a binder is one of this process.
    if binder == object || env.call(binder, "isBinderAlive", "()Z", ())? { Ok(object) } else { Ok(Ref::NULL) }
}

/// The result of a call to another process. None to one that has ended, whose news are still on their way.
pub(crate) fn unless_gone(env: &Env, result: Result<(), Thrown>) -> Result<(), Thrown> {
    let Err(thrown) = result else { return Ok(()) };
    let thrown = env.catch(thrown);
    let is_gone = env.class_of(thrown).name() == "android.os.DeadObjectException";
    if is_gone { Ok(()) } else { Err(env.throw_object(thrown)) }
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

    /// Hands the interface to `call`. One whose process has ended hears nothing any more, and that is no fault of the one who tells.
    pub fn tell(&self, env: &Env, call: impl FnOnce(Ref) -> Result<(), Thrown>) -> Result<(), Thrown> {
        unless_gone(env, call(self.get(env)))
    }

    /// Calls `f` when the process that gave it ends. Nothing for one of this process.
    pub fn when_gone(&self, env: &Env, f: impl FnOnce(&Env) + Send + Sync + 'static) -> Result<(), Thrown> {
        remote::when_gone(env, self.binder.get(env), f)
    }
}

/// Those who listen to a service, each with what it wants to hear. They leave when their process ends.
pub(crate) struct Audience<T = ()>(Arc<Mutex<Seats<T>>>);

struct Seats<T> {
    all: Vec<(u64, Given, T)>,
    next: u64,
}

impl<T> Default for Audience<T> {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(Seats { all: Vec::new(), next: 0 })))
    }
}

impl<T: Clone + Send + Sync + 'static> Audience<T> {
    pub fn add(&self, env: &Env, object: Ref, wish: T) -> Result<(), Thrown> {
        let given = Given::new(env, object);
        let number = {
            let mut seats = self.0.lock();
            seats.next += 1;
            let number = seats.next;
            seats.all.push((number, given.clone(), wish));
            number
        };
        // The other process holds what it gave, so this may hold neither that nor the list.
        let seats = Arc::downgrade(&self.0);
        given.when_gone(env, move |_| {
            if let Some(seats) = seats.upgrade() {
                seats.lock().all.retain(|(own, ..)| *own != number);
            }
        })
    }

    pub fn remove(&self, env: &Env, object: Ref) {
        let binder = binder_of(env, object);
        self.0.lock().all.retain(|(_, given, _)| !given.has(env, binder));
    }

    pub fn is_empty(&self) -> bool {
        self.0.lock().all.is_empty()
    }

    /// Those with a wish that fits, in the order in which they came.
    pub fn with(&self, fits: impl Fn(&T) -> bool) -> Vec<(Given, T)> {
        let seats = self.0.lock();
        seats
            .all
            .iter()
            .filter(|(.., wish)| fits(wish))
            .map(|(_, g, wish)| (g.clone(), wish.clone()))
            .collect()
    }

    /// Tells each one. No lock is held, so they can add and remove themselves.
    pub fn tell(&self, env: &Env, call: impl Fn(Ref) -> Result<(), Thrown>) -> Result<(), Thrown> {
        self.with(|_| true).iter().try_for_each(|(given, _)| given.tell(env, &call))
    }
}
