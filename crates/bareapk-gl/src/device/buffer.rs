//! Buffers. Their bytes are in the memory of the processor. A back end with memory of its own keeps a copy.

use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::any::Any;
use std::ops::Range;
use std::ptr::NonNull;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::{RwLock, RwLockReadGuard, RwLockWriteGuard};

use super::store::Store;

/// Bytes that start at a multiple of 16, for atomic numbers in them. Those that nobody has written yet are zero, and cost no
/// memory when there are many.
pub struct Pages {
    at: NonNull<u8>,
    len: usize,
}

// SAFETY: this owns its bytes, and changes them only through a mutable reference.
unsafe impl Send for Pages {}
// SAFETY: as above.
unsafe impl Sync for Pages {}

impl Pages {
    pub fn new(len: usize) -> Option<Self> {
        let layout = Self::layout(len)?;
        if len == 0 {
            return Some(Self::default());
        }
        // SAFETY: the layout has a size.
        let at = NonNull::new(unsafe { alloc_zeroed(layout) })?;
        Some(Self { at, len })
    }

    fn layout(len: usize) -> Option<Layout> {
        Layout::from_size_align(len, align_of::<u128>()).ok()
    }

    pub fn bytes(&self) -> &[u8] {
        // SAFETY: the memory has as many bytes, and all of them have a value from the start.
        unsafe { std::slice::from_raw_parts(self.at.as_ptr(), self.len) }
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: as above.
        unsafe { std::slice::from_raw_parts_mut(self.at.as_ptr(), self.len) }
    }
}

impl Default for Pages {
    fn default() -> Self {
        Self { at: NonNull::<u128>::dangling().cast(), len: 0 }
    }
}

impl Drop for Pages {
    fn drop(&mut self) {
        if let Some(layout) = Self::layout(self.len).filter(|l| l.size() > 0) {
            // SAFETY: the memory was asked for with the same layout.
            unsafe { dealloc(self.at.as_ptr(), layout) };
        }
    }
}

/// The smallest range with all of two ranges. An empty one has no place.
pub(crate) fn hull(a: &Range<usize>, b: &Range<usize>) -> Range<usize> {
    match (a.is_empty(), b.is_empty()) {
        (true, _) => b.clone(),
        (_, true) => a.clone(),
        _ => a.start.min(b.start)..a.end.max(b.end),
    }
}

/// What is in a buffer.
#[derive(Default)]
pub struct Contents {
    pages: Store,
    /// Changes with the bytes.
    pub version: u64,
    /// Bytes that the back end does not have yet.
    dirty: Range<usize>,
    /// A shader has written into the copy of the back end, so these bytes are old.
    pub stale: bool,
}

impl Contents {
    pub fn bytes(&self) -> &[u8] {
        self.pages.bytes()
    }

    pub fn len(&self) -> usize {
        self.pages.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The bytes to change. `range` says which ones will be other ones.
    pub fn change(&mut self, range: Range<usize>) -> &mut [u8] {
        self.version += 1;
        self.dirty = hull(&self.dirty, &range);
        self.pages.bytes_mut()
    }

    /// How many bytes [`Self::take_dirty`] gives.
    pub fn count_dirty(&self) -> usize {
        self.dirty.len()
    }

    /// The bytes that changed since the last call.
    pub fn take_dirty(&mut self) -> Range<usize> {
        std::mem::take(&mut self.dirty)
    }

    /// Bytes that came from the back end, which has them already.
    pub fn refresh(&mut self, bytes: &[u8]) {
        let len = bytes.len().min(self.len());
        self.pages.bytes_mut()[..len].copy_from_slice(&bytes[..len]);
        self.version += 1;
        self.stale = false;
    }
}

/// A buffer object. Several contexts can share it.
#[derive(Default)]
pub struct Buffer {
    contents: RwLock<Contents>,
    /// What the back end keeps for it.
    side: OnceLock<Box<dyn Any + Send + Sync>>,
    /// Tells buffers apart.
    number: OnceLock<u64>,
}

static NUMBERS: AtomicU64 = AtomicU64::new(1);

impl Buffer {
    /// A number that no other buffer has.
    pub fn number(&self) -> u64 {
        *self.number.get_or_init(|| NUMBERS.fetch_add(1, Ordering::Relaxed))
    }

    /// Gives the buffer new bytes, all of them zero. False when there is no memory.
    pub fn allocate(&self, len: usize) -> bool {
        let Some(pages) = Store::new(len) else { return false };
        let mut own = self.contents.write();
        let version = own.version + 1;
        *own = Contents { pages, version, dirty: 0..len, stale: false };
        true
    }

    pub fn read(&self) -> RwLockReadGuard<'_, Contents> {
        let own = self.contents.read();
        if own.pages.is_open() {
            return own;
        }
        drop(own);
        RwLockWriteGuard::downgrade(self.write())
    }

    pub fn write(&self) -> RwLockWriteGuard<'_, Contents> {
        let mut own = self.contents.write();
        own.pages.open();
        own
    }

    /// Packs the bytes until somebody needs them. Nobody may have their address.
    pub fn rest(&self) {
        if let Some(mut own) = self.contents.try_write() {
            own.pages.pack();
        }
    }

    /// What the back end keeps, which it makes when it first asks.
    pub fn side<T: Any + Send + Sync>(&self, make: impl FnOnce() -> T) -> Option<&T> {
        self.side.get_or_init(|| Box::new(make())).downcast_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_are_collected() {
        let buffer = Buffer::default();
        assert!(buffer.allocate(20));
        let mut own = buffer.write();
        assert_eq!((own.take_dirty(), own.take_dirty()), (0..20, 0..0));
        own.change(4..6)[4] = 7;
        own.change(1..2);
        assert_eq!((own.take_dirty(), own.bytes()[4]), (1..6, 7));
        assert_eq!(own.bytes().as_ptr() as usize % 16, 0);
        drop(own);
        assert!(!buffer.allocate(usize::MAX / 2));
        assert_eq!(buffer.read().len(), 20);
        assert!(buffer.allocate(1 << 16));
        buffer.write().change(0..1 << 16)[1 << 15] = 9;
        buffer.rest();
        assert!(!buffer.contents.read().pages.is_open());
        assert_eq!((buffer.read().bytes()[1 << 15], buffer.read().len()), (9, 1 << 16));
    }
}
