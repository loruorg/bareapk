//! The allocator of a program in a browser is that of the C library, which also makes the stacks of threads.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use crate::names;

pub struct Allocator;

/// Bytes that somebody has asked for and not given back.
static IN_USE: AtomicUsize = AtomicUsize::new(0);

/// Counts an object that has a new place or size, or none.
fn count(p: *mut u8, size: usize) -> *mut u8 {
    if !p.is_null() {
        IN_USE.fetch_add(size, Relaxed);
        names::note(p, size);
    }
    p
}

// SAFETY: all calls go to the allocator of the C library as they are. The notes only read the addresses.
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: passed on to the caller.
        count(unsafe { System.alloc(layout) }, layout.size())
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: passed on to the caller.
        count(unsafe { System.alloc_zeroed(layout) }, layout.size())
    }

    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        IN_USE.fetch_sub(layout.size(), Relaxed);
        names::forget(p);
        // SAFETY: passed on to the caller.
        unsafe { System.dealloc(p, layout) }
    }

    unsafe fn realloc(&self, p: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        names::forget(p);
        // SAFETY: passed on to the caller.
        let new = unsafe { System.realloc(p, layout, size) };
        IN_USE.fetch_sub(layout.size(), Relaxed);
        if new.is_null() {
            // The old one is as it was.
            count(p, layout.size());
        }
        count(new, size)
    }
}

/// What the heap has, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeapUse {
    /// Objects that are in use.
    pub objects: usize,
    /// The C library does not tell what lies between them.
    pub gaps: usize,
    pub free: usize,
}

/// Counts the objects. The stacks of threads are not among them, because the C library makes those.
pub fn heap_use() -> HeapUse {
    HeapUse { objects: IN_USE.load(Relaxed), ..HeapUse::default() }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn objects_are_counted() {
        // The test program has another allocator, so nobody else counts here.
        let layout = Layout::from_size_align(1000, 16).unwrap();
        // SAFETY: each object is given back once, with the layout that it has.
        unsafe {
            let p = Allocator.alloc_zeroed(layout);
            assert_eq!(heap_use().objects, 1000);
            p.write(7);
            let p = Allocator.realloc(p, layout, 5000);
            assert_eq!((heap_use().objects, p.read(), p.add(999).read()), (5000, 7, 0));
            Allocator.dealloc(p, Layout::from_size_align(5000, 16).unwrap());
        }
        assert_eq!(heap_use(), HeapUse::default());
    }
}
