//! `futex`: threads that sleep until a word in memory changes.
//!
//! Each word has a list of waiters in one of the buckets of the process. A waiter looks at the word while it holds the lock of the
//! bucket, and a waker takes the same lock, so no wake-up is lost.
//!
//! A word has its address as its name. Only in the shared mapping of a file, the name comes from the place in the file, because
//! other processes have the same word at another address.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::time::Instant;

use parking_lot::Mutex;

use crate::errno::{Errno, Result};
use crate::{Os, Task};

struct Waiter {
    task: Arc<Task>,
    /// The name of the word that it waits for now, which `requeue` changes. Zero after a wake-up.
    word: AtomicUsize,
    bits: u32,
}

const BUCKETS: usize = 256;

pub(crate) struct Futexes {
    buckets: Box<[Mutex<VecDeque<Arc<Waiter>>>]>,
    /// Somebody has mapped a file to share it. Before that, no word needs another name.
    is_used: AtomicBool,
}

impl Futexes {
    pub fn new() -> Futexes {
        let buckets = (0..BUCKETS).map(|_| Mutex::default()).collect();
        Futexes { buckets, is_used: AtomicBool::new(false) }
    }

    /// Notes that a process maps a file to share it.
    pub fn expect_others(&self) {
        self.is_used.store(true, Ordering::Release);
    }

    fn index(addr: usize) -> usize {
        (addr >> 2).wrapping_mul(0x9e37_79b9_7f4a_7c15_u64 as usize) >> (usize::BITS - 8)
    }

    fn bucket(&self, addr: usize) -> &Mutex<VecDeque<Arc<Waiter>>> {
        &self.buckets[Self::index(addr)]
    }
}

impl Os {
    /// Where threads wait for a word, and its name there. Words that related processes have in common are in a place of their own.
    fn futex_place(&self, addr: usize) -> (&Futexes, usize) {
        if self.file_futexes.is_used.load(Ordering::Acquire)
            && let Some((file, at)) = self.memory.place_in_file(addr)
        {
            return (&self.file_futexes, name_of(file, at));
        }
        match self.common_futexes.get() {
            Some(common) if self.memory.is_shared(addr) => (common, addr),
            _ => (&self.futexes, addr),
        }
    }
}

/// The name of a word in a file. Two words have different ones, except by a chance that never comes.
fn name_of(file: u64, at: u64) -> usize {
    let mix = |v: u64| {
        let v = (v ^ v >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let v = (v ^ v >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        v ^ v >> 31
    };
    // Zero stands for no word.
    (mix(mix(file.wrapping_add(0x9e37_79b9_7f4a_7c15)) ^ at) | 1) as usize
}

/// The word of a futex.
///
/// # Safety
/// `addr` must be the address of an aligned word that stays mapped during the call.
unsafe fn word<'a>(addr: usize) -> &'a AtomicU32 {
    // SAFETY: the caller promises it.
    unsafe { AtomicU32::from_ptr(addr as *mut u32) }
}

/// Bits of the owner's thread ID in a futex with priority inheritance.
const TID_MASK: u32 = 0x3fff_ffff;
const FUTEX_WAITERS: u32 = 0x8000_0000;
const FUTEX_OWNER_DIED: u32 = 0x4000_0000;

impl Os {
    /// Sleeps while the word at `addr` is `expected`. `EAGAIN` when it is not, `ETIMEDOUT`, or `EINTR`.
    ///
    /// # Safety
    /// `addr` must be the address of an aligned word that stays mapped during the call.
    pub unsafe fn futex_wait(
        &self,
        addr: usize,
        expected: u32,
        deadline: Option<Instant>,
        bits: u32,
    ) -> Result<()> {
        if bits == 0 || !addr.is_multiple_of(4) {
            return Err(Errno::EINVAL);
        }
        let task = self.task();
        let (futexes, name) = self.futex_place(addr);
        let waiter = Arc::new(Waiter { task: task.clone(), word: AtomicUsize::new(name), bits });
        {
            let mut list = futexes.bucket(name).lock();
            // SAFETY: the caller promises it.
            if unsafe { word(addr) }.load(Ordering::SeqCst) != expected {
                return Err(Errno::EAGAIN);
            }
            list.push_back(waiter.clone());
        }
        let result = loop {
            if waiter.word.load(Ordering::Acquire) == 0 {
                return Ok(());
            }
            if task.clear_interrupt() {
                break Err(Errno::EINTR);
            }
            if deadline.is_some_and(|d| Instant::now() >= d) {
                break Err(Errno::ETIMEDOUT);
            }
            task.park(deadline);
        };
        // Leave the list. A requeue may move the waiter between the look at its address and the lock.
        loop {
            let at = waiter.word.load(Ordering::Acquire);
            if at == 0 {
                // Somebody woke it at the last moment. That wake-up must count.
                return Ok(());
            }
            let mut list = futexes.bucket(at).lock();
            if waiter.word.load(Ordering::Acquire) == at {
                list.retain(|w| !Arc::ptr_eq(w, &waiter));
                return result;
            }
        }
    }

    /// Wakes up to `count` threads that wait at `addr` with one of `bits`. Returns how many.
    pub fn futex_wake(&self, addr: usize, count: usize, bits: u32) -> Result<usize> {
        if bits == 0 || !addr.is_multiple_of(4) {
            return Err(Errno::EINVAL);
        }
        let mut woken: Vec<Arc<Waiter>> = vec![];
        {
            let (futexes, name) = self.futex_place(addr);
            let mut list = futexes.bucket(name).lock();
            if list.is_empty() {
                return Ok(0);
            }
            list.retain(|w| {
                let take =
                    woken.len() < count && w.bits & bits != 0 && w.word.load(Ordering::Relaxed) == name;
                if take {
                    w.word.store(0, Ordering::Release);
                    woken.push(w.clone());
                }
                !take
            });
        }
        for w in &woken {
            w.task.unpark();
        }
        Ok(woken.len())
    }

    /// Wakes up to `wake` threads and lets up to `move_count` others wait at `target` instead. With `expected`, only if the
    /// word still has that value. Returns the number of both.
    ///
    /// # Safety
    /// `addr` must be the address of an aligned word that stays mapped during the call.
    pub unsafe fn futex_requeue(
        &self,
        addr: usize,
        target: usize,
        wake: usize,
        move_count: usize,
        expected: Option<u32>,
    ) -> Result<usize> {
        if !addr.is_multiple_of(4) || !target.is_multiple_of(4) {
            return Err(Errno::EINVAL);
        }
        let ((futexes, from), (others, to)) = (self.futex_place(addr), self.futex_place(target));
        // Nobody can move to the waiters of another kind of memory. A thread that wakes too early looks at its word again.
        let (wake, move_count) = if std::ptr::eq(futexes, others) {
            (wake, move_count)
        } else {
            (wake.saturating_add(move_count), 0)
        };
        let (a, b) = (Futexes::index(from), Futexes::index(to));
        let mut first = futexes.buckets[a.min(b)].lock();
        let mut second = (a != b).then(|| futexes.buckets[a.max(b)].lock());
        // SAFETY: the caller promises it.
        if expected.is_some_and(|e| unsafe { word(addr) }.load(Ordering::SeqCst) != e) {
            return Err(Errno::EAGAIN);
        }
        let (mut woken, mut moved) = (vec![], vec![]);
        {
            let source = if a <= b { &mut *first } else { second.as_mut().map_or(&mut *first, |s| &mut **s) };
            source.retain(|w| {
                if w.word.load(Ordering::Relaxed) != from {
                    return true;
                }
                if woken.len() < wake {
                    w.word.store(0, Ordering::Release);
                    woken.push(w.clone());
                    return false;
                }
                if moved.len() < move_count {
                    w.word.store(to, Ordering::Release);
                    moved.push(w.clone());
                    return false;
                }
                true
            });
        }
        let count = woken.len() + moved.len();
        let destination =
            if b <= a { &mut *first } else { second.as_mut().map_or(&mut *first, |s| &mut **s) };
        destination.extend(moved);
        drop(second);
        drop(first);
        for w in &woken {
            w.task.unpark();
        }
        Ok(count)
    }

    /// `FUTEX_WAKE_OP`: changes the word at `second`, wakes `wake` threads at `addr`, and `wake_second` at `second` when the
    /// old value passes the test in `operation`.
    ///
    /// # Safety
    /// Both must be addresses of aligned words that stay mapped during the call.
    pub unsafe fn futex_wake_op(
        &self,
        addr: usize,
        second: usize,
        wake: usize,
        wake_second: usize,
        operation: u32,
    ) -> Result<usize> {
        if !second.is_multiple_of(4) {
            return Err(Errno::EINVAL);
        }
        let sign = |v: u32| ((v << 20) as i32 >> 20) as u32;
        let (op, test) = (operation >> 28 & 7, operation >> 24 & 15);
        let (mut arg, limit) = (sign(operation >> 12 & 0xfff), sign(operation & 0xfff));
        if operation >> 31 != 0 {
            arg = 1 << (arg & 31);
        }
        // SAFETY: the caller promises it.
        let w = unsafe { word(second) };
        let old = match op {
            0 => w.swap(arg, Ordering::SeqCst),
            1 => w.fetch_add(arg, Ordering::SeqCst),
            2 => w.fetch_or(arg, Ordering::SeqCst),
            3 => w.fetch_and(!arg, Ordering::SeqCst),
            4 => w.fetch_xor(arg, Ordering::SeqCst),
            _ => return Err(Errno::ENOSYS),
        };
        let (a, b) = (old as i32, limit as i32);
        let passes = match test {
            0 => a == b,
            1 => a != b,
            2 => a < b,
            3 => a <= b,
            4 => a > b,
            5 => a >= b,
            _ => return Err(Errno::ENOSYS),
        };
        let mut n = self.futex_wake(addr, wake, u32::MAX)?;
        if passes {
            n += self.futex_wake(second, wake_second, u32::MAX)?;
        }
        Ok(n)
    }

    /// `FUTEX_LOCK_PI`. Priorities of the host are not changed.
    ///
    /// # Safety
    /// `addr` must be the address of an aligned word that stays mapped during the call.
    pub unsafe fn futex_lock_pi(&self, addr: usize, deadline: Option<Instant>, try_only: bool) -> Result<()> {
        if !addr.is_multiple_of(4) {
            return Err(Errno::EINVAL);
        }
        let tid = self.gettid() as u32;
        // SAFETY: the caller promises it.
        let w = unsafe { word(addr) };
        loop {
            let old = w.load(Ordering::SeqCst);
            if old & TID_MASK == tid {
                return Err(Errno::EDEADLK);
            }
            if old & TID_MASK == 0 {
                let new = tid | old & (FUTEX_WAITERS | FUTEX_OWNER_DIED);
                if w.compare_exchange(old, new, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                    return Ok(());
                }
                continue;
            }
            if try_only {
                return Err(Errno::EAGAIN);
            }
            let marked = old | FUTEX_WAITERS;
            if old != marked && w.compare_exchange(old, marked, Ordering::SeqCst, Ordering::SeqCst).is_err() {
                continue;
            }
            // SAFETY: as above.
            match unsafe { self.futex_wait(addr, marked, deadline, u32::MAX) } {
                Ok(()) | Err(Errno::EAGAIN) => {}
                Err(e) => return Err(e),
            }
        }
    }

    /// `FUTEX_UNLOCK_PI`.
    ///
    /// # Safety
    /// `addr` must be the address of an aligned word that stays mapped during the call.
    pub unsafe fn futex_unlock_pi(&self, addr: usize) -> Result<()> {
        if !addr.is_multiple_of(4) {
            return Err(Errno::EINVAL);
        }
        // SAFETY: the caller promises it.
        let w = unsafe { word(addr) };
        if w.load(Ordering::SeqCst) & TID_MASK != self.gettid() as u32 {
            return Err(Errno::EPERM);
        }
        // Whoever wakes marks the word again if others still wait.
        w.store(0, Ordering::SeqCst);
        self.futex_wake(addr, usize::MAX, u32::MAX)?;
        Ok(())
    }
}
