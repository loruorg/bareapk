//! There are no guests with 32-bit code in a browser, so nobody needs a window for them.

use crate::errno::{Errno, Result};

pub fn base() -> u64 {
    0
}

pub fn open() -> Result<u64> {
    Err(Errno::ENOSYS)
}

pub fn take_ends(_first: usize) -> Result<u64> {
    Err(Errno::ENOSYS)
}

/// No runtime has one here.
pub fn has_runtime() -> bool {
    false
}

/// # Safety
/// Nobody can have the ends.
pub unsafe fn give_ends() {}

pub fn contains(_at: usize) -> bool {
    false
}

pub(super) fn is_for_guests(_at: usize, _end: usize) -> bool {
    false
}

pub(super) fn claim(_at: usize, _len: usize) {}

pub(super) fn take(_len: usize, _page: usize, _shared: bool) -> Result<usize> {
    Err(Errno::ENOMEM)
}
