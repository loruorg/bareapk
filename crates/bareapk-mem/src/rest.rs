//! Work for the time when nothing happens: caches that go, pictures that are packed.
//!
//! One thread does all of it. It sleeps without a time limit while nobody has announced work, so a quiet process has no
//! wake-ups.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

/// Free pages of the allocator stay this long.
pub(crate) const PAGES: Duration = Duration::from_millis(100);

type Work = Box<dyn Fn() + Send + Sync>;

struct Inner {
    delay: Duration,
    /// Milliseconds from the start of the process to the last use.
    used: AtomicU64,
    /// The thread knows that the work has to be done after a time without use.
    waits: AtomicBool,
    work: Work,
}

/// Work that is done each time when something was not used for a while. It ends with the last clone.
#[derive(Clone)]
pub struct Rest(Arc<Inner>);

#[derive(Default)]
struct Keeper {
    waiting: Mutex<Vec<Weak<Inner>>>,
    changed: Condvar,
}

fn now() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn keeper() -> &'static Keeper {
    static KEEPER: OnceLock<Keeper> = OnceLock::new();
    static STARTED: AtomicBool = AtomicBool::new(false);
    let keeper = KEEPER.get_or_init(Keeper::default);
    if !STARTED.swap(true, SeqCst) && crate::spawn("rest", STACK, || keeper.run()).is_err() {
        // The next use tries it again. Until then things stay in memory, which is only a loss of space.
        STARTED.store(false, SeqCst);
    }
    keeper
}

/// Packing works on the stack of the caller with small buffers.
const STACK: usize = 512 << 10;

impl Rest {
    /// `work` runs on a thread of its own when [`used`](Self::used) was not called for `delay`.
    pub fn after(delay: Duration, work: impl Fn() + Send + Sync + 'static) -> Rest {
        Rest(Arc::new(Inner {
            delay,
            used: AtomicU64::new(0),
            waits: AtomicBool::new(false),
            work: Box::new(work),
        }))
    }

    /// Notes a use. It is cheap enough for each frame.
    pub fn used(&self) {
        self.0.used.store(now(), SeqCst);
        if !self.0.waits.swap(true, SeqCst) {
            let keeper = keeper();
            keeper.waiting.lock().unwrap_or_else(PoisonError::into_inner).push(Arc::downgrade(&self.0));
            keeper.changed.notify_one();
        }
    }
}

impl Keeper {
    fn run(&self) {
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            let (time, mut due, mut next) = (now(), Vec::new(), None::<u64>);
            waiting.retain(|weak| {
                let Some(inner) = weak.upgrade() else { return false };
                let end = inner.used.load(SeqCst) + inner.delay.as_millis() as u64;
                if end <= time {
                    due.push(inner);
                    return false;
                }
                next = Some(next.map_or(end, |n| n.min(end)));
                true
            });
            if !due.is_empty() {
                drop(waiting);
                for inner in due {
                    // A use from now on needs another rest, also when the work is still running.
                    inner.waits.store(false, SeqCst);
                    (inner.work)();
                }
                // What the work has freed goes back at once, because nothing may follow for a long time.
                crate::trim();
                waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
                continue;
            }
            waiting = match next {
                Some(end) => {
                    let time = Duration::from_millis(end - time);
                    self.changed.wait_timeout(waiting, time).unwrap_or_else(PoisonError::into_inner).0
                }
                None => self.changed.wait(waiting).unwrap_or_else(PoisonError::into_inner),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    #[test]
    fn work_waits_for_the_last_use() {
        const DELAY: Duration = Duration::from_millis(120);
        let runs = Arc::new(AtomicUsize::new(0));
        let seen = runs.clone();
        let rest = Rest::after(DELAY, move || _ = seen.fetch_add(1, SeqCst));
        let start = Instant::now();
        while start.elapsed() < DELAY * 3 {
            let before = Instant::now();
            rest.used();
            std::thread::sleep(Duration::from_millis(5));
            // On a busy computer this thread can sleep for longer than the delay, and then the work is right to run.
            if before.elapsed() < DELAY / 2 && runs.load(SeqCst) > 0 {
                assert!(start.elapsed() > DELAY, "the work ran while the thing was in use");
            }
        }
        let before = runs.load(SeqCst);
        std::thread::sleep(DELAY * 4);
        assert_eq!(runs.load(SeqCst), before + 1, "once after the last use");
        std::thread::sleep(DELAY * 3);
        assert_eq!(runs.load(SeqCst), before + 1, "and not again");
        rest.used();
        std::thread::sleep(DELAY * 4);
        assert_eq!(runs.load(SeqCst), before + 2);
        drop(rest);
        assert_eq!(Arc::strong_count(&runs), 1, "the work ends with the last clone");
    }
}
