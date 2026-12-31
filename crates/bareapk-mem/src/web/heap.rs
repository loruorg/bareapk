//! The allocator of a program in a browser.
//!
//! The C library has one lock for all threads, and a thread that has to wait there costs a microsecond. So small objects come from
//! a shelf for each size, and each thread keeps some of them. Large ones and the memory of the shelves come from the C library,
//! which also makes the stacks of threads. The memory of the program never gets smaller, so no shelf gives anything back.

#[path = "../heap/cache.rs"]
mod cache;
// Shelves need less of a class than slabs do.
#[allow(dead_code)]
#[path = "../heap/classes.rs"]
mod classes;

use std::alloc::{GlobalAlloc, Layout, System};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};

pub use cache::empty_thread_cache;
use cache::{Kept, alloc_small, free_small, next_of};
use classes::{CLASSES, COUNT};

use crate::names;

/// What [`classes`] counts in.
const PAGE: usize = 1 << 12;
/// Larger objects come from the C library.
const LARGEST: usize = 1024;
/// Objects on shelves have this alignment at most.
const ALIGN: usize = 64;

pub struct Allocator;

/// Bytes that have left the shelves and the C library. A number that each call changes would make threads wait for each other.
static IN_USE: AtomicUsize = AtomicUsize::new(0);

/// The free objects of one size that no thread keeps.
struct Shelf {
    /// A list of objects that came back.
    first: *mut u8,
    /// Memory that nobody has used yet: its next object, and its end.
    fresh: *mut u8,
    end: usize,
}

// SAFETY: the memory belongs to the shelf, and only the holder of its lock uses it.
unsafe impl Send for Shelf {}

static SHELVES: [Mutex<Shelf>; COUNT] =
    [const { Mutex::new(Shelf { first: null_mut(), fresh: null_mut(), end: 0 }) }; COUNT];

/// The class of an object that lies on a shelf.
#[inline]
fn class_of(layout: Layout) -> Option<usize> {
    if layout.size() > LARGEST || layout.align() > ALIGN {
        return None;
    }
    classes::class_of(layout.size(), layout.align()).filter(|class| CLASSES[*class].size as usize <= LARGEST)
}

/// How many objects of a class a thread may keep: 4 KB of them.
fn keep(class: usize) -> u16 {
    4 * CLASSES[class].keep
}

impl Shelf {
    /// Another object, or null when the browser gives no more memory.
    fn next(&mut self, size: usize) -> *mut u8 {
        if !self.first.is_null() {
            let p = self.first;
            // SAFETY: the objects of the list are free.
            self.first = unsafe { *next_of(p) };
            return p;
        }
        if self.end - (self.fresh as usize) < size {
            // The rest of the last piece is smaller than an object, and lost.
            let len = (size * 64).clamp(PAGE, 8 * PAGE);
            let Ok(layout) = Layout::from_size_align(len, ALIGN) else { return null_mut() };
            // SAFETY: the size is not zero.
            let piece = unsafe { System.alloc(layout) };
            if piece.is_null() {
                return piece;
            }
            note_end(piece, len);
            (self.fresh, self.end) = (piece, piece as usize + len);
        }
        let p = self.fresh;
        self.fresh = p.wrapping_add(size);
        p
    }
}

/// Takes up to `want` objects from a shelf, as a list.
fn take(class: usize, want: u16) -> Kept {
    note_stack();
    let mut shelf = SHELVES[class].lock().unwrap_or_else(PoisonError::into_inner);
    let mut out = Kept { first: null_mut(), count: 0 };
    while out.count < want {
        let p = shelf.next(CLASSES[class].size as usize);
        if p.is_null() {
            break;
        }
        // SAFETY: the object is free and has room for an address.
        unsafe { *next_of(p) = out.first };
        (out.first, out.count) = (p, out.count + 1);
    }
    IN_USE.fetch_add(usize::from(out.count) * CLASSES[class].size as usize, Relaxed);
    out
}

/// Gives a list of objects of one class back to their shelf.
fn give(class: usize, first: *mut u8, count: u16) {
    let mut last = first;
    for _ in 1..count {
        // SAFETY: the list has `count` objects, which are free.
        last = unsafe { *next_of(last) };
    }
    let mut shelf = SHELVES[class].lock().unwrap_or_else(PoisonError::into_inner);
    // SAFETY: as above.
    unsafe { *next_of(last) = shelf.first };
    shelf.first = first;
    IN_USE.fetch_sub(usize::from(count) * CLASSES[class].size as usize, Relaxed);
}

/// Counts an object of the C library.
fn large(p: *mut u8, size: usize) -> *mut u8 {
    if !p.is_null() {
        IN_USE.fetch_add(size, Relaxed);
        note_end(p, size);
    }
    p
}

/// Where the piece from [`reserve`] begins.
static START: AtomicUsize = AtomicUsize::new(0);
/// The end of the highest object that the C library has given.
static END: AtomicUsize = AtomicUsize::new(0);

fn note_end(p: *mut u8, size: usize) {
    let end = p as usize + size;
    // Most objects lie below, and a write would make threads wait for each other.
    if end > END.load(Relaxed) {
        END.fetch_max(end, Relaxed);
    }
}

/// The C library makes the stacks of threads, and tells nobody where. So each thread notes its own now and then.
fn note_stack() {
    let here = 0u8;
    note_end(std::hint::black_box(&raw const here).cast_mut(), 1);
}

/// Gets memory from the browser for all objects that come later: `bytes`, or as much of it as the browser gives.
///
/// Another thread learns a moment later that the memory has grown. Until then an instruction that fills or copies in the new
/// part ends the program there. So the program calls this while it has one thread, and the C library, which keeps what it has,
/// asks the browser only when all of this is in use.
pub fn reserve(bytes: usize) {
    /// No free part of the memory before this call is as large.
    const LEAST: usize = 16 << 20;
    const SMALLEST: usize = 1 << 20;
    /// What the library adds for its records is less.
    const RECORDS: usize = 1 << 20;
    let piece = |size| {
        let layout = Layout::from_size_align(size, ALIGN).ok()?;
        // SAFETY: the size is not zero. The compiler must not leave out a piece that nobody uses.
        let p = std::hint::black_box(unsafe { System.alloc(layout) });
        (!p.is_null()).then_some((p, layout))
    };
    // The program has grown its memory without the library. For a piece behind such a gap, the library asks twice, and when it
    // gets only the first part, it ends the program. So the piece behind the gap is a small one. It lies at the end of the
    // memory then, and the library makes that longer in one step or not at all.
    let Some(first) = piece(LEAST) else { return };
    START.store(first.0 as usize, Relaxed);
    // Smaller and smaller pieces, up to the limit of the browser. What is left there would be lost for a large object.
    let mut left = bytes.saturating_sub(LEAST + RECORDS);
    let mut size = left;
    let mut rest = [None; 16];
    for slot in &mut rest {
        if size < SMALLEST {
            break;
        }
        *slot = piece(size);
        match slot {
            // The library had this one already. While nobody gives it back, the next one is new.
            Some((p, _)) if *p < first.0 => continue,
            Some(_) => left -= size,
            None => {}
        }
        size = left.min(size / 2);
    }
    for (p, layout) in rest.into_iter().flatten().chain([first]) {
        // SAFETY: the piece is from the call above, and goes back once.
        unsafe { System.dealloc(p, layout) };
    }
}

/// How far the memory of the program is in use. What the browser has given and nobody has touched lies behind it.
pub fn memory_end() -> usize {
    match START.load(Relaxed) {
        0 => std::arch::wasm32::memory_size::<0>() * crate::pages::PAGE,
        start => END.load(Relaxed).max(start),
    }
}

// SAFETY: each object is large enough and lies at a multiple of its alignment: a class has a size that the alignment divides, and
// a piece of a shelf begins at a multiple of the largest one. The others are those of the C library.
unsafe impl GlobalAlloc for Allocator {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = match class_of(layout) {
            Some(class) => alloc_small(class),
            // SAFETY: passed on to the caller.
            None => large(unsafe { System.alloc(layout) }, layout.size()),
        };
        names::note(p, layout.size());
        p
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = match class_of(layout) {
            Some(class) => {
                let p = alloc_small(class);
                if !p.is_null() {
                    // SAFETY: the object is at least as large as the layout.
                    unsafe { std::ptr::write_bytes(p, 0, layout.size()) };
                }
                p
            }
            // SAFETY: passed on to the caller.
            None => large(unsafe { System.alloc_zeroed(layout) }, layout.size()),
        };
        names::note(p, layout.size());
        p
    }

    #[inline]
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        names::forget(p);
        match class_of(layout) {
            Some(class) => free_small(class, p),
            None => {
                IN_USE.fetch_sub(layout.size(), Relaxed);
                // SAFETY: passed on to the caller.
                unsafe { System.dealloc(p, layout) }
            }
        }
    }

    unsafe fn realloc(&self, p: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: the caller keeps the rules of `realloc`, which are those of the calls here.
        unsafe {
            let wanted = Layout::from_size_align_unchecked(size, layout.align());
            match (class_of(layout), class_of(wanted)) {
                (Some(old), Some(new)) if old == new => {
                    names::forget(p);
                    names::note(p, size);
                    p
                }
                (None, None) => {
                    names::forget(p);
                    let to = System.realloc(p, layout, size);
                    if to.is_null() {
                        // The old one is as it was.
                        names::note(p, layout.size());
                        return to;
                    }
                    IN_USE.fetch_sub(layout.size(), Relaxed);
                    names::note(to, size);
                    large(to, size)
                }
                _ => {
                    let to = self.alloc(wanted);
                    if !to.is_null() {
                        std::ptr::copy_nonoverlapping(p, to, layout.size().min(size));
                        self.dealloc(p, layout);
                    }
                    to
                }
            }
        }
    }
}

/// What the heap has, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeapUse {
    /// Objects that are in use, and those that threads keep.
    pub objects: usize,
    /// Nobody counts what lies between them.
    pub gaps: usize,
    pub free: usize,
}

/// Counts the objects. The stacks of threads are not among them, because the C library makes those.
pub fn heap_use() -> HeapUse {
    HeapUse { objects: IN_USE.load(Relaxed), ..HeapUse::default() }
}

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

    /// The test program has another allocator, so nobody else counts here.
    static ONE: Mutex<()> = Mutex::new(());

    #[test]
    fn objects_are_counted() {
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        let layout = |size| Layout::from_size_align(size, 16).unwrap();
        let sizes = [1000, 1010, 5000, 9000, 40, 0x2_0000, 24];
        // SAFETY: each object is given back once, with the layout that it has.
        unsafe {
            let mut p = Allocator.alloc_zeroed(layout(1000));
            let used = || {
                empty_thread_cache();
                heap_use().objects
            };
            assert_eq!(used(), 1024);
            (p.write(7), p.add(39).write(8));
            for two in sizes.windows(2) {
                p = Allocator.realloc(p, layout(two[0]), two[1]);
                let real = class_of(layout(two[1])).map_or(two[1], |class| CLASSES[class].size as usize);
                assert_eq!((used(), p.read()), (real, 7), "from {} to {}", two[0], two[1]);
            }
            Allocator.dealloc(p, layout(24));
        }
        empty_thread_cache();
        assert_eq!(heap_use(), HeapUse::default());
    }

    /// Large objects and stacks count from the moment when somebody uses them, and what is only reserved does not.
    #[test]
    fn the_end_is_that_of_the_highest_use() {
        const RESERVED: usize = 64 << 20;
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        reserve(RESERVED);
        let size = std::arch::wasm32::memory_size::<0>() * crate::pages::PAGE;
        assert!(START.load(Relaxed) != 0 && memory_end() + RESERVED / 2 < size, "{} of {size}", memory_end());
        let work = || {
            let layout = Layout::from_size_align(24, 8).unwrap();
            // SAFETY: the object goes back once, with its layout.
            unsafe { Allocator.dealloc(Allocator.alloc(layout), layout) };
            empty_thread_cache();
            let here = 0u8;
            (std::hint::black_box(&raw const here) as usize, memory_end())
        };
        // The thread finds objects on the shelf. A new piece for it would lie behind its stack.
        work();
        let thread = std::thread::Builder::new().stack_size(8 << 20).spawn(work).unwrap();
        let (stack, end) = thread.join().unwrap();
        // The calls that note it lie a little deeper than this one.
        assert!(end + 4096 > stack, "the stack is at {stack}, and the end at {end}");
        let layout = Layout::from_size_align(20 << 20, 64).unwrap();
        // SAFETY: as above.
        let large = unsafe {
            let p = Allocator.alloc(layout);
            Allocator.dealloc(p, layout);
            p as usize
        };
        assert!(memory_end() >= large + layout.size());
        assert_eq!(std::arch::wasm32::memory_size::<0>() * crate::pages::PAGE, size, "the memory has grown");
    }

    /// Objects of all sizes from several threads, given back by others, never lie over each other.
    #[test]
    fn threads_share_the_shelves() {
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        const EACH: usize = 3000;
        let work = |seed: usize| {
            move || {
                let mut all = Vec::with_capacity(EACH);
                for i in 0..EACH {
                    let (size, align) = (1 + (i * 37 + seed * 101) % 1500, 1 << (i % 8));
                    let layout = Layout::from_size_align(size, align).unwrap();
                    // SAFETY: the object has this size.
                    let p = unsafe {
                        let p = Allocator.alloc(layout);
                        assert!(!p.is_null() && (p as usize).is_multiple_of(align), "{size} {align}");
                        p.write_bytes((seed + i) as u8, size);
                        p
                    };
                    all.push((p as usize, layout, (seed + i) as u8));
                }
                all
            }
        };
        for round in 0..3 {
            let threads: Vec<_> = (0..4).map(|i| std::thread::spawn(work(round * 4 + i))).collect();
            let all: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
            // Other threads give them back.
            let threads = all.into_iter().map(|own| {
                std::thread::spawn(move || {
                    for (p, layout, value) in own {
                        let p = p as *mut u8;
                        // SAFETY: the object came from the list, and goes back once.
                        unsafe {
                            let bytes = std::slice::from_raw_parts(p, layout.size());
                            assert!(bytes.iter().all(|b| *b == value), "somebody else wrote to {layout:?}");
                            Allocator.dealloc(p, layout);
                        }
                    }
                })
            });
            threads.collect::<Vec<_>>().into_iter().for_each(|t| t.join().unwrap());
        }
        // What a thread kept went back at its end.
        assert_eq!(heap_use(), HeapUse::default());
    }
}
