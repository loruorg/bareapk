//! The one address range that holds class data and objects, so that 32 bits name any of them.

use std::fs::File;
use std::io;
use std::sync::Mutex;

use super::range::{Access, Range};
use super::sys;
use crate::class::at::Tables;

/// Class data starts here. Lower offsets are never mapped, so a null reference that slips through faults.
pub const META_START: u32 = 0x0010_0000;
/// Objects start here. Small integers, resource numbers and opaque colours lie outside of the range of objects.
pub const HEAP_START: u32 = 0x1000_0000;
/// The heap cannot grow past this offset.
pub const HEAP_LIMIT: u32 = 0x3c00_0000;
/// The tables of loaders and DEX files, which are different in each session.
pub const SESSION_START: u32 = 0x3d00_0000;
/// DEX files lie between here and [`CODE_START`].
pub const FILES_START: u32 = 0x4000_0000;
/// The part for files ends here in sessions with 32-bit guest code, which gets the rest of it.
const GUESTS_START: u32 = 0x8000_0000;
/// Machine code that was made ahead of time starts here.
pub const CODE_START: u32 = 0xe000_0000;
/// Machine code that this process makes starts here.
pub const CODE_RUN: u32 = 0xe400_0000;
/// All code lies within 128 MB, which is as far as a call of each processor reaches.
pub const CODE_END: u32 = 0xe800_0000;
/// The entry of all methods that have no machine code. It leads to the interpreter.
pub const LEAVE: u32 = CODE_RUN;
/// Words that machine code writes: first those of code that was made ahead of time, then those of code of this process.
pub const CELLS_START: u32 = 0xf000_0000;
pub const CELLS_RUN: u32 = 0xf080_0000;
pub const CELLS_END: u32 = 0xf100_0000;
/// All of what 32 bits can name is reserved, so a damaged reference faults and never reaches other memory. The range starts
/// at a multiple of its size, so everything in it finds the start from its own address.
const RESERVED: usize = 1 << 32;
/// Room behind the range for the last field of the last object.
const GUARD: usize = sys::PAGE;

pub struct Space {
    base: *mut u8,
    range: Range,
    /// Where the next file goes.
    files_next: Mutex<u32>,
    meta_next: Mutex<u32>,
    meta_ready: Mutex<u32>,
    /// Guest code with addresses of 32 bits lives in the range too.
    shared: bool,
}

// SAFETY: the pointer names a reservation that lives as long as the value. Users synchronize its contents.
unsafe impl Send for Space {}
// SAFETY: as above.
unsafe impl Sync for Space {}

impl Space {
    /// `shared` lets guest code with addresses of 32 bits have the part of the range from [`GUESTS_START`] on.
    pub fn new(shared: bool) -> io::Result<Space> {
        let range = reserve()?;
        let base = range.base();
        // Files go into the part between these two, each to a place of its own.
        range.open(0, FILES_START as usize)?;
        let rest = if shared { GUESTS_START } else { CODE_START } as usize;
        range.open(rest, RESERVED + GUARD - rest)?;
        // SAFETY: the range has the size and the place that the window needs, files stay below the part for guests, and `drop`
        // ends the use.
        if shared && let Err(e) = unsafe { bareapk_os::window::adopt(base.addr(), GUESTS_START as usize) } {
            return Err(io::Error::other(format!("a second runtime for 32-bit code in one program: {e}")));
        }
        // References between structures in the range are offsets, and become pointers again from this address.
        base.expose_provenance();
        let tables = size_of::<Tables>().next_multiple_of(sys::PAGE);
        // SAFETY: the part lies in the reservation, and nobody else uses it.
        unsafe { sys::commit(base.add(SESSION_START as usize), tables)? };
        Ok(Space {
            base,
            range,
            files_next: Mutex::new(FILES_START),
            meta_next: Mutex::new(META_START),
            meta_ready: Mutex::new(META_START),
            shared,
        })
    }

    /// What classes name by number.
    pub fn tables(&self) -> &'static Tables {
        // SAFETY: `new` has made the part usable, and it lives as long as everything that uses it.
        unsafe { &*self.at(SESSION_START).cast::<Tables>() }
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

    /// Takes a place for a file. What is taken is not given back, because classes can name it as long as the runtime lives.
    fn file_place(&self, len: usize) -> io::Result<u32> {
        let mut next = self.files_next.lock().unwrap_or_else(|e| e.into_inner());
        let place = *next;
        let end = (place as usize).checked_add(len.next_multiple_of(sys::PAGE));
        let limit = if self.shared { GUESTS_START } else { CODE_START };
        let Some(end) = end.filter(|e| *e <= limit as usize) else {
            let size = (limit - FILES_START) >> 20;
            return Err(io::Error::other(format!("the DEX files of this app need more than {size} MB")));
        };
        *next = end as u32;
        Ok(place)
    }

    /// Maps a part of a file that does not change while the runtime lives. Its pages are shared with all others who read it.
    pub fn add_file(&self, file: &File, offset: u64, len: usize) -> io::Result<&'static [u8]> {
        if len == 0 {
            return Ok(&[]);
        }
        let skip = (offset % sys::PAGE as u64) as usize;
        let place = self.file_place(skip + len)?;
        self.range.map_file(place as usize, file, offset - skip as u64, skip + len, Access::Read)?;
        // SAFETY: the mapping has this many bytes behind its start, and stays as long as the runtime.
        Ok(unsafe { std::slice::from_raw_parts(self.at(place).add(skip), len) })
    }

    /// Memory of its own for bytes that no file has as they are. `fill` writes them.
    pub fn add_bytes<E: From<io::Error>>(
        &self,
        len: usize,
        fill: impl FnOnce(&mut [u8]) -> Result<(), E>,
    ) -> Result<&'static [u8], E> {
        if len == 0 {
            return Ok(&[]);
        }
        let place = self.file_place(len)?;
        let whole = len.next_multiple_of(sys::PAGE);
        self.range.open(place as usize, whole)?;
        // SAFETY: the part is new, and belongs to this function until `fill` is done.
        let bytes: &'static mut [u8] = unsafe {
            sys::commit(self.at(place), whole)?;
            std::slice::from_raw_parts_mut(self.at(place), len)
        };
        fill(bytes)?;
        Ok(bytes)
    }

    /// Moves values to the memory for class data, where they stay.
    pub fn keep_all<T: Send + Sync + 'static>(&self, values: Vec<T>) -> &'static [T] {
        if values.is_empty() {
            return &[];
        }
        const { assert!(align_of::<T>() <= 8 && !std::mem::needs_drop::<T>()) };
        let p = self.alloc_meta(size_of::<T>() * values.len()).cast::<T>();
        // SAFETY: the memory is new, aligned to 8 and large enough. The values have nothing to drop.
        unsafe {
            std::ptr::copy_nonoverlapping(values.as_ptr(), p, values.len());
            std::slice::from_raw_parts(p, values.len())
        }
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
        if self.shared {
            bareapk_os::window::leave(self.base.addr());
        }
    }
}

/// The whole range, with a part that can hold code of this process.
fn reserve() -> io::Result<Range> {
    #[cfg(target_vendor = "apple")]
    {
        // The system gives such memory only when it is new, and not at a fixed place. So the range gets a hole, and the memory
        // for code goes there. Another thread can take the hole first, and then a new range has to be made.
        const TRIES: usize = 16;
        let len = (CODE_END - CODE_RUN) as usize;
        for _ in 0..TRIES {
            let base = sys::reserve_aligned(RESERVED + GUARD, RESERVED)?;
            // SAFETY: the hole lies in the range that was reserved in the line above, and nobody uses it yet.
            if unsafe { sys::replace_with_code(base.add(CODE_RUN as usize), len) } {
                // SAFETY: the reservation is new, and the hole in it is full again.
                return Ok(unsafe { Range::from_reservation(base, RESERVED + GUARD) });
            }
            // SAFETY: as above. What another thread has put into the hole stays.
            unsafe {
                sys::release(base, CODE_RUN as usize);
                sys::release(base.add(CODE_END as usize), RESERVED + GUARD - CODE_END as usize);
            }
        }
        Err(io::Error::other("other threads took the addresses for code"))
    }
    #[cfg(all(unix, not(target_vendor = "apple")))]
    {
        let base = sys::reserve_aligned(RESERVED + GUARD, RESERVED)?;
        // SAFETY: the reservation is new, and nobody else has it.
        Ok(unsafe { Range::from_reservation(base, RESERVED + GUARD) })
    }
    #[cfg(windows)]
    Range::new(RESERVED + GUARD, RESERVED)
}
