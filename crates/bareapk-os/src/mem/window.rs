//! The 4 GB of the address space in which guests with 32-bit addresses live.
//!
//! All sessions of a program with such a guest share one window, because it is a part of the address space and not of a
//! session. Its start is a multiple of its size, so the lower half of an address is the address that the guest sees.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::errno::Result;

pub const SIZE: usize = 1 << 32;
/// Memory around the window that nobody can touch. An address with a distance never leaves both.
pub const GUARD: usize = 1 << 20;
/// Nothing is ever mapped below this address, as on a phone.
pub const LOWEST: usize = 0x10000;

static BASE: AtomicU64 = AtomicU64::new(0);

/// The start of the window, or 0 when there is none.
#[inline(always)]
pub fn base() -> u64 {
    BASE.load(Ordering::Relaxed)
}

/// Reserves the window if that has not happened yet.
pub fn open() -> Result<u64> {
    static ONE: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _one = ONE.lock();
    if base() == 0 {
        BASE.store(super::host::reserve(SIZE, GUARD)? as u64, Ordering::Release);
    }
    Ok(base())
}

/// True for an address of this program that lies in the window.
pub fn contains(at: usize) -> bool {
    let b = base();
    b != 0 && at as u64 >> 32 == b >> 32
}
