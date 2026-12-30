//! `android.os.MessageQueue`: the waiting part of a looper.
//!
//! A thread sleeps in `epoll_wait` until its next message is due, a descriptor is ready, or somebody wakes it. Rust code of
//! the session, such as input and the display, hands its work to a thread with [`Looper::post`].

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use bareapk_os::abi::{
    EFD_CLOEXEC, EFD_NONBLOCK, EPOLL_CLOEXEC, EPOLL_CTL_ADD, EPOLL_CTL_DEL, EPOLL_CTL_MOD,
};
use bareapk_os::{EpollEvent, Errno, Fd, Os};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown, Vm};
use parking_lot::Mutex;

/// Events as `MessageQueue.OnFileDescriptorEventListener` has them.
const INPUT: i32 = 1;
const OUTPUT: i32 = 2;
const ERROR: i32 = 4;

const POLL_IN: u32 = 0x1;
const POLL_OUT: u32 = 0x4;
const POLL_ERR: u32 = 0x8;
const POLL_HUP: u32 = 0x10;

type Post = Box<dyn FnOnce(&Env) -> Result<(), Thrown> + Send>;

pub(crate) struct Looper {
    os: Arc<Os>,
    epoll: Fd,
    wake: Fd,
    /// Set when the wake descriptor has a value, so that many wakes cost one write.
    awake: AtomicBool,
    polling: AtomicBool,
    /// When the thread began to wait, or None while it runs.
    asleep: Mutex<Option<Instant>>,
    /// Descriptors that Java code watches, with their events.
    watched: Mutex<HashMap<Fd, i32>>,
    posts: Mutex<VecDeque<Post>>,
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
        })
    }

    /// The looper of the calling thread. Makes one if there is none.
    pub fn of_thread(env: &Env) -> Result<Arc<Self>, Errno> {
        let loopers = env.vm().extension::<Loopers>();
        let is_main = loopers.main.get().is_none();
        let mut threads = loopers.threads.lock();
        let id = std::thread::current().id();
        if let Some(looper) = threads.get(&id).and_then(Weak::upgrade) {
            return Ok(looper);
        }
        let looper = Arc::new(Self::new(env.vm().os())?);
        threads.retain(|_, l| l.strong_count() > 0);
        threads.insert(id, Arc::downgrade(&looper));
        if is_main {
            // Only the main thread comes here before any other thread runs.
            let _ = loopers.main.set(looper.clone());
        }
        Ok(looper)
    }

    /// The looper of the calling thread, if it has one.
    pub fn of_this_thread(env: &Env) -> Option<Arc<Self>> {
        let id = std::thread::current().id();
        env.vm().extension::<Loopers>().threads.lock().get(&id).and_then(Weak::upgrade)
    }

    /// Since when the thread waits for work, or None while it works.
    pub fn asleep_since(&self) -> Option<Instant> {
        *self.asleep.lock()
    }

    pub fn wake(&self) {
        if !self.awake.swap(true, Ordering::SeqCst) {
            // The only failure is a full counter, and then the thread wakes anyway.
            let _ = self.os.write(self.wake, &1u64.to_ne_bytes());
        }
    }

    /// Runs `work` on the thread of the looper, before its next message.
    pub fn post(&self, work: impl FnOnce(&Env) -> Result<(), Thrown> + Send + 'static) {
        self.posts.lock().push_back(Box::new(work));
        self.wake();
    }

    fn watch(&self, fd: Fd, events: i32) -> Result<(), Errno> {
        let mut watched = self.watched.lock();
        if events == 0 {
            return match watched.remove(&fd) {
                Some(_) => self.os.epoll_ctl(self.epoll, EPOLL_CTL_DEL, fd, EpollEvent::default()),
                None => Ok(()),
            };
        }
        let bit = |on: i32, bit: u32| if events & on != 0 { bit } else { 0 };
        let event = EpollEvent { events: bit(INPUT, POLL_IN) | bit(OUTPUT, POLL_OUT), data: fd as u64 };
        let operation = if watched.contains_key(&fd) { EPOLL_CTL_MOD } else { EPOLL_CTL_ADD };
        self.os.epoll_ctl(self.epoll, operation, fd, event)?;
        watched.insert(fd, events);
        Ok(())
    }

    /// Waits once, then runs what is due. `queue` gets the events of descriptors.
    fn poll_once(&self, env: &Env, queue: Ref, timeout_ms: i32) -> Result<(), Thrown> {
        let timeout = match timeout_ms {
            _ if !self.posts.lock().is_empty() => Some(Duration::ZERO),
            ..0 => None,
            ms => Some(Duration::from_millis(ms as u64)),
        };
        let mut events = [EpollEvent::default(); 16];
        self.polling.store(true, Ordering::Relaxed);
        *self.asleep.lock() = Some(Instant::now());
        let ready = env.blocking(|| self.os.epoll_wait(self.epoll, &mut events, timeout));
        *self.asleep.lock() = None;
        self.polling.store(false, Ordering::Relaxed);
        // An interruption is like a wake: the caller looks at its messages and comes back.
        let ready = ready.unwrap_or(0);
        for event in &events[..ready] {
            let fd = event.data as Fd;
            if fd == self.wake {
                self.awake.store(false, Ordering::SeqCst);
                let _ = self.os.read(self.wake, &mut [0; 8]);
                continue;
            }
            let bit = |on: u32, bit: i32| if event.events & on != 0 { bit } else { 0 };
            let seen = bit(POLL_IN, INPUT) | bit(POLL_OUT, OUTPUT) | bit(POLL_ERR | POLL_HUP, ERROR);
            let Some(before) = self.watched.lock().get(&fd).copied() else { continue };
            let wanted: i32 = env.call(queue, "dispatchEvents", "(II)I", (fd, seen))?;
            if wanted != before {
                // The app may have closed the descriptor in its listener.
                let _ = self.watch(fd, wanted);
            }
        }
        // Work that is posted meanwhile waits for the next round, so messages get their turn.
        let due = std::mem::take(&mut *self.posts.lock());
        for work in due {
            work(env)?;
        }
        Ok(())
    }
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
    let looper = Looper::of_thread(env);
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
