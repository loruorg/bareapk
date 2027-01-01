//! Keeps threads out of the driver while the program ends.
//!
//! When a program ends, the libraries of a driver give up their state, but other threads go on until the last moment. One
//! that calls the driver then, or only gives something back, uses memory that is gone.

use std::mem::ManuallyDrop;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::Duration;

/// How many calls are in the driver now, or [`CLOSED`].
static INSIDE: AtomicUsize = AtomicUsize::new(0);
/// The program ends, and nobody may call the driver any more.
const CLOSED: usize = 1 << (usize::BITS - 1);
/// The thread that ends the program.
static CLOSER: AtomicUsize = AtomicUsize::new(0);

/// A number for this thread. The one of the standard library is gone when a program ends, as is everything else that belongs
/// to its thread.
fn this_thread() -> usize {
    #[cfg(unix)]
    #[allow(clippy::unnecessary_cast)] // It has another type on each system.
    // SAFETY: this only reads.
    return unsafe { libc::pthread_self() } as usize;
    #[cfg(not(unix))]
    1
}

/// A call of the driver, until it is dropped.
pub struct Open(());

impl Drop for Open {
    fn drop(&mut self) {
        INSIDE.fetch_sub(1, SeqCst);
    }
}

/// Everybody who calls the driver holds this. At the end of the program it returns only for the thread that ends it.
pub fn enter() -> Option<Open> {
    if CLOSER.load(SeqCst) == this_thread() {
        return None;
    }
    // One function can call another one that enters too, also while the end waits.
    if INSIDE.fetch_add(1, SeqCst) & CLOSED != 0 {
        loop {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
    Some(Open(()))
}

#[cfg(unix)]
extern "C" fn close() {
    /// How long the end of the program waits for threads that are in the driver, in steps of a millisecond.
    const PATIENCE: usize = 2000;
    if CLOSER.compare_exchange(0, this_thread(), SeqCst, SeqCst).is_err() {
        return;
    }
    for _ in 0..PATIENCE {
        if INSIDE.compare_exchange(0, CLOSED, SeqCst, SeqCst).is_ok() {
            return;
        }
        // SAFETY: this only waits.
        unsafe { libc::usleep(1000) };
    }
}

/// Closes the gate before the libraries that are loaded now end. Windows does not need this: it stops all other threads first.
pub fn watch() {
    #[cfg(unix)]
    // SAFETY: the function lives as long as the program, and calls nothing that has ended before it.
    unsafe {
        libc::atexit(close);
    }
}

/// Something that belongs to the driver. Its end is a call of the driver, wherever it happens.
pub struct Held<T>(ManuallyDrop<T>);

impl<T> Held<T> {
    pub fn new(value: T) -> Self {
        Self(ManuallyDrop::new(value))
    }
}

impl<T: Default> Default for Held<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T> Deref for Held<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T> DerefMut for Held<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.0
    }
}

impl<T> Drop for Held<T> {
    fn drop(&mut self) {
        let _open = enter();
        // SAFETY: nobody can use the value after this.
        unsafe { ManuallyDrop::drop(&mut self.0) };
    }
}
