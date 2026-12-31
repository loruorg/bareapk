//! Who may not wait for the disk.
//!
//! A collection stops all threads that run code of the app. A thread that waits for the disk in that state cannot stop, and the
//! collection and all others wait with it: for seconds, when other programs keep the disk busy. So the runtime leaves this state
//! before each call that can wait. The calls do not leave it by themselves, because their caller can hold a lock. It would then
//! wait for the collection, and the collection for a thread that waits for the lock.

use std::sync::OnceLock;

static IS_RUNNING: OnceLock<fn() -> bool> = OnceLock::new();

/// Sets how to know that the calling thread runs code of an app. The first one stays.
pub fn watch_waits(is_running: fn() -> bool) {
    let _ = IS_RUNNING.set(is_running);
}

/// Each call that can wait for the disk begins with this. It costs nothing in a release.
#[inline]
pub(crate) fn can_wait() {
    debug_assert!(
        !IS_RUNNING.get().is_some_and(|is_running| is_running()),
        "this thread waits for the disk while a collection waits for it. Use `Env::disk` or `Env::blocking`"
    );
}
