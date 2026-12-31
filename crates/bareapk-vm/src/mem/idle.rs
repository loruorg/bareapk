//! Gives memory of the Java heap back after the app has stopped working.
//!
//! One thread does it. It sleeps without a time limit as long as nobody takes new parts of the heap, so an app that stands
//! still is never woken by it.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::Duration;

use crate::Vm;

/// The app has stopped working when it took no new part of the heap for this long.
const QUIET: Duration = Duration::from_millis(500);
/// A collection is not worth its time for less garbage than this can be.
const LITTLE: usize = 512 << 10;

/// How the heap tells the thread that somebody uses it.
#[derive(Default)]
pub(crate) struct Activity {
    /// Changes with each part that is handed out.
    count: AtomicU32,
    awake: AtomicBool,
    /// Old objects have grown so much that somebody should look at all of them.
    wants_full: AtomicBool,
    stopped: Mutex<bool>,
    changed: Condvar,
}

enum Reason {
    Rest,
    Growth,
}

impl Activity {
    #[inline]
    pub fn note(&self) {
        self.count.fetch_add(1, Relaxed);
        if !self.awake.load(Relaxed) && !self.awake.swap(true, AcqRel) {
            // The lock makes sure that the thread is either before its test or already asleep.
            drop(self.stopped.lock().unwrap_or_else(|e| e.into_inner()));
            self.changed.notify_one();
        }
    }

    /// Asks the thread for a collection that looks at all objects.
    pub fn ask_for_full(&self) {
        self.wants_full.store(true, Release);
        drop(self.stopped.lock().unwrap_or_else(|e| e.into_inner()));
        self.changed.notify_one();
    }

    pub fn stop(&self) {
        *self.stopped.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.changed.notify_one();
    }

    /// Returns after the heap was used and then was quiet, or when somebody has asked for a collection. None if the runtime
    /// ends.
    fn wait(&self) -> Option<Reason> {
        let stopped = self.stopped.lock().unwrap_or_else(|e| e.into_inner());
        let sleeps =
            |stopped: &mut bool| !*stopped && !self.awake.load(Acquire) && !self.wants_full.load(Acquire);
        let mut stopped = self.changed.wait_while(stopped, sleeps).unwrap_or_else(|e| e.into_inner());
        loop {
            if *stopped {
                return None;
            }
            if self.wants_full.swap(false, AcqRel) {
                return Some(Reason::Growth);
            }
            let before = self.count.load(Relaxed);
            let (guard, limit) = self.changed.wait_timeout(stopped, QUIET).unwrap_or_else(|e| e.into_inner());
            stopped = guard;
            if limit.timed_out() && !*stopped && self.count.load(Relaxed) == before {
                self.awake.store(false, Release);
                return Some(Reason::Rest);
            }
        }
    }
}

impl Vm {
    /// Starts the thread. Without it, free pages stay with the process until a collection.
    pub(crate) fn watch_heap(self: &Arc<Self>) {
        let (activity, vm) = (self.heap().activity.clone(), Arc::downgrade(self));
        let work = move || {
            while let Some(reason) = activity.wait() {
                let Some(vm) = Weak::upgrade(&vm) else { return };
                match reason {
                    Reason::Rest => vm.tidy_heap(),
                    Reason::Growth => vm.collect_all(),
                }
            }
        };
        let thread = std::thread::Builder::new().name("heap".into()).stack_size(256 << 10);
        if let Err(e) = thread.spawn(work) {
            eprintln!("free memory stays with the program: {e}");
        }
    }

    /// Says when garbage has to wait: no collection starts at rest while `f` is true. Only the first one counts.
    pub fn keep_garbage_while(&self, f: impl Fn() -> bool + Send + Sync + 'static) {
        let _ = self.wait_with_garbage.set(Box::new(f));
    }

    /// Collects garbage if there can be much of it, and gives free pages back to the system. For a moment in which the app
    /// has nothing to do.
    pub fn tidy_heap(self: &Arc<Self>) {
        if self.sleep.is_asleep() {
            return;
        }
        if self.wait_with_garbage.get().is_some_and(|f| f()) {
            // The next look comes after the same time.
            self.heap().activity.note();
            return;
        }
        if self.heap().since() >= LITTLE {
            self.collect_all();
        }
        self.heap().settle();
        self.trim_heap();
    }

    /// Gives pages back to the system that no object uses. The calling thread is outside of managed code.
    pub fn trim_heap(&self) {
        // A collection forgets which lines are free and finds it out again, so none runs meanwhile.
        let _turn = self.gc_turn.lock().unwrap_or_else(|e| e.into_inner());
        // Pages that are packed come back as they were. Nobody packs them while this thread has the turn.
        if !self.is_packed() {
            self.heap().trim(|start, len| self.bring_back(start, len));
        }
    }

    fn collect_all(self: &Arc<Self>) {
        match self.attach("heap", true) {
            Ok(env) => self.collect_beside(&env, None),
            Err(e) => eprintln!("no memory for a collection: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wakes_once_for_a_busy_time() {
        let activity = Arc::new(Activity::default());
        let rounds = Arc::new(AtomicU32::new(0));
        let thread = {
            let (activity, rounds) = (activity.clone(), rounds.clone());
            std::thread::spawn(move || {
                while activity.wait().is_some() {
                    rounds.fetch_add(1, Relaxed);
                }
            })
        };
        for round in 1..=2 {
            let mut longest = Duration::ZERO;
            for _ in 0..10 {
                activity.note();
                let start = std::time::Instant::now();
                std::thread::sleep(QUIET / 20);
                longest = longest.max(start.elapsed());
            }
            // A busy machine can let this thread sleep for so long that the time was quiet.
            if longest < QUIET / 2 {
                assert_eq!(rounds.load(Relaxed), round - 1, "not while somebody works");
            }
            let end = std::time::Instant::now() + QUIET * 20;
            while rounds.load(Relaxed) < round && std::time::Instant::now() < end {
                std::thread::sleep(QUIET / 10);
            }
            assert_eq!(rounds.load(Relaxed), round);
        }
        activity.stop();
        thread.join().unwrap();
    }
}
