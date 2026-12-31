//! Free objects that a thread keeps for itself, so that most calls take no lock. What lies behind it, the heap of this system
//! (`super`), gives and takes them as lists.

use std::cell::Cell;
use std::ptr::null_mut;

use super::classes::COUNT;
use super::{give, keep, take};

/// Free objects of one class that a thread keeps. Each of them starts with the address of the next.
#[derive(Clone, Copy)]
pub struct Kept {
    pub first: *mut u8,
    pub count: u16,
}

struct Cache([Cell<Kept>; COUNT]);

thread_local! {
    static CACHE: Cache = const { Cache([const { Cell::new(Kept { first: null_mut(), count: 0 }) }; COUNT]) };
}

impl Drop for Cache {
    fn drop(&mut self) {
        self.empty();
    }
}

impl Cache {
    fn empty(&self) {
        for (class, kept) in self.0.iter().enumerate() {
            let all = kept.replace(Kept { first: null_mut(), count: 0 });
            if all.count > 0 {
                give(class, all.first, all.count);
            }
        }
    }
}

/// The address of the next object in a list of free ones.
///
/// # Safety
/// The object is free, and nobody else knows it.
pub unsafe fn next_of(p: *mut u8) -> *mut *mut u8 {
    p.cast()
}

#[inline]
pub fn alloc_small(class: usize) -> *mut u8 {
    let cached = CACHE.try_with(|cache| {
        let slot = &cache.0[class];
        let mut kept = slot.get();
        if kept.count == 0 {
            kept = take(class, keep(class).div_ceil(2));
            if kept.count == 0 {
                return null_mut();
            }
        }
        let p = kept.first;
        // SAFETY: the object is free and belongs to this thread.
        kept.first = unsafe { *next_of(p) };
        kept.count -= 1;
        slot.set(kept);
        p
    });
    // The thread is about to end.
    cached.unwrap_or_else(|_| take(class, 1).first)
}

#[inline]
pub fn free_small(class: usize, p: *mut u8) {
    let cached = CACHE.try_with(|cache| {
        let slot = &cache.0[class];
        let mut kept = slot.get();
        // SAFETY: the caller has given the object up, and each object has room for an address.
        unsafe { *next_of(p) = kept.first };
        kept.first = p;
        kept.count += 1;
        if kept.count <= keep(class) {
            slot.set(kept);
            return;
        }
        // The newest stay, because the processor still has them in its cache.
        let stay = kept.count / 2;
        let mut last = p;
        for _ in 1..stay {
            // SAFETY: the list has `count` objects.
            last = unsafe { *next_of(last) };
        }
        slot.set(Kept { first: p, count: stay });
        // SAFETY: as above.
        give(class, unsafe { *next_of(last) }, kept.count - stay);
    });
    if cached.is_err() {
        give(class, p, 1);
    }
}

/// Gives the free objects that this thread keeps back to the heap. For threads that sleep for long.
pub fn empty_thread_cache() {
    // A thread that is about to end has done it already.
    let _ = CACHE.try_with(Cache::empty);
}
