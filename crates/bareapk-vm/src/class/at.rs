//! References between the structures in the memory range, kept as offsets. So a page of them means the same in each session,
//! wherever the range lies.
//!
//! The range starts at a multiple of 4 GB. A reference that lies in it finds the start from its own address, and that is
//! also the condition: [`At::get`] and [`Many::get`] are only for values that are in the range already. The linker writes
//! a structure to its place in one step and reads it only there.

use std::marker::PhantomData;
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering::*};

use super::METHOD_SIZE;
use super::dexfile::DexFile;
use super::loader::Loader;
use crate::mem::space::{SESSION_START, Space};

const RANGE: usize = 1 << 32;

/// The address of an offset in the range that `inside` lies in.
#[inline(always)]
pub(crate) fn address<T, I>(inside: &I, offset: u32) -> *const T {
    // The space has exposed its whole range, and `inside` lies in it.
    std::ptr::with_exposed_provenance(std::ptr::from_ref(inside).addr() & !(RANGE - 1) | offset as usize)
}

/// What classes name by number, because it is different in each session.
#[repr(C)]
pub(crate) struct Tables {
    space: AtomicPtr<Space>,
    /// Class data that lies between the files: its start, and where the counters of its methods start.
    apart: [AtomicU32; 2],
    loaders: [AtomicPtr<Loader>; MOST],
    files: [AtomicPtr<DexFile>; MOST],
}

/// Loaders and DEX files of a session at most.
pub(crate) const MOST: usize = 1 << 15;
/// The number of the loader of an app whose classes come from an image. It is the same in each session.
pub(crate) const APP_LOADER: u32 = MOST as u32 - 1;

impl Tables {
    /// The range itself, for structures that make something later.
    pub fn space(&self) -> &'static Space {
        // SAFETY: the runtime stores its space before it makes the first class, and drops it after everything else.
        unsafe { &*self.space.load(Acquire) }
    }

    pub fn set_space(&self, space: &Space) {
        self.space.store(std::ptr::from_ref(space).cast_mut(), Release);
    }

    pub fn set_counters(&self, classes: u32, counters: u32) {
        self.apart[1].store(counters, Relaxed);
        self.apart[0].store(classes, Release);
    }

    /// The place of the counter of a method that lies between the files.
    pub fn counter_apart(&self, method: u32) -> u32 {
        let start = self.apart[0].load(Acquire);
        self.apart[1].load(Relaxed) + (method - start) / METHOD_SIZE * 4
    }

    #[inline(always)]
    pub fn loader(&self, number: u16) -> Option<&'static Loader> {
        // SAFETY: only loaders that live as long as the runtime are stored.
        unsafe { self.loaders.get(usize::from(number))?.load(Acquire).as_ref() }
    }

    /// The file of a number. Zero is none.
    #[inline(always)]
    pub fn file(&self, number: u32) -> Option<&'static DexFile> {
        // SAFETY: as for loaders.
        unsafe { self.files.get(number as usize)?.load(Acquire).as_ref() }
    }

    /// False if the number is too high.
    pub fn set_loader(&self, number: usize, loader: &'static Loader) -> bool {
        let slot = self.loaders.get(number);
        slot.inspect(|s| s.store(std::ptr::from_ref(loader).cast_mut(), Release)).is_some()
    }

    pub fn set_file(&self, number: usize, file: &'static DexFile) -> bool {
        let slot = self.files.get(number);
        slot.inspect(|s| s.store(std::ptr::from_ref(file).cast_mut(), Release)).is_some()
    }
}

/// The tables of the session whose range `inside` lies in.
#[inline(always)]
pub(crate) fn tables<I>(inside: &I) -> &'static Tables {
    // SAFETY: the space makes this part usable before anything else is in it, and zeros are empty tables.
    unsafe { &*address::<Tables, _>(inside, SESSION_START) }
}

/// What an offset in the same range as `inside` leads to. Only for offsets that the runtime wrote for a `T`.
#[inline(always)]
pub(crate) fn near<T>(inside: &[impl Sized], offset: u32) -> &'static T {
    // SAFETY: the callers pass offsets of values that live as long as the runtime.
    unsafe { &*address::<T, _>(&inside[0], offset) }
}

/// The offset of something in the range.
#[inline(always)]
pub(crate) fn offset_of<T>(there: *const T) -> u32 {
    there.addr() as u32
}

/// One reference, or none.
#[repr(transparent)]
pub(crate) struct At<T: 'static>(u32, PhantomData<&'static T>);

impl<T> At<T> {
    pub fn of(there: Option<&'static T>) -> At<T> {
        At(there.map_or(0, |t| offset_of(t)), PhantomData)
    }

    #[inline(always)]
    pub fn get(&self) -> Option<&'static T> {
        // SAFETY: only `of` makes other offsets than zero, from a reference into the same range that lives as long as it.
        (self.0 != 0).then(|| unsafe { &*address::<T, _>(self, self.0) })
    }
}

impl<T> Clone for At<T> {
    /// Only for values that go to a place in the range.
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for At<T> {}

/// The same for a reference that is made later, once.
#[repr(transparent)]
pub(crate) struct Later<T: 'static>(AtomicU32, PhantomData<&'static T>);

impl<T> Later<T> {
    pub const fn none() -> Later<T> {
        Later(AtomicU32::new(0), PhantomData)
    }

    #[inline(always)]
    pub fn get(&self) -> Option<&'static T> {
        let offset = self.0.load(Acquire);
        // SAFETY: as for `At`. The order makes the value complete for whoever sees its offset.
        (offset != 0).then(|| unsafe { &*address::<T, _>(self, offset) })
    }

    /// Forgets the reference if it leads to something else than what is wanted. Only for values that nobody else uses.
    pub fn retain(&self, is_wanted: impl Fn(&'static T) -> bool) {
        if self.get().is_some_and(|t| !is_wanted(t)) {
            self.0.store(0, Relaxed);
        }
    }

    /// Stores a reference if there is none yet, and gives the one that counts.
    pub fn set(&self, there: &'static T) -> &'static T {
        match self.0.compare_exchange(0, offset_of(there), AcqRel, Acquire) {
            Ok(_) => there,
            // SAFETY: another thread has stored it in this same way.
            Err(other) => unsafe { &*address::<T, _>(self, other) },
        }
    }
}

/// A list in the range.
#[repr(C)]
pub(crate) struct Many<T: 'static> {
    start: u32,
    len: u32,
    of: PhantomData<&'static [T]>,
}

impl<T> Many<T> {
    pub const EMPTY: Many<T> = Many { start: 0, len: 0, of: PhantomData };

    pub fn of(there: &'static [T]) -> Many<T> {
        if there.is_empty() {
            // An empty list can lie anywhere, also outside of the range.
            return Many::EMPTY;
        }
        Many { start: offset_of(there.as_ptr()), len: there.len() as u32, of: PhantomData }
    }

    #[inline(always)]
    pub fn get(&self) -> &'static [T] {
        if self.len == 0 {
            return &[];
        }
        // SAFETY: only `of` makes lists with a length, from a list in the same range that lives as long as it.
        unsafe { std::slice::from_raw_parts(address::<T, _>(self, self.start), self.len as usize) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(C)]
    struct Node {
        next: At<Node>,
        made: Later<u64>,
        names: Many<u8>,
    }

    /// Puts a value into the range. The test leaks the space, so it lives long enough.
    fn put<T>(space: &'static Space, value: T) -> &'static T {
        let p = space.alloc_meta(size_of::<T>()).cast::<T>();
        // SAFETY: the memory is new, large enough and aligned to 8.
        unsafe {
            p.write(value);
            &*p
        }
    }

    #[test]
    fn references_work_in_each_range() {
        for _ in 0..2 {
            let space: &'static Space = Box::leak(Box::new(Space::new(false).unwrap()));
            let names: &'static [u8; 3] = put(space, *b"abc");
            let last =
                put(space, Node { next: At::of(None), made: Later::none(), names: Many::of(&names[..]) });
            let first =
                put(space, Node { next: At::of(Some(last)), made: Later::none(), names: Many::of(&[]) });
            assert!(std::ptr::eq(first.next.get().unwrap(), last));
            assert!(last.next.get().is_none() && first.names.get().is_empty());
            assert_eq!(last.names.get(), b"abc");
            assert!(last.made.get().is_none());
            let (one, two) = (put(space, 1u64), put(space, 2u64));
            assert_eq!((*last.made.set(one), *last.made.set(two)), (1, 1), "the first one stays");
            assert_eq!(last.made.get(), Some(&1));
        }
        assert_eq!((size_of::<At<Node>>(), size_of::<Many<Node>>(), size_of::<Later<u64>>()), (4, 8, 4));
    }
}
