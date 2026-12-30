//! Keeps threads out of the driver while the program ends.
//!
//! When a program ends, the libraries of a driver give up their state, but other threads go on until the last moment. One
//! that calls the driver then, or only gives something back, uses memory that is gone.

use std::mem::ManuallyDrop;
use std::ops::{Deref, DerefMut};
use std::sync::OnceLock;
use std::thread::ThreadId;
use std::time::Duration;

use parking_lot::{RwLock, RwLockReadGuard};

static GATE: RwLock<()> = RwLock::new(());
/// The thread that ends the program.
static CLOSER: OnceLock<ThreadId> = OnceLock::new();

/// How long the end of the program waits for threads that are in the driver.
const PATIENCE: Duration = Duration::from_secs(2);

/// Everybody who calls the driver holds this. At the end of the program it returns only for the thread that ends it.
pub fn enter() -> Option<RwLockReadGuard<'static, ()>> {
    if CLOSER.get().is_some_and(|c| *c == std::thread::current().id()) {
        return None;
    }
    // One function can call another one that enters too, also while the end waits.
    Some(GATE.read_recursive())
}

extern "C" fn close() {
    if CLOSER.set(std::thread::current().id()).is_ok()
        && let Some(all) = GATE.try_write_for(PATIENCE)
    {
        std::mem::forget(all);
    }
}

/// Closes the gate before the libraries that are loaded now end. Windows does not need this: it stops all other threads first.
pub fn watch() {
    #[cfg(unix)]
    // SAFETY: the function lives as long as the program, and calls nothing that has ended before it.
    unsafe {
        libc::atexit(close);
    }
    #[cfg(not(unix))]
    let _ = close;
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
