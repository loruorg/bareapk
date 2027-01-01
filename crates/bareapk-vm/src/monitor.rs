//! `synchronized`, `wait` and `notify`.
//!
//! The lock word of an object is zero, or has the owner in the low 16 bits and how often it entered again in the next
//! 12, or, with bit 30 set, the number of a [`Monitor`]. Bit 31 stays clear, because the platform's code reads a hash
//! from words that have it.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::Instant;

use crate::object::{LOCK_WORD, Ref};
use crate::thread::{Shared, Woken};
use crate::{Env, Thrown};

const HEAVY: u32 = 1 << 30;
const OWNER: u32 = 0xffff;
const ONCE: u32 = 1 << 16;
const COUNT: u32 = 0xfff << 16;

#[derive(Default)]
struct State {
    owner: u32,
    /// How often the owner entered again.
    again: u32,
    waiting: VecDeque<Arc<Shared>>,
}

/// A lock that threads have fought for or waited on.
#[derive(Default)]
pub(crate) struct Monitor {
    state: Mutex<State>,
    free: Condvar,
    /// Threads that are about to use the monitor. The collector does not take it away then.
    users: AtomicUsize,
    /// The object that it belongs to, or zero.
    object: AtomicU32,
}

#[derive(Default)]
pub(crate) struct Monitors {
    all: RwLock<Vec<Arc<Monitor>>>,
    unused: Mutex<Vec<u32>>,
}

impl Monitors {
    fn get(&self, index: u32) -> Arc<Monitor> {
        self.all.read().unwrap_or_else(|e| e.into_inner())[index as usize].clone()
    }

    fn take(&self) -> (u32, Arc<Monitor>) {
        if let Some(i) = self.unused.lock().unwrap_or_else(|e| e.into_inner()).pop() {
            return (i, self.get(i));
        }
        let mut all = self.all.write().unwrap_or_else(|e| e.into_inner());
        let m = Arc::new(Monitor::default());
        all.push(m.clone());
        (all.len() as u32 - 1, m)
    }

    fn give(&self, index: u32) {
        self.unused.lock().unwrap_or_else(|e| e.into_inner()).push(index);
    }

    /// Lets every thread go that waits for a monitor and ends.
    pub fn end(&self) {
        for m in self.all.read().unwrap_or_else(|e| e.into_inner()).iter() {
            // The lock makes sure that a thread is either before its test or already waiting.
            drop(m.state.lock().unwrap_or_else(|e| e.into_inner()));
            m.free.notify_all();
        }
    }

    /// A thread has ended and gives nothing back any more, so this takes its monitors away. The lock word of an object that nobody has
    /// waited for still has the number of the thread, and whoever comes next asks [`Threads::is_gone`](crate::thread::Threads::is_gone).
    pub fn take_from(&self, owner: u32) {
        for m in self.all.read().unwrap_or_else(|e| e.into_inner()).iter() {
            let mut s = m.state.lock().unwrap_or_else(|e| e.into_inner());
            if s.owner == owner {
                (s.owner, s.again) = (0, 0);
                drop(s);
                m.free.notify_one();
            }
        }
    }

    /// The monitor of a lock word, if it has one.
    pub fn of_word(word: u32) -> Option<u32> {
        (word & HEAVY != 0).then_some(word & !HEAVY)
    }

    /// Takes monitors away from dead objects, and from living ones that nobody uses. The world is stopped.
    pub fn sweep(&self, is_alive: impl Fn(Ref) -> bool, lock_word: impl Fn(Ref) -> *const AtomicU32) {
        let all = self.all.read().unwrap_or_else(|e| e.into_inner());
        for (i, m) in all.iter().enumerate() {
            let object = Ref::from_offset(m.object.load(Relaxed));
            if object.is_null() {
                continue;
            }
            let mut s = m.state.lock().unwrap_or_else(|e| e.into_inner());
            if is_alive(object) {
                if s.owner != 0 || !s.waiting.is_empty() || m.users.load(SeqCst) != 0 {
                    continue;
                }
                // SAFETY: the object is alive, so its lock word is too.
                unsafe { &*lock_word(object) }.store(0, Relaxed);
            }
            *s = State::default();
            m.object.store(0, Relaxed);
            self.give(i as u32);
        }
    }
}

impl Env {
    pub(crate) fn lock_word(&self, o: Ref) -> &AtomicU32 {
        // SAFETY: each object has a lock word, which is only accessed by atomics.
        unsafe { AtomicU32::from_ptr(self.at(o.offset() + LOCK_WORD).cast()) }
    }

    /// Enters the monitor of `o`, which is not null. When the runtime is over, a thread does not wait for an owner that may be gone.
    #[inline]
    pub fn monitor_enter(&self, o: Ref) {
        if self.lock_word(o).compare_exchange(0, self.tid(), Acquire, Relaxed).is_err() {
            self.enter_slow(o, false);
        }
    }

    /// The same for Java code. A thread that ends while it waits does not enter, and throws what ends it.
    #[inline]
    pub(crate) fn enter_block(&self, o: Ref) -> Result<(), Thrown> {
        if self.lock_word(o).compare_exchange(0, self.tid(), Acquire, Relaxed).is_ok() {
            return Ok(());
        }
        self.enter_or_leave(o)
    }

    /// Apart from the code around it, which the interpreter has in its loop.
    #[cold]
    #[inline(never)]
    fn enter_or_leave(&self, o: Ref) -> Result<(), Thrown> {
        if self.enter_slow(o, true) {
            return Ok(());
        }
        self.stop_here();
        Err(self.pending())
    }

    /// False when the thread has given up, because it `can_leave` and ends.
    #[cold]
    fn enter_slow(&self, o: Ref, can_leave: bool) -> bool {
        let word = self.lock_word(o);
        let me = self.tid();
        let mut spins = 0;
        loop {
            let w = word.load(Relaxed);
            if w == 0 {
                if word.compare_exchange(0, me, Acquire, Relaxed).is_ok() {
                    return true;
                }
            } else if let Some(i) = Monitors::of_word(w) {
                let monitor = self.vm().monitors.get(i);
                return self.enter_heavy(&monitor, 0, can_leave);
            } else if w & OWNER == me && w & COUNT != COUNT {
                // Only the owner changes a word that it owns, except for making it heavy.
                if word.compare_exchange(w, w + ONCE, Relaxed, Relaxed).is_ok() {
                    return true;
                }
            } else if w & OWNER != me && spins < 100 {
                spins += 1;
                std::hint::spin_loop();
            } else {
                self.make_heavy(o, w);
            }
        }
    }

    /// Moves the owner and the count into a monitor. Does nothing if the word changed meanwhile.
    fn make_heavy(&self, o: Ref, w: u32) {
        let monitors = &self.vm().monitors;
        let (index, monitor) = monitors.take();
        let mut s = monitor.state.lock().unwrap_or_else(|e| e.into_inner());
        s.owner = w & OWNER;
        s.again = (w & COUNT) >> 16;
        if self.lock_word(o).compare_exchange(w, HEAVY | index, AcqRel, Relaxed).is_err() {
            *s = State::default();
            drop(s);
            monitors.give(index);
        } else {
            monitor.object.store(o.offset(), Relaxed);
        }
    }

    fn enter_heavy(&self, m: &Monitor, again: u32, can_leave: bool) -> bool {
        let me = self.tid();
        let mut s = m.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.owner == me {
            s.again += 1;
            return true;
        }
        let is_free = |owner: u32| owner == 0 || self.vm().threads.is_gone(owner);
        if is_free(s.owner) {
            (s.owner, s.again) = (me, again);
            return true;
        }
        drop(s);
        m.users.fetch_add(1, SeqCst);
        let gives_up = || self.shared.is_leaving() && (can_leave || self.vm().is_over());
        let has_it = self.wait_blocked(|| {
            let guard = m.state.lock().unwrap_or_else(|e| e.into_inner());
            let is_taken = |s: &mut State| !is_free(s.owner) && !gives_up();
            let mut s = m.free.wait_while(guard, is_taken).unwrap_or_else(|e| e.into_inner());
            let enters = is_free(s.owner) && !gives_up();
            if enters {
                (s.owner, s.again) = (me, again);
            } else {
                // Another thread can wait too.
                m.free.notify_one();
            }
            enters
        });
        m.users.fetch_sub(1, SeqCst);
        has_it
    }

    /// Leaves the monitor of `o`. Throws `IllegalMonitorStateException` if this thread is not in it.
    #[inline]
    pub fn monitor_exit(&self, o: Ref) -> Result<(), Thrown> {
        if self.lock_word(o).compare_exchange(self.tid(), 0, Release, Relaxed).is_ok() {
            return Ok(());
        }
        self.exit_slow(o)
    }

    #[cold]
    fn exit_slow(&self, o: Ref) -> Result<(), Thrown> {
        let word = self.lock_word(o);
        let me = self.tid();
        loop {
            let w = word.load(Relaxed);
            if let Some(i) = Monitors::of_word(w) {
                let monitor = self.vm().monitors.get(i);
                let mut s = monitor.state.lock().unwrap_or_else(|e| e.into_inner());
                if s.owner != me {
                    drop(s);
                    return Err(self.not_owner(o));
                }
                if s.again > 0 {
                    s.again -= 1;
                } else {
                    s.owner = 0;
                    drop(s);
                    monitor.free.notify_one();
                }
                return Ok(());
            }
            if w & OWNER != me || w == 0 {
                return Err(self.not_owner(o));
            }
            let less = if w & COUNT == 0 { 0 } else { w - ONCE };
            if word.compare_exchange(w, less, Release, Relaxed).is_ok() {
                return Ok(());
            }
        }
    }

    fn not_owner(&self, o: Ref) -> Thrown {
        if self.shared.is_leaving() {
            // Threads that end do not wait for monitors, so this is no fault of the code.
            self.stop_here();
            return self.pending();
        }
        let name = self.class_of(o).name();
        let text = format!("object of type {name} is not locked by this thread");
        self.throw("java/lang/IllegalMonitorStateException", &text)
    }

    /// True if this thread is in the monitor of `o`.
    pub fn holds_lock(&self, o: Ref) -> bool {
        let w = self.lock_word(o).load(Relaxed);
        let owner = match Monitors::of_word(w) {
            Some(i) => self.vm().monitors.get(i).state.lock().unwrap_or_else(|e| e.into_inner()).owner,
            None => w & OWNER,
        };
        owner == self.tid()
    }

    fn own_monitor(&self, o: Ref) -> Result<Arc<Monitor>, Thrown> {
        if !self.holds_lock(o) {
            return Err(self.not_owner(o));
        }
        loop {
            let w = self.lock_word(o).load(Relaxed);
            match Monitors::of_word(w) {
                Some(i) => return Ok(self.vm().monitors.get(i)),
                None => self.make_heavy(o, w),
            }
        }
    }

    /// `Object.wait`. No time limit if `until` is None.
    pub fn monitor_wait(&self, o: Ref, until: Option<Instant>) -> Result<(), Thrown> {
        let m = self.own_monitor(o)?;
        if self.shared.interrupted.swap(false, SeqCst) {
            return Err(self.throw("java/lang/InterruptedException", ""));
        }
        self.clear_notified();
        let mut s = m.state.lock().unwrap_or_else(|e| e.into_inner());
        let again = s.again;
        s.waiting.push_back(self.shared.clone());
        (s.owner, s.again) = (0, 0);
        // After `notify`, nothing but this count tells the collector that the thread comes back.
        m.users.fetch_add(1, SeqCst);
        drop(s);
        m.free.notify_one();
        let mut woken = self.wait_notified(until);
        let mut s = m.state.lock().unwrap_or_else(|e| e.into_inner());
        match s.waiting.iter().position(|t| Arc::ptr_eq(t, &self.shared)) {
            Some(i) => {
                s.waiting.remove(i);
            }
            // Somebody chose this thread in the meantime, and that must not get lost.
            None => woken = Woken::Notified,
        }
        drop(s);
        let has_it = self.enter_heavy(&m, again, true);
        m.users.fetch_sub(1, SeqCst);
        if !has_it {
            self.stop_here();
            return Err(self.pending());
        }
        if woken == Woken::Interrupted {
            self.shared.interrupted.store(false, SeqCst);
            return Err(self.throw("java/lang/InterruptedException", ""));
        }
        Ok(())
    }

    /// `Object.notify`, or `notifyAll` if `all` is set.
    pub fn monitor_notify(&self, o: Ref, all: bool) -> Result<(), Thrown> {
        if !self.holds_lock(o) {
            return Err(self.not_owner(o));
        }
        // A word without a monitor has no waiting threads.
        let Some(i) = Monitors::of_word(self.lock_word(o).load(Relaxed)) else { return Ok(()) };
        let m = self.vm().monitors.get(i);
        let mut s = m.state.lock().unwrap_or_else(|e| e.into_inner());
        let n = if all { s.waiting.len() } else { 1.min(s.waiting.len()) };
        for t in s.waiting.drain(..n) {
            t.notify();
        }
        Ok(())
    }
}
