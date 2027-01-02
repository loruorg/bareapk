//! Java threads are host threads. This file has their states, and how the collector stops them.

use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, AtomicU32, Ordering::*};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, RwLock};
use std::time::{Duration, Instant};

use bareapk_os::Task;

use crate::beginners::Beginners;
use crate::mem::sys;
use crate::{Env, Ref, Vm};

/// The thread may touch the heap, and the collector waits for it.
pub(crate) const MANAGED: u32 = 0;
/// The thread does not touch the heap.
pub(crate) const NATIVE: u32 = 1;

/// Reasons why a thread must call [`Env::safepoint`].
pub(crate) const POLL_STOP: u32 = 1;
/// A collection is over, and the dead part of the stack can have old references.
pub(crate) const POLL_CLEAR: u32 = 2;
/// The code of a method has moved, and the thread can be in the old one.
pub(crate) const POLL_MOVED: u32 = 4;
/// The debugger holds the thread.
pub(crate) const POLL_DEBUG: u32 = 8;
/// The runtime ends. This one stays, so the thread leaves one method after the other.
pub(crate) const POLL_END: u32 = 16;

/// What `Thread.getState` tells while a thread is blocked.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum Activity {
    Running = 0,
    /// Waits for a monitor.
    Blocked = 1,
    Waiting = 2,
    TimedWaiting = 3,
    Ended = 4,
}

#[derive(Default)]
struct Gate {
    /// `LockSupport.unpark` came before `park`.
    permit: bool,
    notified: bool,
}

/// Ends a wait that the runtime does not know.
type Wake = Box<dyn FnOnce() + Send>;

/// What other threads can see and do with a thread.
pub(crate) struct Shared {
    pub id: u32,
    env: AtomicPtr<Env>,
    gate: Mutex<Gate>,
    wake: Condvar,
    pub interrupted: AtomicBool,
    /// The thread ends.
    over: AtomicBool,
    /// How deep the thread is in work that it does to its end first, see [`Env::shielded`].
    shield: AtomicU32,
    /// It has ended with its app and keeps its number, because it can still be the owner of monitors. Nobody waits for such an owner.
    is_gone: AtomicBool,
    /// Code of the app has started it. The others belong to the host or to the runtime itself.
    is_of_app: bool,
    /// Lets a wait in native code come back then. See [`Env::wait_outside`].
    wake_native: Mutex<Option<Wake>>,
    pub activity: AtomicU8,
    pub name: Mutex<String>,
    /// The same thread in the kernel, when it runs code of an app.
    pub task: OnceLock<Arc<Task>>,
    pub daemon: AtomicBool,
    /// It has not waited for anything yet.
    pub is_new: AtomicBool,
    /// It only watches the others. When its time is over while the runtime sleeps, it waits until another thread goes on.
    is_watcher: bool,
    pub held: crate::debug::Held,
}

/// The thread of Java that ends an app whose finalizer takes too long. While all threads sleep, none does.
const WATCHER: &str = "FinalizerWatchdogDaemon";
/// Threads of Java that work for the runtime.
const DAEMONS: [&str; 4] = [WATCHER, "FinalizerDaemon", "ReferenceQueueDaemon", "HeapTaskDaemon"];

/// If code of the app starts a thread with this name. An app that uses the name of a daemon keeps that one longer.
pub(crate) fn is_of_app(name: &str) -> bool {
    !DAEMONS.contains(&name)
}

/// A thread that waits for longer than this gives up what it keeps for itself.
const LONG: Duration = Duration::from_secs(1);

/// Why a wait ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Woken {
    Notified,
    Interrupted,
    TimedOut,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Gate> {
        self.gate.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wait_for(
        &self,
        until: Option<Instant>,
        done: impl Fn(&mut Gate) -> bool,
        interruptible: bool,
    ) -> Woken {
        let mut gate = self.lock();
        let mut is_trimmed = false;
        loop {
            if done(&mut gate) || self.is_leaving() {
                return Woken::Notified;
            }
            if interruptible && self.interrupted.load(SeqCst) {
                return Woken::Interrupted;
            }
            let left = until.map(|t| t.saturating_duration_since(Instant::now()));
            if left.is_some_and(|left| left.is_zero()) {
                return Woken::TimedOut;
            }
            let limit = if is_trimmed { left } else { Some(left.map_or(LONG, |left| left.min(LONG))) };
            let Some(limit) = limit else {
                gate = self.wake.wait(gate).unwrap_or_else(|e| e.into_inner());
                continue;
            };
            let (again, end) = self.wake.wait_timeout(gate, limit).unwrap_or_else(|e| e.into_inner());
            gate = again;
            if end.timed_out() && !is_trimmed {
                bareapk_mem::empty_thread_cache();
                bareapk_mem::trim_stack();
                is_trimmed = true;
            }
        }
    }

    pub fn unpark(&self) {
        self.lock().permit = true;
        self.wake.notify_all();
    }

    pub fn notify(&self) {
        self.lock().notified = true;
        self.wake.notify_all();
    }

    /// If the thread ends and has nothing left to do, so that it waits for nothing any more.
    pub fn is_leaving(&self) -> bool {
        self.over.load(SeqCst) && self.shield.load(Relaxed) == 0
    }

    /// Ends the wait of the thread, and each one that it begins later.
    fn end(&self) {
        // As below.
        let gate = self.lock();
        self.over.store(true, SeqCst);
        drop(gate);
        self.wake.notify_all();
        self.end_native_wait();
    }

    fn set_native_wait(&self, wake: Option<Wake>) {
        *self.wake_native.lock().unwrap_or_else(|e| e.into_inner()) = wake;
    }

    fn end_native_wait(&self) {
        let wake = self.wake_native.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(wake) = wake {
            wake();
        }
    }

    pub fn interrupt(&self) {
        // The lock makes sure that the thread is either before its test of the flag or already waiting.
        let gate = self.lock();
        self.interrupted.store(true, SeqCst);
        drop(gate);
        self.wake.notify_all();
    }
}

/// All threads of a runtime.
#[derive(Default)]
pub(crate) struct Threads {
    /// Held for a moment only. Running threads read it too, and one that waits here cannot stop for a collection.
    slots: RwLock<Vec<Option<Arc<Shared>>>>,
    /// Closed while the world stands still, so that no thread comes or goes. Only taken outside of managed code.
    door: Mutex<()>,
    /// Only the thread that has it may stop the others.
    pub world: Mutex<()>,
    stopped: Mutex<()>,
    resume: Condvar,
    arrived: Condvar,
    /// Signals each end of a thread that is no daemon.
    pub ended: (Mutex<()>, Condvar),
    /// Some threads [have ended with their app](Shared::is_gone).
    has_gone: AtomicBool,
    pub beginners: Beginners,
}

/// Lock words have 16 bits for the owner.
const MAX_THREADS: usize = 0xffff;

impl Threads {
    pub fn add(&self, name: &str, daemon: bool, is_of_app: bool) -> Option<Arc<Shared>> {
        let mut slots = self.slots.write().unwrap_or_else(|e| e.into_inner());
        // Zero means that nobody owns a lock.
        let index = slots.iter().position(Option::is_none).unwrap_or(slots.len());
        if index + 1 >= MAX_THREADS {
            return None;
        }
        let shared = Arc::new(Shared {
            id: index as u32 + 1,
            env: AtomicPtr::default(),
            gate: Mutex::default(),
            wake: Condvar::new(),
            interrupted: AtomicBool::new(false),
            over: AtomicBool::new(false),
            shield: AtomicU32::new(0),
            is_gone: AtomicBool::new(false),
            is_of_app,
            wake_native: Mutex::default(),
            activity: AtomicU8::new(Activity::Running as u8),
            is_new: AtomicBool::new(false),
            name: Mutex::new(name.to_string()),
            task: OnceLock::new(),
            daemon: AtomicBool::new(daemon),
            is_watcher: daemon && name == WATCHER,
            held: crate::debug::Held::default(),
        });
        if index == slots.len() {
            slots.push(None);
        }
        slots[index] = Some(shared.clone());
        Some(shared)
    }

    /// Takes back the place of a thread that did not start.
    pub fn remove(&self, id: u32) {
        self.slots.write().unwrap_or_else(|e| e.into_inner())[id as usize - 1] = None;
    }

    /// The thread has ended with its app, and the runtime goes on.
    fn leave(&self, thread: &Shared) {
        thread.daemon.store(true, Relaxed);
        thread.is_gone.store(true, SeqCst);
        self.has_gone.store(true, SeqCst);
    }

    /// If the owner of a monitor has ended without giving it back.
    pub fn is_gone(&self, id: u32) -> bool {
        self.has_gone.load(SeqCst) && self.get(id).is_some_and(|thread| thread.is_gone.load(SeqCst))
    }

    pub fn get(&self, id: u32) -> Option<Arc<Shared>> {
        let slots = self.slots.read().unwrap_or_else(|e| e.into_inner());
        slots.get((id as usize).checked_sub(1)?)?.clone()
    }

    pub fn all(&self) -> Vec<Arc<Shared>> {
        self.slots.read().unwrap_or_else(|e| e.into_inner()).iter().flatten().cloned().collect()
    }

    /// Lets all threads go on after [`Stopped::stay`]. `change` happens before one of them notices.
    pub fn go_on(&self, change: impl FnOnce()) {
        let _door = self.door.lock().unwrap_or_else(|e| e.into_inner());
        let guard = self.stopped.lock().unwrap_or_else(|e| e.into_inner());
        change();
        for thread in self.all() {
            // SAFETY: a thread goes through the door before its `Env` goes away, and the door is closed.
            if let Some(env) = unsafe { thread.env.load(Acquire).as_ref() } {
                env.let_go();
            }
        }
        drop(guard);
        self.resume.notify_all();
    }

    /// The numbers of those that are outside of managed code now.
    pub fn outside(&self, threads: &[Arc<Shared>]) -> Vec<u32> {
        let _door = self.door.lock().unwrap_or_else(|e| e.into_inner());
        let is_outside = |t: &&Arc<Shared>| {
            // SAFETY: a thread goes through the door before its `Env` goes away, and the door is closed.
            unsafe { t.env.load(Acquire).as_ref() }.is_some_and(|env| env.state.load(Relaxed) == NATIVE)
        };
        threads.iter().filter(is_outside).map(|t| t.id).collect()
    }

    pub fn has_user_threads(&self, except: u32) -> bool {
        self.all().iter().any(|t| t.id != except && !t.daemon.load(Relaxed))
    }
}

/// The world while it stands still. Dropping it lets the threads go on.
pub(crate) struct Stopped<'a> {
    threads: &'a Threads,
    /// The other threads, all outside of managed code.
    pub others: Vec<&'a Env>,
    _door: MutexGuard<'a, ()>,
    _world: MutexGuard<'a, ()>,
}

impl Vm {
    /// Stops all other threads. `world` is the guard of [`Threads::world`].
    pub(crate) fn stop_world<'a>(&'a self, me: Option<&Env>, world: MutexGuard<'a, ()>) -> Stopped<'a> {
        self.wake();
        let stopped = self.ask_all(me, world);
        stopped.wait(None);
        stopped
    }

    /// The same for work that can also be done later. None when a thread goes on for longer than the limit, as one with a low
    /// priority does on a busy computer. The others wait for no longer than that.
    pub(crate) fn stop_world_soon<'a>(
        &'a self,
        world: MutexGuard<'a, ()>,
        limit: Duration,
    ) -> Option<Stopped<'a>> {
        let stopped = self.ask_all(None, world);
        stopped.wait(Some(Instant::now() + limit)).then_some(stopped)
    }

    fn ask_all<'a>(&'a self, me: Option<&Env>, world: MutexGuard<'a, ()>) -> Stopped<'a> {
        let threads = &self.threads;
        let door = threads.door.lock().unwrap_or_else(|e| e.into_inner());
        let mut others = Vec::new();
        for t in threads.all() {
            // SAFETY: a thread goes through the door before its `Env` goes away, and the door is closed.
            if let Some(env) = unsafe { t.env.load(Acquire).as_ref() }
                && !me.is_some_and(|m| std::ptr::eq(m, env))
            {
                env.ask(POLL_STOP);
                others.push(env);
            }
        }
        Stopped { threads, others, _door: door, _world: world }
    }
}

impl Stopped<'_> {
    /// Waits until all threads are outside of managed code. False when they are not at the end of the time.
    fn wait(&self, end: Option<Instant>) -> bool {
        for env in &self.others {
            let mut spins = 0;
            while env.state.load(SeqCst) == MANAGED {
                spins += 1;
                if spins < 200 {
                    std::hint::spin_loop();
                    continue;
                }
                if end.is_some_and(|end| Instant::now() > end) {
                    return false;
                }
                // The time limit covers a signal that came between the test and the wait.
                let guard = self.threads.stopped.lock().unwrap_or_else(|e| e.into_inner());
                drop(self.threads.arrived.wait_timeout(guard, Duration::from_micros(200)));
            }
        }
        true
    }
}

impl Vm {
    /// All threads with what they do and where, for reports about a program that does not answer. It works from any host
    /// thread and takes a second at most. A thread that does not stop in this time has no trace.
    pub fn describe_threads(&self) -> String {
        const LIMIT: Duration = Duration::from_millis(500);
        let end = Instant::now() + LIMIT;
        let world = loop {
            match self.threads.world.try_lock() {
                Ok(w) => break Some(w),
                Err(_) if Instant::now() > end => break None,
                Err(_) => std::thread::sleep(Duration::from_millis(1)),
            }
        };
        if world.is_some() {
            // Now the runtime cannot fall asleep. Threads that this lets go must find their memory.
            self.wake();
        }
        let door = world.as_ref().map(|_| self.threads.door.lock().unwrap_or_else(|e| e.into_inner()));
        let all = self.threads.all();
        // SAFETY: the pointers are only used while the door is closed, and a thread goes through it before its `Env` ends.
        let env = |t: &Shared| door.as_ref().and_then(|_| unsafe { t.env.load(Acquire).as_ref() });
        for e in all.iter().filter_map(|t| env(t)) {
            e.ask(POLL_STOP);
        }
        let mut out = String::new();
        if world.is_none() {
            out.push_str("the runtime is busy with a collection\n");
        }
        for t in &all {
            let does = match t.activity.load(Relaxed) {
                a if a == Activity::Blocked as u8 => "blocked",
                a if a == Activity::Waiting as u8 => "waiting",
                a if a == Activity::TimedWaiting as u8 => "waiting with a limit",
                a if a == Activity::Ended as u8 => "ended",
                _ => "running",
            };
            let name = t.name.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let daemon = if t.daemon.load(Relaxed) { " daemon" } else { "" };
            out.push_str(&format!("\"{name}\" {}{daemon} {does}\n", t.id));
            let Some(e) = env(t) else { continue };
            while e.state.load(SeqCst) == MANAGED && Instant::now() < end + LIMIT {
                std::thread::sleep(Duration::from_micros(100));
            }
            if e.state.load(SeqCst) == MANAGED {
                out.push_str("\tdoes not stop\n");
                continue;
            }
            for (method, pc) in e.frames().take(100) {
                out.push_str(&format!("\tat {}\n", crate::exception::place_text(method, pc)));
            }
        }
        for e in all.iter().filter_map(|t| env(t)) {
            let _guard = self.threads.stopped.lock().unwrap_or_else(|e| e.into_inner());
            e.let_go();
        }
        self.threads.resume.notify_all();
        out
    }
}

impl Vm {
    /// Ends all threads of Java code. Each leaves its methods as after an exception, but no handler gets this one, and gives its
    /// share of the runtime back. No Java code starts a call after this. A loop without calls goes on until it is over, and
    /// so does work of natives that waits for something outside of the runtime.
    ///
    /// The runtime must not be [frozen](Self::freeze). An error says that there was no memory for this, and nothing ends then.
    pub fn end_threads(self: &Arc<Self>) -> std::io::Result<()> {
        if self.is_over() {
            return Ok(());
        }
        self.make_death()?;
        // One that is attached after this ends at once.
        self.over.store(true, SeqCst);
        self.end_those(|_| true);
        self.tasks.stop();
        Ok(())
    }

    /// Ends only the threads that code of the app has started, and the one that has started the runtime, for a runtime that goes on
    /// without the app. Each does [what it has begun for the system](Env::shielded) first. The thread of the start can
    /// [begin again](Attached::begin_again) after that. Call this from a thread that is not attached.
    pub fn end_app(self: &Arc<Self>) -> std::io::Result<()> {
        /// The number of the first thread.
        const MAIN: u32 = 1;
        self.make_death()?;
        self.end_those(|thread| thread.is_of_app || thread.id == MAIN);
        Ok(())
    }

    fn make_death(self: &Arc<Self>) -> std::io::Result<()> {
        let env = self.attach("end", true)?;
        match env.find_class("java/lang/ThreadDeath").and_then(|class| env.alloc_object(class)) {
            // Another call was faster if it is there now.
            Ok(death) => drop(self.death.set(env.global(death))),
            Err(thrown) => return Err(std::io::Error::other(env.describe(env.catch(thrown)))),
        }
        Ok(())
    }

    fn end_those(&self, is_meant: impl Fn(&Shared) -> bool) {
        let world = self.threads.world.lock().unwrap_or_else(|e| e.into_inner());
        let stopped = self.stop_world(None, world);
        // First the flag, because a thread looks at it when it goes on.
        self.threads.all().iter().filter(|t| is_meant(t)).for_each(|t| t.end());
        stopped.others.iter().filter(|env| is_meant(&env.shared)).for_each(|env| env.ask(POLL_END));
        drop(stopped);
        self.monitors.end();
    }

    /// If the threads of the runtime [end](Self::end_threads).
    pub fn is_over(&self) -> bool {
        self.over.load(SeqCst)
    }
}

impl Env {
    /// If this is what ends the threads of a runtime that is over. No code can catch it.
    pub(crate) fn is_end(&self, exception: Ref) -> bool {
        self.vm().death.get().is_some_and(|death| death.get(self) == exception)
    }

    /// For a thread whose process has [ended](Vm::exit), by its own call or in machine code. On a phone it never comes back. The
    /// function of [`Vm::after_exit`] keeps it. Without one it goes on.
    pub fn stay(&self) {
        if let Some(keep) = self.vm().after_exit.get() {
            keep(self);
        }
    }

    /// Waits until the thread ends. None of its code runs after this, also none that is [shielded](Self::shielded).
    pub fn wait_for_end(&self) {
        self.shared.shield.store(0, Relaxed);
        self.wait_gate(None, |_| false, false);
        self.stop_here();
    }

    /// Runs work for the system. A thread that [ends](Vm::end_app) meanwhile does it to its end, because others go on with what it
    /// leaves.
    pub fn shielded<R>(&self, f: impl FnOnce() -> R) -> R {
        let shield = &self.shared.shield;
        let before = shield.load(Relaxed);
        shield.store(before + 1, Relaxed);
        let out = f();
        shield.store(before, Relaxed);
        out
    }

    /// If the thread ends. What it has not begun yet is not for it.
    pub fn is_leaving(&self) -> bool {
        self.shared.is_leaving()
    }
}

/// Java code of a runtime stands still while this exists.
pub struct Frozen {
    /// Dropping it is the sign to go on.
    end: Option<std::sync::mpsc::Sender<()>>,
    holder: Option<std::thread::JoinHandle<()>>,
}

impl Vm {
    /// Stops all threads in managed code, for a session that is paused. A thread that waits or computes in native code goes on
    /// until it comes back. While this lasts, attaching a thread and every call into the runtime wait. After a second, the memory
    /// of the runtime is packed.
    pub fn freeze(self: &Arc<Self>) -> std::io::Result<Frozen> {
        let (end, over) = std::sync::mpsc::channel::<()>();
        let (tell, told) = std::sync::mpsc::channel();
        let vm = self.clone();
        // The guards of a stopped world belong to a thread, so one holds them.
        let holder = std::thread::Builder::new().name("frozen".into()).spawn(move || {
            let world = vm.threads.world.lock().unwrap_or_else(|e| e.into_inner());
            let stopped = vm.stop_world(None, world);
            let _ = tell.send(());
            // A short pause is not worth the work, and the compiler can need a moment to end its own. The sender only ever goes
            // away.
            let mut tries = 5;
            while over.recv_timeout(Duration::from_secs(1)) == Err(RecvTimeoutError::Timeout) {
                tries -= 1;
                if tries == 0 || vm.pack(&stopped).is_some() {
                    let _ = over.recv();
                    break;
                }
            }
            vm.unpack();
            drop(stopped);
        })?;
        // The thread ends early only after a panic, and then nothing is frozen.
        let _ = told.recv();
        Ok(Frozen { end: Some(end), holder: Some(holder) })
    }
}

impl Drop for Frozen {
    fn drop(&mut self) {
        self.end = None;
        if let Some(holder) = self.holder.take() {
            // A panic of the holder has let the threads go already.
            let _ = holder.join();
        }
    }
}

impl Drop for Stopped<'_> {
    fn drop(&mut self) {
        let guard = self.threads.stopped.lock().unwrap_or_else(|e| e.into_inner());
        for env in &self.others {
            env.let_go();
        }
        drop(guard);
        self.threads.resume.notify_all();
    }
}

impl Stopped<'_> {
    /// Ends the hold of this thread, but lets the others stand still. `change` happens before one of them notices.
    pub(crate) fn stay(self, change: impl FnOnce()) {
        let guard = self.threads.stopped.lock().unwrap_or_else(|e| e.into_inner());
        change();
        drop(guard);
        self.threads.resume.notify_all();
        let Stopped { threads, others, _door, _world } = &mut *std::mem::ManuallyDrop::new(self);
        let _ = threads;
        // SAFETY: the value is not dropped, so each field is dropped once, here.
        unsafe {
            std::ptr::drop_in_place(others);
            std::ptr::drop_in_place(_door);
            std::ptr::drop_in_place(_world);
        }
    }
}

/// Puts a thread back into managed code, also when a panic passes.
struct Return<'a>(&'a Env);

impl Drop for Return<'_> {
    fn drop(&mut self) {
        self.0.enter_managed();
    }
}

impl Env {
    /// Ends the wish that this thread stops. The other wish makes it look at its stack and set the limit of the stack again,
    /// which [`ask`](Self::ask) has moved.
    fn let_go(&self) {
        self.ask(POLL_CLEAR);
        self.poll.fetch_and(!POLL_STOP, SeqCst);
    }

    /// The number of this thread, from 1.
    pub(crate) fn tid(&self) -> u32 {
        self.shared.id
    }

    /// Runs code that can take long or wait, and that does not touch the heap. Collections go on meanwhile.
    ///
    /// Do not use a `Ref` inside of `f`. Copy what you need before.
    pub fn blocking<R>(&self, f: impl FnOnce() -> R) -> R {
        if self.state.load(Relaxed) == NATIVE {
            return f();
        }
        let (mut f, mut out) = (Some(f), None);
        self.leave(&mut || out = f.take().map(|f| f()));
        out.expect("`leave` calls its argument")
    }

    /// The same for code that waits for something that may never come. Such a thread would keep a runtime alive that has ended.
    /// So another thread calls `wake` at the end, or this one does when the end came before the wait, and `wait` has to come
    /// back after that.
    pub fn wait_outside<R>(&self, wake: impl FnOnce() + Send + 'static, wait: impl FnOnce() -> R) -> R {
        self.blocking(|| {
            self.shared.set_native_wait(Some(Box::new(wake)));
            // The end either sees what this thread has set, or this thread sees the end.
            if self.shared.is_leaving() {
                self.shared.end_native_wait();
            }
            let out = wait();
            self.shared.set_native_wait(None);
            out
        })
    }

    /// The way to the files of the app. Each of them can be on a disk that answers after seconds, see
    /// [`watch_waits`](bareapk_os::watch_waits). Take locks inside of `f` only, and give them back there.
    pub fn disk<R>(&self, f: impl FnOnce(&bareapk_os::Os) -> R) -> R {
        self.blocking(|| f(self.vm().os()))
    }

    /// The opposite of [`blocking`](Self::blocking): code inside of it that must touch the heap again.
    pub fn managed<R>(&self, f: impl FnOnce() -> R) -> R {
        if self.state.load(Relaxed) == MANAGED {
            return f();
        }
        let sp = self.saved_sp.load(Relaxed);
        self.enter_managed();
        // No reference may go from here into the code around it.
        let out = self.round(f);
        self.saved_sp.store(sp, Relaxed);
        self.enter_native();
        out
    }

    /// Never inlined, so that everything the callers keep is on the stack above, or in the registers that are saved.
    #[inline(never)]
    fn leave(&self, f: &mut dyn FnMut()) {
        sys::with_registers(&mut |sp| {
            self.saved_sp.store(sp, Relaxed);
            self.enter_native();
            let _back = Return(self);
            f();
        });
    }

    fn enter_native(&self) {
        self.state.store(NATIVE, SeqCst);
        if self.poll.load(SeqCst) & POLL_STOP != 0 {
            self.vm().threads.arrived.notify_all();
        }
    }

    pub(crate) fn enter_managed(&self) {
        let threads = &self.vm().threads;
        loop {
            self.state.store(MANAGED, SeqCst);
            if self.poll.load(SeqCst) & POLL_STOP == 0 {
                return;
            }
            self.state.store(NATIVE, SeqCst);
            threads.arrived.notify_all();
            let mut guard = threads.stopped.lock().unwrap_or_else(|e| e.into_inner());
            while self.poll.load(SeqCst) & POLL_STOP != 0 {
                if self.vm().sleep.is_asleep() && !self.shared.is_watcher {
                    drop(guard);
                    self.vm().wake();
                    guard = threads.stopped.lock().unwrap_or_else(|e| e.into_inner());
                    continue;
                }
                guard = threads.resume.wait(guard).unwrap_or_else(|e| e.into_inner());
            }
        }
    }

    /// Lets a collection run if one waits for this thread. Long loops in natives call it now and then.
    #[inline(always)]
    pub fn safepoint(&self) {
        if self.poll.load(Relaxed) != 0 {
            self.stop_here();
        }
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn stop_here(&self) {
        self.poll.fetch_and(!POLL_CLEAR, SeqCst);
        self.blocking(|| {});
        self.renew_guard();
        if self.shared.is_leaving()
            && let Some(death) = self.vm().death.get()
        {
            self.exception.set(death.get(self));
        }
    }

    fn wait_as<R>(&self, activity: Activity, f: impl FnOnce() -> R) -> R {
        // One that waits for a lock wants to go on.
        if activity != Activity::Blocked {
            self.now_idle();
        }
        let before = self.shared.activity.swap(activity as u8, Relaxed);
        let out = self.blocking(f);
        self.shared.activity.store(before, Relaxed);
        out
    }

    pub(crate) fn wait_blocked<R>(&self, f: impl FnOnce() -> R) -> R {
        self.wait_as(Activity::Blocked, f)
    }

    fn wait_gate(
        &self,
        until: Option<Instant>,
        done: impl Fn(&mut Gate) -> bool,
        interruptible: bool,
    ) -> Woken {
        let activity = if until.is_some() { Activity::TimedWaiting } else { Activity::Waiting };
        self.wait_as(activity, || self.shared.wait_for(until, done, interruptible))
    }

    /// `LockSupport.park`: until a permit comes, the time is over or the thread is interrupted.
    pub(crate) fn park(&self, until: Option<Instant>) {
        if std::mem::take(&mut self.shared.lock().permit) {
            return;
        }
        self.wait_gate(until, |g| std::mem::take(&mut g.permit), true);
    }

    /// `Object.wait` after the monitor was given up.
    pub(crate) fn wait_notified(&self, until: Option<Instant>) -> Woken {
        self.wait_gate(until, |g| g.notified, true)
    }

    pub(crate) fn clear_notified(&self) {
        self.shared.lock().notified = false;
    }
}

impl Vm {
    /// Makes this host thread a thread of the runtime until the guard is dropped.
    ///
    /// Returns an error if there are too many threads or no memory for a stack.
    pub fn attach(self: &Arc<Self>, name: &str, daemon: bool) -> std::io::Result<Attached> {
        let too_many = || std::io::Error::other("too many threads");
        self.attach_as(self.threads.add(name, daemon, false).ok_or_else(too_many)?)
    }

    /// Attaches this host thread in a place that was taken before.
    pub(crate) fn attach_as(self: &Arc<Self>, shared: Arc<Shared>) -> std::io::Result<Attached> {
        let env = match Env::new(self.clone(), shared.clone()) {
            Ok(env) => Box::into_raw(Box::new(env)),
            Err(e) => {
                self.threads.remove(shared.id);
                return Err(e);
            }
        };
        // A collection that runs does not know this thread, and could not stop it.
        let door = self.threads.door.lock().unwrap_or_else(|e| e.into_inner());
        shared.env.store(env, Release);
        if self.sleep.is_asleep() {
            // SAFETY: the pointer comes from the box above.
            unsafe { (*env).ask(POLL_STOP) };
        }
        drop(door);
        if self.is_over() {
            shared.end();
        }
        if shared.over.load(SeqCst) {
            // It came too late for the call that ends the others.
            // SAFETY: the box lives as long as the guard below.
            unsafe { &*env }.ask(POLL_END);
        }
        CURRENT.with_borrow_mut(|all| all.push((self.id, env)));
        let guard = Attached(env);
        guard.enter_managed();
        guard.begin_held();
        Ok(guard)
    }

    /// The environment of this host thread, if it is attached.
    pub fn current(&self) -> Option<&Env> {
        let env = CURRENT.with_borrow(|all| all.iter().rev().find(|e| e.0 == self.id).map(|e| e.1))?;
        // SAFETY: the guard removes the entry on this same thread before the `Env` goes away.
        Some(unsafe { &*env })
    }
}

thread_local! {
    /// Which runtimes this host thread is attached to. It is no shared state: each entry names its runtime.
    static CURRENT: std::cell::RefCell<Vec<(u64, *mut Env)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The runtime whose code the calling thread runs now.
fn running<R>(f: impl FnOnce(&Env) -> R) -> Option<R> {
    let find = |all: &std::cell::RefCell<Vec<(u64, *mut Env)>>| {
        // SAFETY: the guard removes the entry on this same thread before the `Env` goes away.
        let is_running = |env: &&(u64, *mut Env)| unsafe { (*env.1).state.load(Relaxed) == MANAGED };
        all.borrow().iter().rev().find(is_running).map(|e| e.1)
    };
    // SAFETY: as above.
    CURRENT.try_with(find).ok().flatten().map(|env| f(unsafe { &*env }))
}

/// If the calling thread runs code of an app, so that a collection has to stop it.
pub fn is_running() -> bool {
    running(|_| ()).is_some()
}

/// [`Env::blocking`] for code that has no [`Env`]. On a thread that runs no code of an app it only calls `f`.
///
/// The caller must not hold a lock that such threads wait for, or none of them goes on.
pub fn outside<R>(f: impl FnOnce() -> R) -> R {
    let mut f = Some(f);
    let done = running(|env| f.take().map(|f| env.blocking(f))).flatten();
    match (done, f) {
        (Some(done), _) => done,
        (None, Some(f)) => f(),
        (None, None) => unreachable!("`blocking` gives a result"),
    }
}

/// A host thread that belongs to a runtime. It gives the [`Env`] of the thread.
pub struct Attached(*mut Env);

impl Attached {
    /// Lets a thread work again after [`Vm::end_app`], when it has left all Java code. It is the same thread for Java code, with another
    /// number, because the old one can still be the owner of monitors. None if the whole runtime is over.
    pub fn begin_again(self) -> Option<Attached> {
        let vm = self.vm().clone();
        let name = self.shared.name.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let (peer, daemon) = (self.global(self.peer.get()), self.shared.daemon.load(Relaxed));
        drop(self);
        if vm.is_over() {
            return None;
        }
        let env = vm.attach(&name, daemon).ok()?;
        if let Some(peer) = peer.get(&env).non_null() {
            env.peer.set(peer);
            env.store_at(peer, vm.known().thread_peer, i64::from(env.tid()), SeqCst);
        }
        Some(env)
    }
}

impl std::ops::Deref for Attached {
    type Target = Env;
    fn deref(&self) -> &Env {
        // SAFETY: the box lives until `drop`.
        unsafe { &*self.0 }
    }
}

impl Drop for Attached {
    fn drop(&mut self) {
        let vm = self.vm().clone();
        if self.is_guest.get() && !vm.is_over() && !std::thread::panicking() {
            self.managed(|| self.end_thread());
        }
        self.state.store(NATIVE, SeqCst);
        vm.threads.arrived.notify_all();
        self.shared.activity.store(Activity::Ended as u8, Relaxed);
        self.now_idle();
        let (id, is_entered) = (self.shared.id, self.is_entered.get());
        // A collection uses the pointer as long as the door is closed.
        let door = vm.threads.door.lock().unwrap_or_else(|e| e.into_inner());
        self.shared.env.store(std::ptr::null_mut(), Release);
        drop(door);
        if self.shared.over.load(SeqCst) && !vm.is_over() {
            vm.threads.leave(&self.shared);
            vm.monitors.take_from(id);
        } else {
            vm.threads.remove(id);
        }
        CURRENT.with_borrow_mut(|all| all.retain(|e| e.1 != self.0));
        // SAFETY: the pointer came from a box in `attach`, and nobody can find it any more.
        drop(unsafe { Box::from_raw(self.0) });
        if is_entered {
            vm.os().thread_exit();
        }
        let ended = vm.threads.ended.0.lock().unwrap_or_else(|e| e.into_inner());
        drop(ended);
        vm.threads.ended.1.notify_all();
    }
}
