//! The allocator of a program in a browser is that of the C library, which also makes the stacks of threads.

use std::alloc::{GlobalAlloc, Layout, System};

use crate::names;

pub struct Allocator;

// SAFETY: all calls go to the allocator of the C library as they are. The notes only read the addresses.
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: passed on to the caller.
        let p = unsafe { System.alloc(layout) };
        names::note(p, layout.size());
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: passed on to the caller.
        let p = unsafe { System.alloc_zeroed(layout) };
        names::note(p, layout.size());
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        names::forget(p);
        // SAFETY: passed on to the caller.
        unsafe { System.dealloc(p, layout) }
    }

    unsafe fn realloc(&self, p: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        names::forget(p);
        // SAFETY: passed on to the caller.
        let new = unsafe { System.realloc(p, layout, size) };
        names::note(if new.is_null() { p } else { new }, if new.is_null() { layout.size() } else { size });
        new
    }
}

/// What the heap has, in bytes. It is not counted here.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeapUse {
    pub objects: usize,
    pub gaps: usize,
    pub free: usize,
}

pub fn heap_use() -> HeapUse {
    HeapUse::default()
}

/// Threads keep nothing.
pub fn empty_thread_cache() {}

/// Nothing goes back.
pub fn trim() {}

pub(crate) fn range() -> (usize, usize) {
    (0, 0)
}

/// The threads of a program in a browser end one after the other.
pub(crate) const fn ending() -> bool {
    false
}
