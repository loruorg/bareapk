//! Work for the time when nothing happens: caches that go, pictures that are packed.
//!
//! One thread does all of it. It sleeps without a time limit while nobody has announced work, so a quiet process has no
//! wake-ups.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::thread::Thread;
use std::time::{Duration, Instant};

/// Free pages of the allocator go back to the system after this many milliseconds. In a browser none do.
#[cfg(not(target_os = "wasi"))]
const PAGES: u64 = 100;
/// The time for that, or 0.
static TRIM_AT: AtomicU64 = AtomicU64::new(0);
static THREAD: OnceLock<Thread> = OnceLock::new();
static WAITING: Mutex<Vec<Weak<Inner>>> = Mutex::new(Vec::new());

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

/// Milliseconds since the first call, plus one.
fn now() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

const STACK: usize = 512 << 10;

/// Starts the thread if there is none.
pub(crate) fn start() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if !STARTED.swap(true, SeqCst) && crate::spawn("rest", STACK, run).is_err() {
        // The next use tries it again. Until then things stay in memory, which is only a loss of space.
        STARTED.store(false, SeqCst);
    }
}

fn wake() {
    if let Some(thread) = THREAD.get() {
        thread.unpark();
    }
}

/// Lets the thread give free pages back. The allocator calls this with a lock, so nothing here allocates.
#[cfg(not(target_os = "wasi"))]
pub(crate) fn trim_soon() {
    if TRIM_AT.load(SeqCst) == 0 && THREAD.get().is_some() {
        TRIM_AT.store(now() + PAGES, SeqCst);
        wake();
    }
}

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
        self.announce();
    }

    /// Asks for the work after this time, but does not put it off when somebody has asked before. For small uses that never
    /// end.
    pub fn used_a_little(&self, delay: Duration) {
        if !self.0.waits.load(SeqCst) {
            let more = delay.saturating_sub(self.0.delay).as_millis() as u64;
            self.0.used.store(now() + more, SeqCst);
            self.announce();
        }
    }

    /// Lets the time start again, if somebody has asked for the work.
    pub fn put_off(&self) {
        if self.0.waits.load(SeqCst) {
            self.0.used.store(now(), SeqCst);
        }
    }

    fn announce(&self) {
        if !self.0.waits.swap(true, SeqCst) {
            WAITING.lock().unwrap_or_else(PoisonError::into_inner).push(Arc::downgrade(&self.0));
            start();
            wake();
        }
    }
}

fn run() {
    // Nobody else sets it, because there is one thread.
    let _ = THREAD.set(std::thread::current());
    loop {
        let (time, mut due, mut next) = (now(), Vec::new(), None::<u64>);
        WAITING.lock().unwrap_or_else(PoisonError::into_inner).retain(|weak| {
            let Some(inner) = weak.upgrade() else { return false };
            let end = inner.used.load(SeqCst) + inner.delay.as_millis() as u64;
            if end <= time {
                due.push(inner);
                return false;
            }
            next = Some(next.map_or(end, |n| n.min(end)));
            true
        });
        let mut trim = !due.is_empty();
        for inner in due {
            // A use from now on needs another rest, also when the work is still running.
            inner.waits.store(false, SeqCst);
            (inner.work)();
        }
        match TRIM_AT.load(SeqCst) {
            0 => {}
            at if at <= time => trim = true,
            at => next = Some(next.map_or(at, |n| n.min(at))),
        }
        if trim {
            // Pages that become free from now on ask again.
            TRIM_AT.store(0, SeqCst);
            crate::trim();
            continue;
        }
        match next {
            Some(end) => std::thread::park_timeout(Duration::from_millis(end - time)),
            None => std::thread::park(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    #[test]
    fn small_uses_do_not_put_it_off() {
        let runs = Arc::new(AtomicUsize::new(0));
        let seen = runs.clone();
        let rest = Rest::after(Duration::from_millis(50), move || _ = seen.fetch_add(1, SeqCst));
        let start = Instant::now();
        rest.used_a_little(Duration::from_millis(80));
        std::thread::sleep(Duration::from_millis(65));
        assert!(runs.load(SeqCst) == 0 || start.elapsed() > Duration::from_millis(80), "it came too early");
        while runs.load(SeqCst) < 3 {
            assert!(start.elapsed() < Duration::from_secs(20), "{} runs", runs.load(SeqCst));
            rest.used_a_little(Duration::from_millis(80));
            std::thread::sleep(Duration::from_millis(1));
        }
    }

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
        rest.used();
        until("it runs after the last use", || runs.load(SeqCst) > before);
        std::thread::sleep(DELAY * 3);
        assert_eq!(runs.load(SeqCst), before + 1, "once, and not again");
        let start = Instant::now();
        rest.used();
        until("it runs after another use", || runs.load(SeqCst) > before + 1);
        assert!(start.elapsed() >= DELAY - Duration::from_millis(2), "it came too early");
        drop(rest);
        until("the work ends with the last clone", || Arc::strong_count(&runs) == 1);
        assert_eq!(runs.load(SeqCst), before + 2);
    }

    /// The thread does other work too, and a busy computer lets it wait for long.
    fn until(what: &str, is_true: impl Fn() -> bool) {
        let start = Instant::now();
        while !is_true() {
            assert!(start.elapsed() < Duration::from_secs(20), "{what}: not after 20 seconds");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
