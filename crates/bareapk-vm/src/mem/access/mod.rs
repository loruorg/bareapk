//! Accesses to fields and elements of the Java heap. Several threads can use the same place at the same time, so none of them
//! tears, and `Relaxed` is the usual order. All others are for `volatile`, and for a reference that other threads can find.

use std::sync::atomic::Ordering;

#[cfg_attr(not(target_os = "wasi"), path = "native.rs")]
#[cfg_attr(target_os = "wasi", path = "web.rs")]
mod system;

/// The bits of a field or an element: 8, 16, 32 or 64.
pub(crate) trait InHeap: Copy {
    /// # Safety
    /// `p` is aligned and points to a place of this size in the heap. While others can use it, nobody accesses it in another way.
    unsafe fn load(p: *const u8, order: Ordering) -> Self;
    /// # Safety
    /// As for [`load`](Self::load).
    unsafe fn store(p: *mut u8, bits: Self, order: Ordering);
}
