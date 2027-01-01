//! `android.os.MessageQueue`: the waiting part of a looper.
//!
//! A thread sleeps in `epoll_wait` until its next message is due, a descriptor is ready, or somebody wakes it. Rust code of
//! the session, such as input and the display, hands its work to a thread with [`Looper::post`].

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use bareapk_os::abi::{
    EFD_CLOEXEC, EFD_NONBLOCK, EPOLL_CLOEXEC, EPOLL_CTL_ADD, EPOLL_CTL_DEL, EPOLL_CTL_MOD,
};
use bareapk_os::{EpollEvent, Errno, Fd, Os};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown, Vm};
use parking_lot::Mutex;

use crate::code::{GuestCall, GuestWatch};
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

/// Something that a thread does before its next message.
pub(crate) enum Work {
    Java(Post),
    Guest(GuestCall),
}

/// Who hears about a descriptor.
#[derive(Clone, Copy)]
enum Watch {
    /// The listener in the `MessageQueue`, with the events that it wants.
    Java(i32),
    Guest(GuestWatch),
}

/// A descriptor of a Java listener: its events, those that it wants, and the number of the watch.
type ForJava = (Fd, i32, i32, u64);

/// What a poll has found.
pub(crate) struct Found {
    /// Descriptors with their events, who watches them, and the number of the watch.
    ready: Vec<(Fd, i32, Watch, u64)>,
    pub woken: bool,
}

pub(crate) struct Looper {
    os: Arc<Os>,
    /// The set of descriptors that wake the thread.
    epoll: AtomicI32,
    /// The set has a descriptor that nobody can take out of it: it was closed while a copy of it is still open.
    stale: AtomicBool,
    wake: Fd,
    /// Set when the wake descriptor has a value, so that many wakes cost one write.
    awake: AtomicBool,
    polling: AtomicBool,
    /// When the thread began to wait and when it will go on by itself, or None while it runs.
    asleep: Mutex<Option<(Instant, Option<Instant>)>>,
    /// Each watch has a number of its own, because a descriptor can come again for another file.
    watched: Mutex<HashMap<Fd, (Watch, u64)>>,
    last: AtomicU64,
    /// None after the end of the runtime. Work can hold the looper, so what nobody does any more must not stay here.
    posts: Mutex<Option<VecDeque<Work>>>,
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

/// For a runtime that has ended: no thread of it does the work that still waits.
pub(crate) fn end(vm: &Vm) {
    let loopers = vm.extension::<Loopers>();
    let threads: Vec<_> = loopers.threads.lock().values().filter_map(Weak::upgrade).collect();
    threads.iter().chain(loopers.main.get()).for_each(|looper| looper.close());
}

/// The looper of the main thread, once it exists.
pub(crate) fn main(vm: &Vm) -> Option<Arc<Looper>> {
    vm.extension::<Loopers>().main.get().cloned()
}

/// An `epoll` set with the descriptor that wakes the thread.
fn new_set(os: &Os, wake: Fd) -> Result<Fd, Errno> {
    let epoll = os.epoll_create(EPOLL_CLOEXEC)?;
    // A thread of the system goes on when the app has ended.
    os.keep_file(epoll)?;
    os.epoll_ctl(epoll, EPOLL_CTL_ADD, wake, EpollEvent { events: POLL_IN, data: wake as u64 })?;
    Ok(epoll)
}

/// What the kernel shall look for.
fn event_for(fd: Fd, events: i32) -> EpollEvent {
    let bit = |on: i32, bit: u32| if events & on != 0 { bit } else { 0 };
    EpollEvent { events: bit(INPUT, POLL_IN) | bit(OUTPUT, POLL_OUT), data: fd as u64 }
}

impl Watch {
    fn events(&self) -> i32 {
        match self {
            Self::Java(events) => *events,
            Self::Guest(watch) => watch.events(),
        }
    }
}

impl Looper {
    fn new(os: &Arc<Os>) -> Result<Self, Errno> {
        let wake = os.eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC)?;
        os.keep_file(wake)?;
        Ok(Self {
            os: os.clone(),
            epoll: AtomicI32::new(new_set(os, wake)?),
            stale: AtomicBool::new(false),
            wake,
            awake: AtomicBool::new(false),
            polling: AtomicBool::new(false),
            asleep: Mutex::default(),
            watched: Mutex::default(),
            last: AtomicU64::new(0),
            posts: Mutex::new(Some(VecDeque::new())),
            answers: Mutex::default(),
        })
    }

    /// The looper of the calling thread. Makes one if there is none.
    pub fn of_thread(vm: &Vm) -> Result<Arc<Self>, Errno> {
        Self::of_thread_in(vm, vm.os())
    }

    /// The same for a thread of a program, whose descriptors are those of its own process.
    pub fn of_thread_in(vm: &Vm, os: &Arc<Os>) -> Result<Arc<Self>, Errno> {
        let loopers = vm.extension::<Loopers>();
        let is_main = loopers.main.get().is_none();
        let mut threads = loopers.threads.lock();
        let id = std::thread::current().id();
        if let Some(looper) = threads.get(&id).and_then(Weak::upgrade) {
            return Ok(looper);
        }
        let looper = Arc::new(Self::new(os)?);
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
        self.push(Work::Java(Box::new(work)));
    }

    /// Runs a function of the app's libraries on the thread of the looper.
    pub fn post_call(&self, call: GuestCall) {
        self.push(Work::Guest(call));
    }

    fn push(&self, work: Work) {
        // Work that comes too late is dropped after the lock is free again.
        let _late = match &mut *self.posts.lock() {
            Some(posts) => {
                posts.push_back(work);
                None
            }
            None => Some(work),
        };
        self.wake();
    }

    /// Drops the work that waits, and all that comes later. A thread that sleeps here wakes and ends.
    fn close(&self) {
        // The work goes after the lock is free again, because it can end other things.
        let _rest = self.posts.lock().take();
        self.wake();
    }

    /// Takes the work that is there now. What comes later waits for the next poll, so messages get their turn.
    pub fn take_work(&self) -> VecDeque<Work> {
        self.posts.lock().as_mut().map(std::mem::take).unwrap_or_default()
    }

    fn watch(&self, fd: Fd, events: i32) -> Result<(), Errno> {
        if events == 0 {
            return self.forget(fd).map(|_| ());
        }
        self.add(fd, events, Watch::Java(events))
    }

    /// `ALooper_addFd`. It takes the place of an earlier one for the same descriptor.
    pub fn watch_for_guest(&self, fd: Fd, watch: GuestWatch) -> Result<(), Errno> {
        self.add(fd, watch.events(), Watch::Guest(watch))
    }

    fn add(&self, fd: Fd, events: i32, watch: Watch) -> Result<(), Errno> {
        let mut watched = self.watched.lock();
        let (epoll, event) = (self.epoll.load(Ordering::Relaxed), event_for(fd, events));
        let operation = if watched.contains_key(&fd) { EPOLL_CTL_MOD } else { EPOLL_CTL_ADD };
        match self.os.epoll_ctl(epoll, operation, fd, event) {
            // The app has closed the descriptor and got its number again for another file.
            Err(Errno::ENOENT) => {
                self.os.epoll_ctl(epoll, EPOLL_CTL_ADD, fd, event)?;
                self.stale.store(true, Ordering::Relaxed);
            }
            other => other?,
        }
        watched.insert(fd, (watch, self.last.fetch_add(1, Ordering::Relaxed) + 1));
        Ok(())
    }

    /// Ends the watch of a descriptor. False when there was none.
    pub fn forget(&self, fd: Fd) -> Result<bool, Errno> {
        self.forget_if(fd, |_| true)
    }

    /// Ends the watch of a descriptor if it is the one that `fits`, by its number.
    fn forget_if(&self, fd: Fd, fits: impl FnOnce(u64) -> bool) -> Result<bool, Errno> {
        let mut watched = self.watched.lock();
        if !watched.get(&fd).is_some_and(|(_, number)| fits(*number)) {
            return Ok(false);
        }
        watched.remove(&fd);
        let epoll = self.epoll.load(Ordering::Relaxed);
        match self.os.epoll_ctl(epoll, EPOLL_CTL_DEL, fd, EpollEvent::default()) {
            Ok(()) => Ok(true),
            // It is closed already. If a copy of it is open, the set still wakes the thread for it.
            Err(Errno::EBADF | Errno::ENOENT) => {
                self.stale.store(true, Ordering::Relaxed);
                Ok(true)
            }
            Err(e) => Err(e),
        }
    }

    /// Makes a new set out of what is watched now. Only the thread of the looper does this, before it waits.
    fn renew(&self) {
        let watched = self.watched.lock();
        // Without a new set the old one still works, and wakes the thread too often.
        let Ok(new) = new_set(&self.os, self.wake) else { return };
        for (fd, (watch, _)) in &*watched {
            // A closed descriptor has nothing more to tell.
            let _ = self.os.epoll_ctl(new, EPOLL_CTL_ADD, *fd, event_for(*fd, watch.events()));
        }
        let _ = self.os.close(self.epoll.swap(new, Ordering::Relaxed));
    }

    /// Sleeps until something is ready. `None` as the time waits without an end. `blocking` runs the wait itself.
    pub fn wait(
        &self,
        timeout: Option<Duration>,
        blocking: impl FnOnce(&mut dyn FnMut() -> usize) -> usize,
    ) -> Found {
        if self.stale.swap(false, Ordering::Relaxed) {
            self.renew();
        }
        let epoll = self.epoll.load(Ordering::Relaxed);
        let has_work = self.posts.lock().as_ref().is_some_and(|posts| !posts.is_empty());
        let timeout = if has_work { Some(Duration::ZERO) } else { timeout };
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
            match self.os.epoll_wait(epoll, &mut events, Some(first)) {
                Ok(0) if first == LONG => {
                    quiet::tidy_thread();
                    self.os.epoll_wait(epoll, &mut events, left()).unwrap_or(0)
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
            if let Some((watch, number)) = self.watched.lock().get(&fd) {
                found.ready.push((fd, seen, *watch, *number));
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
        for (fd, seen, watch, number) in found.ready {
            match watch {
                Watch::Java(wanted) => java.push((fd, seen, wanted, number)),
                Watch::Guest(watch) => {
                    let Some(function) = watch.call(fd, seen) else {
                        self.answers.lock().push_back((fd, seen, watch));
                        continue;
                    };
                    called = true;
                    // Zero means that it wants no more calls, unless it has made a new watch itself.
                    if call(function)? as i32 == 0 {
                        let _ = self.forget_if(fd, |now| now == number);
                    }
                }
            }
        }
        Ok((java, called))
    }

    /// Does from now on only what Rust code posts, and nothing of the app. For the main thread of a process that has ended while others
    /// still need its services. Returns when the runtime ends.
    pub fn serve(&self, env: &Env) {
        self.watched.lock().clear();
        self.stale.store(true, Ordering::Relaxed);
        while !env.vm().is_over() {
            self.wait(None, |wait| env.blocking(wait));
            for work in self.take_work() {
                if let Work::Java(work) = work {
                    env.ignore(work(env));
                }
            }
        }
    }

    /// Waits once, then runs what is due. `queue` gets the events of descriptors.
    fn poll_once(&self, env: &Env, queue: Ref, timeout_ms: i32) -> Result<(), Thrown> {
        let timeout = (timeout_ms >= 0).then(|| Duration::from_millis(timeout_ms as u64));
        if timeout_ms != 0 {
            env.now_idle();
        }
        let found = self.wait(timeout, |wait| env.blocking(wait));
        let (java, _) = self.dispatch(found, |call| call.run(env))?;
        // Only polls of guest code want them.
        self.answers.lock().clear();
        for (fd, seen, before, number) in java {
            // Java has one bit for both kinds of an end.
            let seen = if seen & HANG_UP != 0 { seen & !HANG_UP | ERROR } else { seen };
            let wanted: i32 = env.call(queue, "dispatchEvents", "(II)I", (fd, seen))?;
            // The app may have closed the descriptor in its listener, and may watch a new one with its number.
            if wanted == 0 {
                let _ = self.forget_if(fd, |now| now == number);
            } else if wanted != before {
                let _ = self.watch(fd, wanted);
            }
        }
        let mut all = if env.is_leaving() { VecDeque::new() } else { self.take_work() };
        while let Some(work) = all.pop_front() {
            let done = match work {
                Work::Java(work) => work(env),
                Work::Guest(call) => call.run(env).map(|_| ()),
            };
            if done.is_err() || env.is_leaving() {
                // The rest is for the next poll, or for `serve` when the app has ended.
                if let Some(posts) = &mut *self.posts.lock() {
                    all.append(posts);
                    std::mem::swap(posts, &mut all);
                }
                self.wake();
                return done;
            }
        }
        Ok(())
    }
}

impl Drop for Looper {
    fn drop(&mut self) {
        for fd in [self.epoll.load(Ordering::Relaxed), self.wake] {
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
    fn a_closed_descriptor_wakes_nobody() {
        const SHORT: Duration = Duration::from_millis(50);
        let os = Os::new(OsConfig::default()).unwrap();
        let looper = Looper::new(&os).unwrap();
        let (first, end) = os.pipe2(0).unwrap();
        // With this copy the kernel goes on to look at the first pipe after its descriptor is closed.
        let copy = os.dup(first).unwrap();
        looper.watch(first, INPUT).unwrap();
        os.write(end, b"x").unwrap();
        let found = looper.wait(Some(Duration::from_secs(5)), |wait| wait());
        let [(fd, seen, _, number)] = found.ready[..] else { panic!("{} descriptors", found.ready.len()) };
        assert_eq!((fd, seen), (first, INPUT));

        os.close(first).unwrap();
        let (second, _) = os.pipe2(0).unwrap();
        assert_eq!(second, first, "a new descriptor has the lowest free number");
        looper.watch(second, INPUT).unwrap();
        assert!(!looper.forget_if(second, |now| now == number).unwrap(), "that is the watch of another file");
        let start = Instant::now();
        assert!(looper.wait(Some(SHORT), |wait| wait()).ready.is_empty());
        assert!(start.elapsed() >= SHORT, "it did not sleep");
        assert!(looper.forget(second).unwrap());
        os.close(copy).unwrap();
    }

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
