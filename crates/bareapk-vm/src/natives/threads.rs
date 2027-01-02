//! `java.lang.Thread`, stacks of threads, and references to objects that die.

use std::sync::atomic::Ordering::*;
use std::time::Duration;

use super::lang::deadline;
use crate::object::Ref;
use crate::thread::{Activity, is_of_app};
use crate::{Attached, Env, Registry, Thrown, Vm};

/// The smallest stack of a thread for code of the host. Bytecode has a stack of its own.
const HOST_STACK: usize = 2 << 20;

pub(super) fn register(reg: &mut Registry) {
    reg.class("java/lang/Thread")
        .method("currentThread", "()Ljava/lang/Thread;", |env: &Env| env.peer.get())
        .method("nativeCreate", "(Ljava/lang/Thread;JZ)V", create)
        .method("nativeGetStatus", "(Z)I", status)
        .method("setNativeName", "(Ljava/lang/String;)V", |env: &Env, this: Ref, name: String| {
            let Some(t) = env.shared_of(this) else { return };
            if t.id == env.tid() {
                env.vm().os().task().set_java_name(&name);
            } else if let Some(task) = t.task.get() {
                task.set_java_name(&name);
            }
            *t.name.lock().unwrap_or_else(|e| e.into_inner()) = name;
        })
        // Priorities of the host need rights that programs do not have, so they have no effect.
        .method("setPriority0", "(I)V", |_: &Env, _: Ref, _: i32| ())
        .method("holdsLock", "(Ljava/lang/Object;)Z", |env: &Env, o: Ref| match o.non_null() {
            Some(o) => Ok(env.holds_lock(o)),
            None => Err(env.throw_null("object == null")),
        })
        .method("interrupt0", "()V", |env: &Env, this: Ref| {
            if let Some(t) = env.shared_of(this) {
                t.interrupt();
            }
        })
        .method("interrupted", "()Z", |env: &Env| env.shared.interrupted.swap(false, SeqCst))
        .method("isInterrupted", "()Z", |env: &Env, this: Ref| {
            env.shared_of(this).is_some_and(|t| t.interrupted.load(SeqCst))
        })
        .method("sleep", "(Ljava/lang/Object;JI)V", sleep)
        .method("yield", "()V", |env: &Env| env.blocking(std::thread::yield_now));
    reg.class("dalvik/system/VMStack")
        .method(
            "getThreadStackTrace",
            "(Ljava/lang/Thread;)[Ljava/lang/StackTraceElement;",
            |env: &Env, t: Ref| env.stack_trace_elements(&env.stack_of(t)),
        )
        .method(
            "fillStackTraceElements",
            "(Ljava/lang/Thread;[Ljava/lang/StackTraceElement;)I",
            |env: &Env, t: Ref, to: Ref| {
                let from = env.stack_trace_elements(&env.stack_of(t))?;
                let n = env.array_len(from).min(env.array_len(to)) as i32;
                super::lang::arraycopy(env, from, 0, to, 0, n)?;
                Ok(n)
            },
        )
        .method("getCallingClassLoader", "()Ljava/lang/ClassLoader;", |env: &Env| env.loader_of_caller(2))
        .method("getStackClass2", "()Ljava/lang/Class;", |env: &Env| {
            env.caller(3).map(|m| m.class_static().object())
        })
        .method("getClosestUserClassLoader", "()Ljava/lang/ClassLoader;", |env: &Env| {
            env.frames().map(|f| f.0.class_static().loader()).find(|l| !l.is_boot()).map(|l| l.object(env))
        });
    reg.class("java/lang/ref/Reference")
        .method("getReferent", "()Ljava/lang/Object;", |env: &Env, this: Ref| referent(env, this))
        .method("refersTo0", "(Ljava/lang/Object;)Z", |env: &Env, this: Ref, o: Ref| referent(env, this) == o)
        .method("clearReferent", "()V", |env: &Env, this: Ref| {
            env.store_at(this, env.vm().known().referent, Ref::NULL, SeqCst);
        });
    reg.class("java/lang/ref/FinalizerReference")
        .method("getReferent", "()Ljava/lang/Object;", |env: &Env, this: Ref| referent(env, this))
        .method("makeCircularListIfUnenqueued", "()Z", |env: &Env, this: Ref| {
            // The caller waits for the finalizers, also when no collection has come yet.
            env.vm().start_daemons();
            let next = env.vm().known().pending_next;
            let first = env.load_at::<Ref>(this, next, SeqCst).is_null();
            if first {
                env.store_at(this, next, this, SeqCst);
                env.vm().finalizers.note_dead();
            }
            first
        })
        // The thread for finalizers calls this once for each object.
        .replace("clear", "()V", |env: &Env, this: Ref| {
            env.store_at(this, env.vm().known().zombie, Ref::NULL, SeqCst);
            env.vm().finalizers.note_done(env);
        });
    reg.class("libcore/util/NativeAllocationRegistry").method("applyFreeFunction", "(JJ)V", apply_free);
}

fn referent(env: &Env, this: Ref) -> Ref {
    env.load_at(this, env.vm().known().referent, SeqCst)
}

fn apply_free(env: &Env, function: i64, object: i64) -> Result<(), Thrown> {
    if function == crate::peers::FREE_PEER {
        env.vm().peers.free_unused(object);
        return Ok(());
    }
    if let Some(f) = env.vm().free_function(function) {
        return f(env, object);
    }
    // The address of a function in a library of the app.
    let linker = env.vm().linker.get();
    let done = linker.and_then(|linker| linker.free_with(env, function as u64, object as u64));
    done.unwrap_or_else(|| {
        Err(env.throw_state(&format!("{function:#x} is not a function that frees native objects")))
    })
}

/// The field of a thread that has not started and has got the permit of `LockSupport` already.
pub(super) const EARLY_PERMIT: &str = "unparkedBeforeStart";

fn create(env: &Env, thread: Ref, stack: i64, daemon: bool) -> Result<(), Thrown> {
    if thread.is_null() {
        return Err(env.throw_null("thread == null"));
    }
    let vm = env.vm().clone();
    let known = vm.known();
    let name = env.load_at::<Ref>(thread, known.thread_name, SeqCst);
    let name = name.non_null().map_or(String::new(), |n| env.text(n).to_string());
    let no_memory = |why: &str| {
        let text = format!("pthread_create (stack size {stack} bytes) failed: {why}");
        env.throw("java/lang/OutOfMemoryError", &text)
    };
    let is_of_app = is_of_app(&name);
    let Some(shared) = vm.threads.add(&name, daemon, is_of_app) else {
        return Err(no_memory("too many threads"));
    };
    if env.field::<bool>(thread, EARLY_PERMIT)? {
        shared.unpark();
    }
    let handle = env.global(thread);
    env.store_at(thread, known.thread_peer, i64::from(shared.id), SeqCst);
    let (child, id) = (vm.clone(), shared.id);
    vm.threads.beginners.add(&shared);
    let size = (stack.max(0) as usize).clamp(HOST_STACK, 64 << 20);
    // Hosts limit names. The last characters tell threads of a pool apart.
    let host_name: String = name.chars().filter(|c| *c != '\0').collect();
    let start = move || {
        let Ok(env) = child.attach_as(shared) else { return child.threads.beginners.rest(id) };
        child.threads.beginners.begin(id);
        if is_of_app {
            child.os().task().set_of_app();
        }
        env.peer.set(handle.get(&env));
        drop(handle);
        env.enter(&name);
        env.note_thread(true);
        env.run_thread();
    };
    if let Err(e) = bareapk_mem::spawn(&host_name, size, start) {
        vm.threads.beginners.rest(id);
        vm.threads.remove(id);
        env.store_at(thread, known.thread_peer, 0i64, SeqCst);
        return Err(no_memory(&e.to_string()));
    }
    Ok(())
}

impl Env {
    /// Everything that a thread does between its start and its end.
    fn run_thread(&self) {
        let known = self.vm().known();
        let peer = self.peer.get();
        if let Err(t) = self.call_method::<()>(peer, known.thread_run, &[]) {
            self.report_uncaught(t);
        }
        if self.shared.is_leaving() {
            // Nobody is left who could hear of the end of this thread.
            return;
        }
        self.end_thread();
    }

    /// Hands an exception that nobody caught to the handlers of this thread.
    pub fn report_uncaught(&self, thrown: Thrown) {
        let e = self.catch(thrown);
        if self.is_end(e) {
            return;
        }
        let known = self.vm().known();
        if let Err(t) = self.call_method::<()>(self.peer.get(), known.dispatch_uncaught, &[e.offset()]) {
            // An exception in a handler has nobody left to report it.
            let _ = self.catch(t);
        }
    }

    /// Tells the group and those who wait in `join` that this thread is done.
    pub(crate) fn end_thread(&self) {
        let known = self.vm().known();
        let peer = self.peer.get();
        if peer.is_null() {
            return;
        }
        self.note_thread(false);
        let group: Ref = self.load_at(peer, known.thread_group_of, SeqCst);
        if !group.is_null() {
            let done = self.call_method::<()>(group, known.group_remove, &[peer.offset()]);
            self.ignore(done);
        }
        self.store_at(peer, known.thread_group_of, Ref::NULL, SeqCst);
        self.store_at(peer, known.thread_peer, 0i64, SeqCst);
        if let Some(lock) = self.field::<Ref>(peer, "lock").ok().and_then(Ref::non_null) {
            self.monitor_enter(lock);
            let done = self.monitor_notify(lock, true).and_then(|()| self.monitor_exit(lock));
            self.ignore(done);
        }
        self.peer.set(Ref::NULL);
    }

    /// The runtime's side of a `Thread` that is alive.
    pub(super) fn shared_of(&self, thread: Ref) -> Option<std::sync::Arc<crate::thread::Shared>> {
        let id: i64 = self.load_at(thread, self.vm().known().thread_peer, SeqCst);
        self.vm().threads.get(u32::try_from(id).ok()?)
    }

    pub(super) fn stack_of(&self, thread: Ref) -> Vec<(&'static crate::Method, u32)> {
        if thread == self.peer.get() {
            // Without the native method that asks.
            return self.frames().skip(1).collect();
        }
        let Some(shared) = thread.non_null().and_then(|t| self.shared_of(t)) else { return Vec::new() };
        let vm = self.vm().clone();
        let world = self.blocking(|| vm.threads.world.lock().unwrap_or_else(|e| e.into_inner()));
        let stopped = vm.stop_world(Some(self), world);
        let env = stopped.others.iter().find(|e| e.tid() == shared.id);
        env.map_or(Vec::new(), |e| e.frames().take(4096).collect())
    }

    fn loader_of_caller(&self, skip: usize) -> Ref {
        self.caller(skip).map_or(Ref::NULL, |m| m.class_static().loader().object(self))
    }
}

fn status(env: &Env, this: Ref, started: bool) -> i32 {
    // The order of `Thread.State`.
    let Some(t) = env.shared_of(this) else { return if started { 5 } else { 0 } };
    match t.activity.load(Relaxed) {
        a if a == Activity::Blocked as u8 => 2,
        a if a == Activity::Waiting as u8 => 3,
        a if a == Activity::TimedWaiting as u8 => 4,
        a if a == Activity::Ended as u8 => 5,
        _ => 1,
    }
}

/// The Java code holds `lock`, the lock of this thread, and expects that it is free during the sleep. `Thread.join`
/// waits for it.
fn sleep(env: &Env, lock: Ref, ms: i64, ns: i32) -> Result<(), Thrown> {
    if ms < 0 || !(0..1_000_000).contains(&ns) {
        return Err(env.throw_argument(&format!("timeout value is negative or too large: {ms} {ns}")));
    }
    if ms == 0 && ns == 0 {
        env.blocking(std::thread::yield_now);
        return Ok(());
    }
    // A time that never comes still ends with an interrupt.
    let until = deadline(ms, ns).unwrap_or_else(|| std::time::Instant::now() + Duration::from_secs(1 << 30));
    env.monitor_wait(lock, Some(until))
}

impl Vm {
    /// Like [`attach`](Self::attach), with a `java.lang.Thread` object, so the thread can run any Java code.
    pub fn attach_java(self: &std::sync::Arc<Self>, name: &str, daemon: bool) -> std::io::Result<Attached> {
        let env = self.attach(name, daemon)?;
        let made = env.round(|| env.make_peer(name, daemon));
        if env.ignore(made).is_none() {
            return Err(std::io::Error::other("the thread object could not be made"));
        }
        env.enter(name);
        Ok(env)
    }
}

impl Env {
    /// The app finds a thread with an object of Java also in `/proc/self/task`, until it ends.
    fn enter(&self, name: &str) {
        let os = self.vm().os();
        self.is_entered.set(os.enter_thread(name));
        let _ = self.shared.task.set(os.task());
    }

    fn make_peer(&self, name: &str, daemon: bool) -> Result<(), Thrown> {
        let known = self.vm().known();
        // `Thread.currentThread` must work inside of the constructor.
        let thread = self.alloc_object(known.thread)?;
        self.peer.set(thread);
        let group: Ref = self.static_field("java/lang/ThreadGroup", "mainThreadGroup")?;
        self.store_at(thread, known.thread_group_of, group, SeqCst);
        self.store_at(thread, known.thread_priority, 5i32, SeqCst);
        let name = self.new_string(name)?;
        let init = self.method(known.thread, "<init>", "(Ljava/lang/ThreadGroup;Ljava/lang/String;IZ)V")?;
        self.invoke::<()>(init, thread, (group, name, 5, daemon))?;
        self.store_at(thread, known.thread_peer, i64::from(self.tid()), SeqCst);
        self.is_guest.set(true);
        self.join_group(group, thread)
    }

    /// What `Thread.start` does for a thread that Java code starts. Lists of all threads come from the groups.
    pub(super) fn join_group(&self, group: Ref, thread: Ref) -> Result<(), Thrown> {
        let add = self.method(self.vm().known().thread_group, "add", "(Ljava/lang/Thread;)V")?;
        self.invoke(add, group, (thread,))
    }
}
