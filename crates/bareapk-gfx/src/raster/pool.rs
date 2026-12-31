//! Threads that draw together.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

/// A job that is running: a function that takes the number of a part.
struct Job {
    /// Really has the lifetime of the call to [`Pool::run`], which waits until no thread uses it.
    work: *const (dyn Fn(usize) + Sync),
    next: AtomicUsize,
    count: usize,
    /// Parts that are done.
    done: AtomicUsize,
    failed: AtomicUsize,
}

// SAFETY: `work` points to a `Sync` function, and `run` keeps it alive while threads can call it.
unsafe impl Send for Job {}
// SAFETY: as above, the other fields are atomic.
unsafe impl Sync for Job {}

impl Job {
    /// Does parts until none is left.
    fn help(&self) {
        loop {
            let i = self.next.fetch_add(1, Ordering::Relaxed);
            if i >= self.count {
                return;
            }
            // SAFETY: part `i` is not done, so `run` still waits and the function is alive.
            let work = unsafe { &*self.work };
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(i))).is_err() {
                self.failed.fetch_add(1, Ordering::Relaxed);
            }
            self.done.fetch_add(1, Ordering::Release);
        }
    }

    fn has_parts(&self) -> bool {
        self.next.load(Ordering::Relaxed) < self.count
    }
}

#[derive(Default)]
struct State {
    jobs: Vec<Arc<Job>>,
    /// Threads that exist, and those of them that wait for a job.
    alive: usize,
    waiting: usize,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

/// A thread without work ends after this time. To start one again takes less than a tenth of a millisecond.
const PATIENCE: Duration = Duration::from_secs(1);

/// A group of threads for drawing. The thread that asks for work helps, so a pool without threads also works. Threads start
/// with the first work, and end when there is none for some time.
pub struct Pool {
    shared: Arc<Shared>,
    threads: usize,
}

impl Pool {
    /// A pool with at most this many threads in addition to the caller.
    pub fn new(threads: usize) -> Pool {
        Pool { shared: Arc::default(), threads }
    }

    /// The pool of this process, with a thread for each fast core up to eight.
    pub fn global() -> &'static Pool {
        static POOL: OnceLock<Pool> = OnceLock::new();
        POOL.get_or_init(|| {
            let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
            Pool::new(cores.clamp(1, 8) - 1)
        })
    }

    /// Threads that work at the same time, with the caller.
    pub fn width(&self) -> usize {
        self.threads + 1
    }

    /// Calls `work` once for each number below `count`, on several threads, and waits for all.
    pub fn run(&self, count: usize, work: &(dyn Fn(usize) + Sync)) {
        self.run_with(self.threads, count, work);
    }

    /// The same with at most this many threads beside the caller. To wake a thread for little work costs more than it saves.
    pub fn run_with(&self, helpers: usize, count: usize, work: &(dyn Fn(usize) + Sync)) {
        if self.threads == 0 || helpers == 0 || count <= 1 {
            (0..count).for_each(work);
            return;
        }
        let work: *const (dyn Fn(usize) + Sync + '_) = work;
        // SAFETY: only the lifetime changes. This function returns after the last call of `work`.
        let work: *const (dyn Fn(usize) + Sync + 'static) = unsafe { std::mem::transmute(work) };
        let job = Arc::new(Job {
            work,
            next: AtomicUsize::new(0),
            count,
            done: AtomicUsize::new(0),
            failed: AtomicUsize::new(0),
        });
        let wanted = (count - 1).min(self.threads).min(helpers);
        let new = {
            let mut state = self.shared.lock();
            state.jobs.push(job.clone());
            let new = wanted.saturating_sub(state.waiting).min(self.threads - state.alive);
            state.alive += new;
            new
        };
        if wanted == self.threads {
            self.shared.wake.notify_all();
        } else {
            (0..wanted).for_each(|_| self.shared.wake.notify_one());
        }
        for _ in 0..new {
            let shared = self.shared.clone();
            // Without threads (WebAssembly without a system) or when the system refuses one, the caller does the work.
            if start(move || worker(&shared)).is_err() {
                self.shared.lock().alive -= 1;
            }
        }
        job.help();
        // The last parts take microseconds, so waiting for them is cheaper than sleeping.
        let mut spins = 0u32;
        while job.done.load(Ordering::Acquire) < count {
            spins += 1;
            if spins < 2000 {
                std::hint::spin_loop();
            } else {
                std::thread::yield_now();
            }
        }
        self.shared.lock().jobs.retain(|j| !Arc::ptr_eq(j, &job));
        assert!(job.failed.load(Ordering::Relaxed) == 0, "a drawing thread panicked");
    }
}

fn start(work: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    #[cfg(not(target_os = "unknown"))]
    let started = bareapk_mem::spawn("raster", bareapk_mem::STACK, work);
    #[cfg(target_os = "unknown")]
    let started = std::thread::Builder::new().spawn(work);
    started.map(drop)
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn worker(shared: &Shared) {
    let mut state = shared.lock();
    loop {
        if let Some(job) = state.jobs.iter().find(|j| j.has_parts()).cloned() {
            drop(state);
            job.help();
            state = shared.lock();
            continue;
        }
        state.waiting += 1;
        let idle = |s: &mut State| !s.jobs.iter().any(|j| j.has_parts());
        let waited = shared.wake.wait_timeout_while(state, PATIENCE, idle);
        let (guard, result) = waited.unwrap_or_else(PoisonError::into_inner);
        state = guard;
        state.waiting -= 1;
        if result.timed_out() {
            state.alive -= 1;
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_part_runs_once() {
        for threads in [0, 1, 5] {
            let pool = Pool::new(threads);
            for count in [0, 1, 2, 7, 300] {
                let hits: Vec<AtomicUsize> = (0..count).map(|_| AtomicUsize::new(0)).collect();
                pool.run(count, &|i| {
                    hits[i].fetch_add(1, Ordering::Relaxed);
                });
                assert!(hits.iter().all(|h| h.load(Ordering::Relaxed) == 1));
            }
        }
    }

    #[test]
    fn threads_end_and_come_back() {
        let pool = Pool::new(3);
        assert_eq!(pool.shared.lock().alive, 0, "no thread before the first work");
        for _ in 0..2 {
            let hits = AtomicUsize::new(0);
            pool.run(64, &|_| {
                hits.fetch_add(1, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(1));
            });
            assert_eq!(hits.load(Ordering::Relaxed), 64);
            assert_eq!(pool.shared.lock().alive, 3);
            let start = std::time::Instant::now();
            while pool.shared.lock().alive > 0 {
                assert!(start.elapsed() < PATIENCE * 20, "threads without work stay");
                std::thread::sleep(PATIENCE / 10);
            }
        }
    }

    #[test]
    fn work_can_start_work() {
        let pool = Pool::new(3);
        let sum = AtomicUsize::new(0);
        pool.run(8, &|_| {
            pool.run(8, &|i| {
                sum.fetch_add(i, Ordering::Relaxed);
            });
        });
        assert_eq!(sum.load(Ordering::Relaxed), 8 * 28);
    }
}
