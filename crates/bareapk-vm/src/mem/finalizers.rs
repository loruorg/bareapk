//! Threads that make objects with finalizers must not get far ahead of the one thread that runs those. The dead objects live on
//! until then, so a fast loop would fill the heap with them.

use std::sync::atomic::{AtomicU64, Ordering::*};
use std::time::{Duration, Instant};

use crate::Env;

/// The thread for finalizers is done with so many in a few hundredths of a second. An app that makes fewer never waits.
const MANY: u64 = 20_000;
/// The longest wait after a collection. A finalizer that never returns must not stop the app.
const SHORT: Duration = Duration::from_millis(100);
/// The same for a thread that gets no memory otherwise.
const LONG: Duration = Duration::from_millis(500);

/// Counts since the start of the runtime.
#[derive(Default)]
pub(crate) struct Finalizers {
    /// Objects that wait or have waited.
    dead: AtomicU64,
    done: AtomicU64,
    /// What `done` was when somebody waited in vain.
    stuck: AtomicU64,
    /// The thread that runs them, by its number.
    thread: AtomicU64,
}

impl Finalizers {
    /// An object goes on the way to the thread.
    pub fn note_dead(&self) {
        self.dead.fetch_add(1, Relaxed);
    }

    /// The thread takes an object and calls its finalizer.
    pub fn note_done(&self, env: &Env) {
        self.thread.store(env.tid().into(), Relaxed);
        self.done.fetch_add(1, Release);
    }

    fn waiting(&self) -> u64 {
        self.dead.load(Relaxed).saturating_sub(self.done.load(Acquire))
    }

    /// Lets the thread catch up when it is far behind. For a thread that needs new memory often.
    pub fn catch_up(&self, env: &Env) {
        if self.waiting() > MANY {
            self.wait(env, MANY / 2, SHORT);
        }
    }

    /// Waits until all have run. False if none did, so a collection finds nothing more.
    pub fn finish(&self, env: &Env) -> bool {
        self.waiting() > 0 && self.wait(env, 0, LONG)
    }

    /// True if there was some progress.
    fn wait(&self, env: &Env, rest: u64, limit: Duration) -> bool {
        let before = self.done.load(Acquire);
        // Nobody waits for himself, or again for one that does not move.
        if self.thread.load(Relaxed) == u64::from(env.tid()) || self.stuck.load(Relaxed) == before + 1 {
            return false;
        }
        env.blocking(|| {
            let start = Instant::now();
            while self.waiting() > rest && start.elapsed() < limit {
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        let moved = self.done.load(Acquire) != before;
        // Zero says that nobody is stuck.
        self.stuck.store(if moved { 0 } else { before + 1 }, Relaxed);
        moved
    }
}
