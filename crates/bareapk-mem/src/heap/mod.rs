//! The allocator.
//!
//! Small objects lie in slabs, one class of sizes in each. Larger ones get whole pages. All records lie outside of the
//! objects. A thread keeps a few free objects of each class, at most 1 KB, so most calls take no lock. The slab with the
//! most recent change gets the next object, so slabs with few objects become empty and their pages go back.

mod cache;
mod classes;
mod end;
mod lock;
mod pages;

use std::alloc::{GlobalAlloc, Layout};
use std::cell::UnsafeCell;
use std::ptr::null_mut;

pub use cache::empty_thread_cache;
use cache::{Kept, alloc_small, free_small, next_of};
use classes::{CLASSES, COUNT, class_of};
pub(crate) use end::ending;
use end::last_memory;
use lock::Lock;
use pages::{FREE, INNER, LARGE, Pages, SLAB};

use crate::names;

/// Pages of the heap. Apple's processors have larger ones.
pub(crate) const PAGE: usize =
    if cfg!(all(target_vendor = "apple", target_arch = "aarch64")) { 1 << 14 } else { 1 << 12 };
/// Zeros from the system are cheaper than writing them from this size on.
const ZEROS: usize = 64 << 10;

/// The allocator of a program:
///
/// ```
/// #[global_allocator]
/// static ALLOCATOR: bareapk_mem::Allocator = bareapk_mem::Allocator;
/// ```
pub struct Allocator;

/// Slabs of one class. The alignment keeps two locks out of one cache line.
#[repr(align(128))]
struct Slabs {
    lock: Lock,
    /// The first slab with a free object, as page number plus one.
    first: UnsafeCell<u32>,
}

// SAFETY: `first` and the records of the slabs are only used by the holder of the lock.
unsafe impl Sync for Slabs {}

static PAGES: Pages = Pages::new();
static SLABS: [Slabs; COUNT] = [const { Slabs { lock: Lock::new(), first: UnsafeCell::new(0) } }; COUNT];

impl Slabs {
    /// # Safety
    /// The caller holds the lock, and the slab is in no list.
    unsafe fn link(&self, page: usize) {
        // SAFETY: the holder of the lock may use the list and the records in it.
        unsafe {
            let (first, own) = (self.first.get(), PAGES.record(page));
            (*own).next = *first;
            (*own).prev = 0;
            if *first != 0 {
                (*PAGES.record(*first as usize - 1)).prev = page as u32 + 1;
            }
            *first = page as u32 + 1;
        }
    }

    /// # Safety
    /// The caller holds the lock, and the slab is in the list.
    unsafe fn unlink(&self, page: usize) {
        // SAFETY: as in `link`.
        unsafe {
            let own = PAGES.record(page);
            let (next, prev) = ((*own).next, (*own).prev);
            match prev {
                0 => *self.first.get() = next,
                p => (*PAGES.record(p as usize - 1)).next = next,
            }
            if next != 0 {
                (*PAGES.record(next as usize - 1)).prev = prev;
            }
        }
    }

    /// A slab with free objects at the front of the list.
    ///
    /// # Safety
    /// The caller holds the lock.
    unsafe fn front(&self, class: usize) -> Option<usize> {
        // SAFETY: as in `link`. New pages belong to nobody else.
        unsafe {
            if *self.first.get() != 0 {
                return Some(*self.first.get() as usize - 1);
            }
            let count = CLASSES[class].pages as usize;
            let (page, _) = PAGES.take(count, 1)?;
            for i in 1..count {
                let inner = PAGES.record(page + i);
                (*inner).kind = INNER;
                (*inner).next = page as u32;
            }
            let own = PAGES.record(page);
            (*own).kind = SLAB;
            (*own).class = class as u8;
            ((*own).free, (*own).used, (*own).fresh) = (0, 0, 0);
            self.link(page);
            Some(page)
        }
    }
}

/// How many objects of a class a thread may keep.
fn keep(class: usize) -> u16 {
    CLASSES[class].keep
}

/// Takes up to `want` objects from the slabs, as a list.
fn take(class: usize, want: u16) -> Kept {
    let (slabs, kind) = (&SLABS[class], &CLASSES[class]);
    if ending() {
        let first = last_memory(kind.size as usize, PAGE);
        return Kept { first, count: u16::from(!first.is_null()) };
    }
    let mut out = Kept { first: null_mut(), count: 0 };
    let _guard = slabs.lock.lock();
    while out.count < want {
        // SAFETY: this thread holds the lock of the class, and free objects belong to the slab.
        unsafe {
            let Some(page) = slabs.front(class) else { break };
            let (own, start) = (PAGES.record(page), PAGES.address(page));
            while out.count < want && (*own).used < kind.objects {
                let index = if (*own).free != 0 {
                    let index = (*own).free - 1;
                    (*own).free = *start.add(usize::from(index) * kind.size as usize).cast::<u16>();
                    index
                } else {
                    (*own).fresh += 1;
                    (*own).fresh - 1
                };
                (*own).used += 1;
                let p = start.add(usize::from(index) * kind.size as usize);
                *next_of(p) = out.first;
                out.first = p;
                out.count += 1;
            }
            if (*own).used == kind.objects {
                slabs.unlink(page);
            }
        }
    }
    out
}

/// Gives a list of objects of one class back to their slabs.
fn give(class: usize, first: *mut u8, count: u16) {
    if ending() {
        return;
    }
    let (slabs, kind) = (&SLABS[class], &CLASSES[class]);
    let _guard = slabs.lock.lock();
    let mut p = first;
    for _ in 0..count {
        // SAFETY: this thread holds the lock of the class. The objects are free, and their pages belong to the class.
        unsafe {
            let next = *next_of(p);
            let mut page = PAGES.number(p as usize);
            if (*PAGES.record(page)).kind == INNER {
                page = (*PAGES.record(page)).next as usize;
            }
            let own = PAGES.record(page);
            let index = kind.index(p as usize - PAGES.address(page) as usize);
            *p.cast::<u16>() = (*own).free;
            (*own).free = index as u16 + 1;
            if (*own).used == kind.objects {
                slabs.link(page);
            }
            (*own).used -= 1;
            if (*own).used == 0 {
                slabs.unlink(page);
                (*own).kind = FREE;
                PAGES.give(page, kind.pages as usize);
            }
            p = next;
        }
    }
}

fn alloc_large(size: usize, align: usize, zero: bool) -> *mut u8 {
    let Some(size) = size.max(1).checked_next_multiple_of(PAGE) else { return null_mut() };
    if ending() {
        return last_memory(size, align);
    }
    let count = size / PAGE;
    let Some((page, clean)) = PAGES.take(count, align) else { return null_mut() };
    let p = PAGES.address(page);
    // SAFETY: the pages are new and belong to nobody else.
    unsafe {
        let own = PAGES.record(page);
        (*own).kind = LARGE;
        (*own).next = count as u32;
        if zero && !clean {
            if size >= ZEROS && (p as usize).is_multiple_of(crate::pages::page_size()) {
                let whole = size / crate::pages::page_size() * crate::pages::page_size();
                crate::pages::discard(p, whole);
                if crate::pages::COMMIT_ON_USE && !crate::pages::commit(p, whole) {
                    free_large(p);
                    return null_mut();
                }
                std::ptr::write_bytes(p.add(whole), 0, size - whole);
            } else {
                std::ptr::write_bytes(p, 0, size);
            }
        }
    }
    p
}

fn free_large(p: *mut u8) {
    if ending() {
        return;
    }
    let page = PAGES.number(p as usize);
    let own = PAGES.record(page);
    // SAFETY: the caller gives the object up, and with it the record.
    let count = unsafe {
        (*own).kind = FREE;
        (*own).next
    };
    PAGES.give(page, count as usize);
}

/// Changes the size of a large object where it is. False when there is no room.
fn resize_large(p: *mut u8, size: usize) -> bool {
    if ending() {
        return false;
    }
    let page = PAGES.number(p as usize);
    let own = PAGES.record(page);
    // SAFETY: the object belongs to the caller, and with it its record.
    let count = unsafe { (*own).next } as usize;
    let new = size.div_ceil(PAGE);
    if new > count && !PAGES.grow(page, count, new) {
        return false;
    }
    // SAFETY: as above.
    unsafe { (*own).next = new as u32 };
    if new < count {
        PAGES.give(page + new, count - new);
    }
    true
}

// SAFETY: each object is a part of a slab or a run of pages that nobody else gets until it is freed. It is as large as the
// layout says, and `class_of` and `Pages::take` keep the alignment. Nothing here unwinds.
unsafe impl GlobalAlloc for Allocator {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = match class_of(layout.size(), layout.align()) {
            Some(class) => alloc_small(class),
            None => alloc_large(layout.size(), layout.align(), false),
        };
        names::note(p, layout.size());
        p
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = match class_of(layout.size(), layout.align()) {
            Some(class) => {
                let p = alloc_small(class);
                if !p.is_null() {
                    // SAFETY: the object is at least as large as the layout.
                    unsafe { std::ptr::write_bytes(p, 0, layout.size()) };
                }
                p
            }
            None => alloc_large(layout.size(), layout.align(), true),
        };
        names::note(p, layout.size());
        p
    }

    #[inline]
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        names::forget(p);
        match class_of(layout.size(), layout.align()) {
            Some(class) => free_small(class, p),
            None => free_large(p),
        }
    }

    unsafe fn realloc(&self, p: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let (old, new) = (class_of(layout.size(), layout.align()), class_of(size, layout.align()));
        let stays = match (old, new) {
            (Some(old), Some(new)) => old == new,
            (None, None) => resize_large(p, size),
            _ => false,
        };
        if stays {
            names::forget(p);
            names::note(p, size);
            return p;
        }
        // SAFETY: the caller keeps the rules of `realloc`, which are those of the calls here.
        unsafe {
            let to = self.alloc(Layout::from_size_align_unchecked(size, layout.align()));
            if !to.is_null() {
                std::ptr::copy_nonoverlapping(p, to, layout.size().min(size));
                self.dealloc(p, layout);
            }
            to
        }
    }
}

/// Gives all free pages of the heap back to the system.
pub fn trim() {
    empty_thread_cache();
    PAGES.trim();
}

/// What the heap has, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeapUse {
    /// Objects that are in use, with the rest of their size class.
    pub objects: usize,
    /// Free room in slabs, and free objects that threads keep.
    pub gaps: usize,
    /// Free pages that still have contents.
    pub free: usize,
}

/// The addresses of the heap with its records.
pub(crate) fn range() -> (usize, usize) {
    PAGES.range()
}

/// Counts the heap. All zero when the program has another allocator.
pub fn heap_use() -> HeapUse {
    let (in_use, dirty, high) = PAGES.count();
    let mut objects = 0;
    for page in 0..high {
        let own = PAGES.record(page);
        // SAFETY: the record exists. The numbers of other threads can change meanwhile, and this is only a count.
        let (kind, class, used, next) = unsafe {
            (
                (&raw const (*own).kind).read_volatile(),
                (&raw const (*own).class).read_volatile(),
                (&raw const (*own).used).read_volatile(),
                (&raw const (*own).next).read_volatile(),
            )
        };
        objects += match kind {
            SLAB => usize::from(used) * CLASSES.get(usize::from(class)).map_or(0, |c| c.size as usize),
            LARGE => next as usize * PAGE,
            _ => 0,
        };
    }
    let all = in_use * PAGE;
    HeapUse { objects: objects.min(all), gaps: all.saturating_sub(objects), free: dirty * PAGE }
}

#[cfg(test)]
mod tests;
