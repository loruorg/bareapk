//! The one address range that holds class data and objects, so that 32 bits name any of them.

use std::io;
use std::sync::Mutex;

use super::sys;

/// Class data starts here. Lower offsets are never mapped, so a null reference that slips through faults.
pub const META_START: u32 = 0x0010_0000;
/// Objects start here. Small integers, resource numbers and opaque colours lie outside of the range of objects.
pub const HEAP_START: u32 = 0x1000_0000;
/// The heap cannot grow past this offset.
pub const HEAP_LIMIT: u32 = 0x3c00_0000;
/// All of what 32 bits can name is reserved, so a damaged reference faults and never reaches other memory. The range starts
/// at a multiple of its size, so everything in it finds the start from its own address.
const RESERVED: usize = 1 << 32;
/// Room behind the range for the last field of the last object.
const GUARD: usize = sys::PAGE;

pub struct Space {
    base: *mut u8,
    meta_next: Mutex<u32>,
    meta_ready: Mutex<u32>,
}

// SAFETY: the pointer names a reservation that lives as long as the value. Users synchronize its contents.
unsafe impl Send for Space {}
// SAFETY: as above.
unsafe impl Sync for Space {}

impl Space {
    pub fn new() -> io::Result<Space> {
        let base = sys::reserve_aligned(RESERVED + GUARD, RESERVED)?;
        // References between structures in the range are offsets, and become pointers again from this address.
        base.expose_provenance();
        Ok(Space { base, meta_next: Mutex::new(META_START), meta_ready: Mutex::new(META_START) })
    }

    #[inline(always)]
    pub fn base(&self) -> *mut u8 {
        self.base
    }

    /// The address of an offset.
    #[inline(always)]
    pub fn at(&self, offset: u32) -> *mut u8 {
        self.base.wrapping_add(offset as usize)
    }

    /// The offset of an address in the range.
    pub fn offset_of<T>(&self, p: *const T) -> u32 {
        let offset = p as usize - self.base as usize;
        debug_assert!(offset < RESERVED);
        offset as u32
    }

    /// Makes a part of the object range usable.
    pub fn commit(&self, offset: u32, len: u32) -> io::Result<()> {
        // SAFETY: the callers pass whole pages of the object range.
        unsafe { sys::commit(self.at(offset), len as usize) }
    }

    /// Permanent zeroed memory for class data.
    pub fn alloc_meta(&self, size: usize) -> *mut u8 {
        let size = (size.next_multiple_of(8)) as u32;
        let mut next = self.meta_next.lock().unwrap_or_else(|e| e.into_inner());
        let start = *next;
        let end = start.checked_add(size).filter(|e| *e <= HEAP_START);
        let Some(end) = end else { panic!("the class data of this app needs more than 255 MB") };
        let mut ready = self.meta_ready.lock().unwrap_or_else(|e| e.into_inner());
        if end > *ready {
            let to = end.next_multiple_of(1 << 20);
            // SAFETY: the range lies between the part that is ready and the end of class data.
            if let Err(e) = unsafe { sys::commit(self.at(*ready), (to - *ready) as usize) } {
                panic!("no memory for class data: {e}");
            }
            *ready = to;
        }
        *next = end;
        self.at(start)
    }
}

impl Drop for Space {
    fn drop(&mut self) {
        // SAFETY: the runtime that owns the space is gone, and with it all references.
        unsafe { sys::release(self.base, RESERVED + GUARD) }
    }
}
