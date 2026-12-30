//! Keeps threads out of the driver while the program ends.
//!
//! When a program ends, the libraries of a driver give up their state, but other threads go on until the last moment. One
//! that calls the driver then reads memory that is gone.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use parking_lot::{RwLock, RwLockReadGuard};

static GATE: RwLock<()> = RwLock::new(());
static CLOSED: AtomicBool = AtomicBool::new(false);

/// How long the end of the program waits for threads that are in the driver.
const PATIENCE: Duration = Duration::from_secs(2);

/// Everybody who calls the driver holds this. At the end of the program it does not return any more.
pub fn enter() -> RwLockReadGuard<'static, ()> {
    // One function can call another one that enters too, also while the end waits.
    GATE.read_recursive()
}

extern "C" fn close() {
    if !CLOSED.swap(true, Ordering::Relaxed)
        && let Some(all) = GATE.try_write_for(PATIENCE)
    {
        std::mem::forget(all);
    }
}

/// Closes the gate before the libraries that are loaded now end. Windows does not need this: it stops all
/// other threads first.
pub fn watch() {
    #[cfg(unix)]
    // SAFETY: the function lives as long as the program, and calls nothing that has ended before it.
    unsafe {
        libc::atexit(close);
    }
    #[cfg(not(unix))]
    let _ = close;
}
