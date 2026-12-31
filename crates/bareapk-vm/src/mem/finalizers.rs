//! Threads that make objects with finalizers or native memory must not get far ahead of those that free them. The dead objects
//! live on until then, so a fast loop would fill the heap, or the memory outside of it.

use std::sync::atomic::{AtomicU64, Ordering::*};
use std::time::{Duration, Instant};

use super::collect::NATIVE_ROOM;
use crate::{Env, Vm};

/// The thread for finalizers is done with so many in a few hundredths of a second. An app that makes fewer never waits.
const MANY: u64 = 20_000;
/// The longest wait after a collection. Without a wait to the end, a loop would get further ahead with each collection.
const LONGEST: Duration = Duration::from_secs(2);
/// A finalizer that takes longer than this can be stuck, and must not stop the app.
const STUCK: Duration = Duration::from_millis(100);

impl Vm {
    /// Lets the threads that free things catch up when they are far behind. For a thread that needs new memory often.
    pub(crate) fn catch_up(&self, env: &Env) {
        let (all, heap) = (&self.finalizers, self.heap());
        // With much free memory they can go on beside the app.
        if all.waiting() > MANY && heap.used() > heap.max() / 4 {
            all.wait(env, MANY / 2);
        }
        // Another thread has been asked for a complete collection long before this.
        let limit = self.native_limit();
        if self.native_bytes() > limit + NATIVE_ROOM {
            self.collect_beside(env, Some(self.gc_count()));
            let start = Instant::now();
            env.blocking(|| {
                while self.native_bytes() > limit && start.elapsed() < STUCK {
                    std::thread::sleep(Duration::from_millis(1));
                }
            });
        }
    }
}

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

    /// Waits until all have run. False if none did, so a collection finds nothing more.
    pub fn finish(&self, env: &Env) -> bool {
        self.waiting() > 0 && self.wait(env, 0)
    }

    /// True if there was some progress.
    fn wait(&self, env: &Env, rest: u64) -> bool {
        let before = self.done.load(Acquire);
        // Nobody waits for himself, or again for one that does not move.
        if self.thread.load(Relaxed) == u64::from(env.tid()) || self.stuck.load(Relaxed) == before + 1 {
            return false;
        }
        env.blocking(|| {
            let start = Instant::now();
            let (mut last, mut since) = (before, start);
            while self.waiting() > rest && since.elapsed() < STUCK && start.elapsed() < LONGEST {
                std::thread::sleep(Duration::from_millis(1));
                let done = self.done.load(Acquire);
                if done != last {
                    (last, since) = (done, Instant::now());
                }
            }
        });
        let done = self.done.load(Acquire);
        // Zero says that nobody is stuck.
        self.stuck.store(if done == before { done + 1 } else { 0 }, Relaxed);
        done != before
    }
}
