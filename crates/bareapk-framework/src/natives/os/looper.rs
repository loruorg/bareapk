//! `android.os.MessageQueue`: the waiting part of a looper.
//!
//! A thread sleeps in `epoll_wait` until its next message is due, a descriptor is ready, or somebody wakes it. Rust code of
//! the session, such as input and the display, hands its work to a thread with [`Looper::post`].

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use bareapk_native::Argument;
use bareapk_os::abi::{
    EFD_CLOEXEC, EFD_NONBLOCK, EPOLL_CLOEXEC, EPOLL_CTL_ADD, EPOLL_CTL_DEL, EPOLL_CTL_MOD,
};
use bareapk_os::{EpollEvent, Errno, Fd, Os};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown, Vm};
use parking_lot::Mutex;

use crate::quiet;

/// Events as `MessageQueue.OnFileDescriptorEventListener` and `ALooper` have them.
const INPUT: i32 = 1;
const OUTPUT: i32 = 2;
const ERROR: i32 = 4;
const HANG_UP: i32 = 8;

const POLL_IN: u32 = 0x1;
const POLL_OUT: u32 = 0x4;
const POLL_ERR: u32 = 0x8;
const POLL_HUP: u32 = 0x10;

/// A thread that waits for longer than this gives up what it keeps for itself.
pub(crate) const LONG: Duration = Duration::from_secs(1);

type Post = Box<dyn FnOnce(&Env) -> Result<(), Thrown> + Send>;

/// A function of a library of the app, with its arguments.
pub(crate) struct GuestCall {
    pub function: u64,
    pub arguments: Vec<Argument>,
    /// Runs when the function has returned.
    pub after: Option<Box<dyn FnOnce() + Send>>,
}

/// Something that a thread does before its next message.
pub(crate) enum Work {
    Java(Post),
    Guest(GuestCall),
}

/// A descriptor of `ALooper_addFd`. Without a function, the poll returns `ident`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GuestWatch {
    pub ident: i32,
    pub events: i32,
    pub function: u64,
    pub data: u64,
}

/// Who hears about a descriptor.
#[derive(Clone, Copy)]
enum Watch {
    /// The listener in the `MessageQueue`, with the events that it wants.
    Java(i32),
    Guest(GuestWatch),
}

/// A descriptor of a Java listener: its events, and those that it wants.
type ForJava = (Fd, i32, i32);

/// What a poll has found.
pub(crate) struct Found {
    /// Descriptors with their events and who watches them.
    ready: Vec<(Fd, i32, Watch)>,
    pub woken: bool,
}

pub(crate) struct Looper {
    os: Arc<Os>,
    epoll: Fd,
    wake: Fd,
    /// Set when the wake descriptor has a value, so that many wakes cost one write.
    awake: AtomicBool,
    polling: AtomicBool,
    /// When the thread began to wait and when it will go on by itself, or None while it runs.
    asleep: Mutex<Option<(Instant, Option<Instant>)>>,
    watched: Mutex<HashMap<Fd, Watch>>,
    posts: Mutex<VecDeque<Work>>,
    /// Descriptors without a function that were ready together with others. Polls of guest code return them one by one.
    pub answers: Mutex<VecDeque<(Fd, i32, GuestWatch)>>,
}

/// The Rust side of a `MessageQueue`.
pub(crate) struct Queue(pub Arc<Looper>);

/// The looper of each thread that has one, and that of the main thread, which is the first.
#[derive(Default)]
struct Loopers {
    threads: Mutex<HashMap<ThreadId, Weak<Looper>>>,
    main: OnceLock<Arc<Looper>>,
}

/// The looper of the main thread, once it exists.
pub(crate) fn main(vm: &Vm) -> Option<Arc<Looper>> {
    vm.extension::<Loopers>().main.get().cloned()
}

impl Looper {
    fn new(os: &Arc<Os>) -> Result<Self, Errno> {
        let epoll = os.epoll_create(EPOLL_CLOEXEC)?;
        let wake = os.eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC)?;
        os.epoll_ctl(epoll, EPOLL_CTL_ADD, wake, EpollEvent { events: POLL_IN, data: wake as u64 })?;
        Ok(Self {
            os: os.clone(),
            epoll,
            wake,
            awake: AtomicBool::new(false),
            polling: AtomicBool::new(false),
            asleep: Mutex::default(),
            watched: Mutex::default(),
            posts: Mutex::default(),
            answers: Mutex::default(),
        })
    }

    /// The looper of the calling thread. Makes one if there is none.
    pub fn of_thread(vm: &Vm) -> Result<Arc<Self>, Errno> {
        let loopers = vm.extension::<Loopers>();
        let is_main = loopers.main.get().is_none();
        let mut threads = loopers.threads.lock();
        let id = std::thread::current().id();
        if let Some(looper) = threads.get(&id).and_then(Weak::upgrade) {
            return Ok(looper);
        }
        let looper = Arc::new(Self::new(vm.os())?);
        threads.retain(|_, l| l.strong_count() > 0);
        threads.insert(id, Arc::downgrade(&looper));
        if is_main {
            // Only the main thread comes here before any other thread runs.
            let _ = loopers.main.set(looper.clone());
        }
        Ok(looper)
    }

    /// The looper of the calling thread, if it has one.
    pub fn of_this_thread(vm: &Vm) -> Option<Arc<Self>> {
        let id = std::thread::current().id();
        vm.extension::<Loopers>().threads.lock().get(&id).and_then(Weak::upgrade)
    }

    /// Since when the thread waits for work. None while it works, and while it has work that the host has not let it begin.
    pub fn asleep_since(&self) -> Option<Instant> {
        let (since, until) = (*self.asleep.lock())?;
        let is_due = self.awake.load(Ordering::SeqCst) || until.is_some_and(|until| until <= Instant::now());
        (!is_due).then_some(since)
    }

    pub fn wake(&self) {
        if !self.awake.swap(true, Ordering::SeqCst) {
            // The only failure is a full counter, and then the thread wakes anyway.
            let _ = self.os.write(self.wake, &1u64.to_ne_bytes());
        }
    }

    /// Runs `work` on the thread of the looper, before its next message.
    pub fn post(&self, work: impl FnOnce(&Env) -> Result<(), Thrown> + Send + 'static) {
        self.posts.lock().push_back(Work::Java(Box::new(work)));
        self.wake();
    }

    /// Runs a function of the app's libraries on the thread of the looper.
    pub fn post_call(&self, call: GuestCall) {
        self.posts.lock().push_back(Work::Guest(call));
        self.wake();
    }

    /// Takes the work that is there now. What comes later waits for the next poll, so messages get their turn.
    pub fn take_work(&self) -> VecDeque<Work> {
        std::mem::take(&mut *self.posts.lock())
    }

    fn watch(&self, fd: Fd, events: i32) -> Result<(), Errno> {
        if events == 0 {
            return self.forget(fd).map(|_| ());
        }
        self.add(fd, events, Watch::Java(events))
    }

    /// `ALooper_addFd`. It takes the place of an earlier one for the same descriptor.
    pub fn watch_for_guest(&self, fd: Fd, watch: GuestWatch) -> Result<(), Errno> {
        self.add(fd, watch.events, Watch::Guest(watch))
    }

    fn add(&self, fd: Fd, events: i32, watch: Watch) -> Result<(), Errno> {
        let mut watched = self.watched.lock();
        let bit = |on: i32, bit: u32| if events & on != 0 { bit } else { 0 };
        let event = EpollEvent { events: bit(INPUT, POLL_IN) | bit(OUTPUT, POLL_OUT), data: fd as u64 };
        let operation = if watched.contains_key(&fd) { EPOLL_CTL_MOD } else { EPOLL_CTL_ADD };
        match self.os.epoll_ctl(self.epoll, operation, fd, event) {
            // The app has closed the descriptor and got its number again for another file.
            Err(Errno::ENOENT) => self.os.epoll_ctl(self.epoll, EPOLL_CTL_ADD, fd, event)?,
            other => other?,
        }
        watched.insert(fd, watch);
        Ok(())
    }

    /// Ends the watch of a descriptor. False when there was none.
    pub fn forget(&self, fd: Fd) -> Result<bool, Errno> {
        let known = self.watched.lock().remove(&fd).is_some();
        if known {
            // A closed descriptor has left the set by itself.
            match self.os.epoll_ctl(self.epoll, EPOLL_CTL_DEL, fd, EpollEvent::default()) {
                Ok(()) | Err(Errno::EBADF | Errno::ENOENT) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(known)
    }

    /// Sleeps until something is ready. `None` as the time waits without an end. `blocking` runs the wait itself.
    pub fn wait(
        &self,
        timeout: Option<Duration>,
        blocking: impl FnOnce(&mut dyn FnMut() -> usize) -> usize,
    ) -> Found {
        let timeout = if self.posts.lock().is_empty() { timeout } else { Some(Duration::ZERO) };
        let mut events = [EpollEvent::default(); 16];
        self.polling.store(true, Ordering::Relaxed);
        let now = Instant::now();
        let end = timeout.and_then(|t| now.checked_add(t));
        *self.asleep.lock() = Some((now, end));
        // An interruption is like a wake: the caller looks at its messages and comes back.
        let count = blocking(&mut || {
            // The time goes on while the computer sleeps or the process stands still.
            let left = || end.map(|end| end.saturating_duration_since(Instant::now()));
            let first = left().map_or(LONG, |left| left.min(LONG));
            match self.os.epoll_wait(self.epoll, &mut events, Some(first)) {
                Ok(0) if first == LONG => {
                    quiet::tidy_thread();
                    self.os.epoll_wait(self.epoll, &mut events, left()).unwrap_or(0)
                }
                count => count.unwrap_or(0),
            }
        });
        *self.asleep.lock() = None;
        self.polling.store(false, Ordering::Relaxed);
        let mut found = Found { ready: Vec::new(), woken: false };
        for event in &events[..count] {
            let fd = event.data as Fd;
            if fd == self.wake {
                // First the counter, then the flag. A wake between them finds the flag set and writes nothing, but the
                // caller has not looked at its messages yet.
                let _ = self.os.read(self.wake, &mut [0; 8]);
                self.awake.store(false, Ordering::SeqCst);
                found.woken = true;
                continue;
            }
            let bit = |on: u32, bit: i32| if event.events & on != 0 { bit } else { 0 };
            let seen =
                bit(POLL_IN, INPUT) | bit(POLL_OUT, OUTPUT) | bit(POLL_ERR, ERROR) | bit(POLL_HUP, HANG_UP);
            if let Some(watch) = self.watched.lock().get(&fd) {
                found.ready.push((fd, seen, *watch));
            }
        }
        found
    }

    /// Calls the functions of guest code for ready descriptors. Those without one go to `answers`. Returns the rest, which is
    /// for Java code, and whether a function was called.
    pub fn dispatch<E>(
        &self,
        found: Found,
        mut call: impl FnMut(GuestCall) -> Result<u64, E>,
    ) -> Result<(Vec<ForJava>, bool), E> {
        let (mut java, mut called) = (Vec::new(), false);
        for (fd, seen, watch) in found.ready {
            match watch {
                Watch::Java(wanted) => java.push((fd, seen, wanted)),
                Watch::Guest(w) if w.function == 0 => self.answers.lock().push_back((fd, seen, w)),
                Watch::Guest(w) => {
                    called = true;
                    let arguments = vec![(fd as u64).into(), (seen as u64).into(), w.data.into()];
                    // Zero means that it wants no more calls, unless it has made a new watch itself.
                    if call(GuestCall { function: w.function, arguments, after: None })? as i32 == 0
                        && self.is_watched_by(fd, w)
                    {
                        let _ = self.forget(fd);
                    }
                }
            }
        }
        Ok((java, called))
    }

    fn is_watched_by(&self, fd: Fd, watch: GuestWatch) -> bool {
        matches!(self.watched.lock().get(&fd), Some(Watch::Guest(w)) if *w == watch)
    }

    /// Waits once, then runs what is due. `queue` gets the events of descriptors.
    fn poll_once(&self, env: &Env, queue: Ref, timeout_ms: i32) -> Result<(), Thrown> {
        let timeout = (timeout_ms >= 0).then(|| Duration::from_millis(timeout_ms as u64));
        let found = self.wait(timeout, |wait| env.blocking(wait));
        let (java, _) = self.dispatch(found, |call| run_call(env, call))?;
        // Only polls of guest code want them.
        self.answers.lock().clear();
        for (fd, seen, before) in java {
            // Java has one bit for both kinds of an end.
            let seen = if seen & HANG_UP != 0 { seen & !HANG_UP | ERROR } else { seen };
            let wanted: i32 = env.call(queue, "dispatchEvents", "(II)I", (fd, seen))?;
            if wanted != before {
                // The app may have closed the descriptor in its listener.
                let _ = self.watch(fd, wanted);
            }
        }
        for work in self.take_work() {
            match work {
                Work::Java(work) => work(env)?,
                Work::Guest(call) => run_call(env, call).map(|_| ())?,
            }
        }
        Ok(())
    }
}

/// Runs a function of the app's libraries on a thread of Java code.
fn run_call(env: &Env, call: GuestCall) -> Result<u64, Thrown> {
    let jni = crate::session::session(env).jni();
    let jni = jni.ok_or_else(|| env.throw_state("no machine code runs"))?;
    let result = jni.call(env, call.function, |_| call.arguments);
    if let Some(after) = call.after {
        after();
    }
    result
}

impl Drop for Looper {
    fn drop(&mut self) {
        for fd in [self.epoll, self.wake] {
            // Nobody else knows these descriptors.
            let _ = self.os.close(fd);
        }
    }
}

/// The looper behind a `MessageQueue` object.
pub(crate) fn of_queue(env: &Env, queue: Ref) -> Result<Arc<Looper>, Thrown> {
    let raw = env.field::<i64>(queue, "mPtr")?;
    match Peer::<Queue>::from_raw(env, raw) {
        Some(queue) => Ok(queue.0.clone()),
        None => Err(env.throw_state("the message queue is not running")),
    }
}

fn init(env: &Env) -> Result<Peer<Queue>, Thrown> {
    let looper = Looper::of_thread(env.vm());
    let looper =
        looper.map_err(|e| env.throw_state(&format!("cannot make a message queue: {}", e.message())))?;
    Ok(Peer::new(env, Queue(looper)))
}

fn poll_once(env: &Env, this: Ref, queue: Peer<Queue>, timeout_ms: i32) -> Result<(), Thrown> {
    queue.0.poll_once(env, this, timeout_ms)
}

fn watch(env: &Env, queue: Peer<Queue>, fd: i32, events: i32) -> Result<(), Thrown> {
    let done = queue.0.watch(fd, events);
    done.map_err(|e| env.throw_argument(&format!("cannot watch descriptor {fd}: {}", e.message())))
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/os/MessageQueue")
        .method("nativeInit", "()J", init)
        .method("nativeDestroy", "(J)V", |_: &Env, queue: Peer<Queue>| queue.free())
        .method("nativePollOnce", "(JI)V", poll_once)
        .method("nativeWake", "(J)V", |_: &Env, queue: Peer<Queue>| queue.0.wake())
        .method("nativeIsPolling", "(J)Z", |_: &Env, queue: Peer<Queue>| {
            queue.0.polling.load(Ordering::Relaxed)
        })
        .method("nativeSetFileDescriptorEvents", "(JII)V", watch);
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU32;

    use bareapk_os::OsConfig;

    use super::*;

    #[test]
    fn a_standstill_is_part_of_the_time() {
        let looper = Looper::new(&Os::new(OsConfig::default()).unwrap()).unwrap();
        let start = Instant::now();
        looper.wait(Some(Duration::from_secs(2)), |wait| {
            std::thread::sleep(Duration::from_millis(1900));
            wait()
        });
        let took = start.elapsed().as_millis();
        assert!((2000..3500).contains(&took), "it took {took} ms");
    }

    #[test]
    fn no_wake_is_lost() {
        const ROUNDS: u32 = 100_000;
        const LONG: Duration = Duration::from_secs(2);
        let looper = Arc::new(Looper::new(&Os::new(OsConfig::default()).unwrap()).unwrap());
        let (sent, seen) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
        let waiter = {
            let (looper, sent, seen) = (looper.clone(), sent.clone(), seen.clone());
            std::thread::spawn(move || {
                while seen.load(Ordering::SeqCst) < ROUNDS {
                    let start = Instant::now();
                    looper.wait(Some(LONG), |wait| wait());
                    assert!(start.elapsed() < LONG, "it slept through round {}", sent.load(Ordering::SeqCst));
                    seen.store(sent.load(Ordering::SeqCst), Ordering::SeqCst);
                }
            })
        };
        // Two wakes shortly after each other. The second one often comes while the first one is read.
        for round in 1..=ROUNDS {
            sent.fetch_max(round, Ordering::SeqCst);
            looper.wake();
            if round % 2 == 0 {
                while seen.load(Ordering::SeqCst) < round && !waiter.is_finished() {
                    std::hint::spin_loop();
                }
            } else {
                (0..round % 512).for_each(|_| std::hint::spin_loop());
            }
        }
        waiter.join().unwrap();
    }
}
