//! Large tables of which only a few pages are used. In a browser a page takes memory when somebody writes to it.

/// Nothing to do.
///
/// # Safety
/// As on the other systems.
#[must_use]
pub unsafe fn commit_late(_p: *mut u8, _len: usize) -> bool {
    true
}

/// Nothing to do.
pub fn forget_late(_p: *mut u8, _len: usize) {}

/// No page waits for a fault.
pub fn is_late(_address: usize) -> bool {
    false
}
