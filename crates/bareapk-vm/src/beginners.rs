//! Threads that an app has only just started.
//!
//! On a phone the main thread waits again and again for other processes, and a thread that it has started runs meanwhile. Here
//! those answers come at once. Some libraries start a thread and send it messages soon after, and throw them away when it has not
//! come to its loop. So where a phone waits for long, the new threads get a moment too.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use bareapk_mem::Worked;

use crate::thread::{Shared, Threads};
use crate::{Env, Vm};

/// So much work of a processor each of them gets. One that waits for something before has come as far as it wanted.
const MOMENT: Duration = Duration::from_millis(5);
/// Time between two looks at them.
const STEP: Duration = Duration::from_micros(500);
/// One that is outside of managed code for so many looks waits for a file, the network or a lock.
const LOOKS: u32 = 4;
/// A computer with much other work can leave a new thread alone for some time. Nobody waits for longer than this.
const LIMIT: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(crate) struct Beginners {
    all: Mutex<Vec<Beginner>>,
    changed: Condvar,
}

struct Beginner {
    thread: Arc<Shared>,
    /// Its work and the time of its begin, once it runs.
    runs: Option<(Worked, Instant)>,
    /// For how many looks in a row it was outside of managed code.
    outside: u32,
}

impl Beginner {
    fn has_had_its_moment(&mut self, is_outside: bool) -> bool {
        let Some((worked, since)) = &self.runs else { return false };
        self.outside = if is_outside { self.outside + 1 } else { 0 };
        self.outside >= LOOKS || worked.time().unwrap_or_else(|| since.elapsed()) >= MOMENT
    }
}

impl Beginners {
    fn lock(&self) -> MutexGuard<'_, Vec<Beginner>> {
        self.all.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A thread is made.
    pub fn add(&self, thread: &Arc<Shared>) {
        thread.is_new.store(true, Relaxed);
        self.lock().push(Beginner { thread: thread.clone(), runs: None, outside: 0 });
    }

    /// The thread that calls this is one of them, and it runs now.
    pub fn begin(&self, id: u32) {
        let runs = (Worked::of_this_thread(), Instant::now());
        if let Some(own) = self.lock().iter_mut().find(|b| b.thread.id == id) {
            own.runs = Some(runs);
        }
    }

    /// It waits for the first time, or it is over.
    pub fn rest(&self, id: u32) {
        self.lock().retain(|b| b.thread.id != id);
        self.changed.notify_all();
    }
}

impl Threads {
    /// Returns when each new thread has had its moment.
    fn wait_for_beginners(&self) {
        let begin = Instant::now();
        loop {
            let new: Vec<_> = self.beginners.lock().iter().map(|b| b.thread.clone()).collect();
            if new.is_empty() || begin.elapsed() >= LIMIT {
                return;
            }
            // Without the lock of the list: a thread in managed code can wait for it, and a collection for that thread.
            let outside = self.outside(&new);
            let mut all = self.beginners.lock();
            all.retain_mut(|b| !b.has_had_its_moment(outside.contains(&b.thread.id)));
            if !all.is_empty() {
                drop(self.beginners.changed.wait_timeout(all, STEP));
            }
        }
    }
}

impl Vm {
    /// Gives a moment to the threads that are new. Call it outside of managed code, where a phone asks another process for
    /// something that takes long.
    pub fn let_new_threads_run(&self) {
        self.threads.wait_for_beginners();
    }
}

impl Env {
    /// This thread has nothing to do until somebody calls it.
    pub fn now_idle(&self) {
        if self.shared.is_new.load(Relaxed) && self.shared.is_new.swap(false, Relaxed) {
            self.vm().threads.beginners.rest(self.shared.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thread::Threads;

    #[test]
    fn nobody_waits_without_new_threads() {
        let (threads, begin) = (Threads::default(), Instant::now());
        threads.wait_for_beginners();
        let thread = threads.add("one", false, true).unwrap();
        threads.beginners.add(&thread);
        threads.beginners.rest(thread.id);
        threads.wait_for_beginners();
        assert!(begin.elapsed() < LIMIT / 2);
    }

    #[test]
    fn a_new_thread_gets_to_its_first_wait() {
        let threads = Arc::new(Threads::default());
        let shared = threads.add("one", false, true).unwrap();
        threads.beginners.add(&shared);
        let (own, begin) = (threads.clone(), Instant::now());
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            own.beginners.begin(shared.id);
            own.beginners.rest(shared.id);
        });
        threads.wait_for_beginners();
        assert!(begin.elapsed() >= Duration::from_millis(40));
        thread.join().unwrap();
    }

    #[test]
    fn one_that_works_or_never_runs_holds_nobody_for_ever() {
        let threads = Arc::new(Threads::default());
        let shared = threads.add("one", false, true).unwrap();
        threads.beginners.add(&shared);
        let own = threads.clone();
        let (go, end) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            own.beginners.begin(shared.id);
            while end.try_recv() == Err(std::sync::mpsc::TryRecvError::Empty) {
                std::hint::spin_loop();
            }
        });
        let begin = Instant::now();
        threads.wait_for_beginners();
        assert!(begin.elapsed() < LIMIT);
        drop(go);
        thread.join().unwrap();
        threads.beginners.add(&threads.add("two", false, true).unwrap());
        let begin = Instant::now();
        threads.wait_for_beginners();
        assert!(begin.elapsed() >= LIMIT);
    }
}
