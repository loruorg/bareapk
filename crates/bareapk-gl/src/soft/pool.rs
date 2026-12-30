//! Threads that share the work of a draw. They exist from the first large draw on, and sleep while there is none.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

/// The work of one call: a function for the number of each part.
#[derive(Clone, Copy)]
struct Work {
    /// The function lives until all parts are done, because `run` waits for them.
    part: *const (dyn Fn(usize) + Sync),
    count: usize,
    /// Changes with each call.
    number: u64,
}

// SAFETY: the function can be called from any thread, and `run` keeps it alive.
unsafe impl Send for Work {}

#[derive(Default)]
struct State {
    work: Option<Work>,
    /// Threads that run parts of the work.
    busy: usize,
    number: u64,
    ended: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    start: Condvar,
    done: Condvar,
    /// The next part that nobody has.
    next: AtomicUsize,
    /// Nanoseconds that the threads have worked.
    spent: AtomicU64,
}

pub struct Pool {
    shared: Arc<Shared>,
    /// Threads beside the one that draws.
    wanted: usize,
    started: Mutex<bool>,
}

impl Pool {
    /// `threads` counts all that work, with the one that asks.
    pub fn new(threads: usize) -> Self {
        Self { shared: Arc::default(), wanted: threads.saturating_sub(1), started: Mutex::new(false) }
    }

    pub fn threads(&self) -> usize {
        self.wanted + 1
    }

    /// How long the threads beside the one that draws have worked.
    pub fn spent(&self) -> Duration {
        Duration::from_nanos(self.shared.spent.load(Ordering::Relaxed))
    }

    fn start(&self) {
        let mut started = self.started.lock();
        if std::mem::replace(&mut *started, true) {
            return;
        }
        for _ in 0..self.wanted {
            let shared = self.shared.clone();
            // With fewer threads the others do more.
            let _ = std::thread::Builder::new().name("soft gl".into()).spawn(move || shared.work());
        }
    }

    /// Calls the function once for each number below `count`, on several threads, and returns when all calls are done. One
    /// call of this happens at a time.
    pub fn run(&self, count: usize, part: &(dyn Fn(usize) + Sync)) {
        if count < 2 || self.wanted == 0 {
            return (0..count).for_each(part);
        }
        self.start();
        let shared = &*self.shared;
        // SAFETY: only the lifetime changes. This function returns after the last call of the function.
        let part: *const (dyn Fn(usize) + Sync) =
            unsafe { std::mem::transmute::<&(dyn Fn(usize) + Sync), &'static (dyn Fn(usize) + Sync)>(part) };
        {
            let mut state = shared.state.lock();
            shared.next.store(0, Ordering::Relaxed);
            state.number += 1;
            state.work = Some(Work { part, count, number: state.number });
        }
        shared.start.notify_all();
        shared.parts(&Work { part, count, number: 0 });
        let mut state = shared.state.lock();
        // Nobody starts with this work any more, and those who did finish it.
        state.work = None;
        while state.busy > 0 {
            shared.done.wait(&mut state);
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.shared.state.lock().ended = true;
        self.shared.start.notify_all();
    }
}

impl Shared {
    fn parts(&self, work: &Work) {
        loop {
            let i = self.next.fetch_add(1, Ordering::Relaxed);
            if i >= work.count {
                return;
            }
            // SAFETY: `run` waits for this call, so the function is alive.
            unsafe { (*work.part)(i) };
        }
    }

    fn work(&self) {
        let mut seen = 0;
        loop {
            let work = {
                let mut state = self.state.lock();
                loop {
                    if state.ended {
                        return;
                    }
                    if let Some(work) = state.work.filter(|w| w.number != seen) {
                        state.busy += 1;
                        break work;
                    }
                    self.start.wait(&mut state);
                }
            };
            seen = work.number;
            let start = Instant::now();
            self.parts(&work);
            self.spent.fetch_add(start.elapsed().as_nanos() as u64, Ordering::Relaxed);
            let mut state = self.state.lock();
            state.busy -= 1;
            if state.busy == 0 {
                self.done.notify_all();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_part_runs_once() {
        let pool = Pool::new(4);
        for round in 0..200 {
            let seen: Vec<AtomicUsize> = (0..round).map(|_| AtomicUsize::new(0)).collect();
            pool.run(round, &|i| _ = seen[i].fetch_add(1, Ordering::Relaxed));
            assert!(seen.iter().all(|s| s.load(Ordering::Relaxed) == 1), "round {round}");
        }
    }
}
