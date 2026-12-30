//! The one address range that holds class data and objects, so that 32 bits name any of them.

use std::fs::File;
use std::io;
use std::sync::Mutex;
use std::sync::atomic::{AtomicPtr, Ordering::Release};

use bareapk_mem::Mapped;

use super::range::{Access, Range};
use super::sys;
use crate::class::METHOD_SIZE;
use crate::class::at::Tables;
use crate::image::format::{ALIGN, ImageFile, Kind, Section};
use crate::registry::NativeCode;

/// Class data starts here. Lower offsets are never mapped, so a null reference that slips through faults.
pub const META_START: u32 = 0x0010_0000;
/// Objects start here. Small integers, resource numbers and opaque colours lie outside of the range of objects.
pub const HEAP_START: u32 = 0x1000_0000;
/// The heap cannot grow past this offset.
pub const HEAP_LIMIT: u32 = 0x3c00_0000;
/// The tables of loaders and DEX files, which are different in each session.
pub const SESSION_START: u32 = 0x3d00_0000;
/// Words with the addresses of native code, which methods name by their offset.
const NATIVES_START: u32 = 0x3d10_0000;
const NATIVES_END: u32 = HEAT_START;
/// How often methods were called: 4 bytes for each [`METHOD_SIZE`] bytes of class data.
pub const HEAT_START: u32 = 0x3d40_0000;
/// A bit for each 8 bytes of the heap: first those that say where objects start, then the marks of the collector.
pub const STARTS_START: u32 = 0x3e40_0000;
pub const MARKS_START: u32 = STARTS_START + BITS_LEN;
pub const BITS_LEN: u32 = (HEAP_LIMIT - HEAP_START) / 64;
const _: () = assert!(HEAT_START + (HEAP_START - META_START) / METHOD_SIZE * 4 <= STARTS_START);
const _: () = assert!(MARKS_START + BITS_LEN <= FILES_START);
/// DEX files and their tables lie between here and [`CODE_START`].
pub const FILES_START: u32 = 0x4000_0000;
/// The part for files ends here in sessions with 32-bit guest code, which gets the rest of it.
const GUESTS_START: u32 = 0x8000_0000;
/// Machine code that was made ahead of time starts here: first that of the platform, then that of the app.
pub const CODE_START: u32 = 0xe000_0000;
pub const CODE_APP: u32 = 0xe200_0000;
/// Machine code that this process makes starts here.
pub const CODE_RUN: u32 = 0xe400_0000;
/// All code lies within 128 MB, which is as far as a call of each processor reaches.
pub const CODE_END: u32 = 0xe800_0000;
/// The entry of all methods that have no machine code. It leads to the interpreter.
pub const LEAVE: u32 = CODE_RUN;
/// Words that machine code writes: first those of code that was made ahead of time, then those of code of this process.
pub const CELLS_START: u32 = 0xf000_0000;
pub const CELLS_APP: u32 = 0xf040_0000;
pub const CELLS_RUN: u32 = 0xf080_0000;
pub const CELLS_END: u32 = 0xf100_0000;
/// All of what 32 bits can name is reserved, so a damaged reference faults and never reaches other memory. The range starts
/// at a multiple of its size, so everything in it finds the start from its own address.
const RESERVED: usize = 1 << 32;
/// Class data becomes usable in such steps, so that the counters for one fill whole pages.
const META_STEP: u32 = 1 << 20;
const _: () = assert!((META_STEP / METHOD_SIZE * 4).is_multiple_of(sys::PAGE as u32));
/// Bytes of the number in front of the methods of a class.
pub const COUNT_SIZE: usize = 8;
/// Room behind the range for the last field of the last object.
const GUARD: usize = sys::PAGE;

pub struct Space {
    base: *mut u8,
    range: Range,
    /// Where the next file goes.
    files_next: Mutex<u32>,
    meta: Mutex<Grown>,
    natives: Mutex<Grown>,
    /// Guest code with addresses of 32 bits lives in the range too.
    shared: bool,
    /// Mapped files that nobody writes to: start and length.
    mapped: Mutex<Vec<(usize, usize)>>,
    /// The parts of a start image.
    image: Option<Mapped>,
}

/// A part of the range that becomes usable step by step.
struct Grown {
    next: u32,
    ready: u32,
}

impl Grown {
    fn at(start: u32) -> Mutex<Grown> {
        Mutex::new(Grown { next: start, ready: start })
    }
}

// SAFETY: the pointer names a reservation that lives as long as the value. Users synchronize its contents.
unsafe impl Send for Space {}
// SAFETY: as above.
unsafe impl Sync for Space {}

impl Space {
    /// `shared` lets guest code with addresses of 32 bits have the part of the range from [`GUESTS_START`] on.
    pub fn new(shared: bool) -> io::Result<Space> {
        Space::with_image(shared, None)
    }

    /// The range with the sections of a start image at their places. Writes to them stay in this process.
    pub fn with_image(shared: bool, image: Option<&ImageFile>) -> io::Result<Space> {
        let range = if shared { shared_range()? } else { reserve()? };
        let base = range.base();
        let mut sections = image.map_or(Vec::new(), |i| i.head.sections.clone());
        sections.retain(|s| s.length > 0);
        sections.sort_by_key(|s| s.place);
        let mut free = 0;
        for s in &sections {
            let file = &image.expect("only an image has sections").file;
            range.map_file(s.place as usize, file, s.offset, s.length as usize, Access::Copy)?;
            // Files go behind this place, each to a place of its own. In front of it everything else is memory.
            if s.place < FILES_START {
                if s.place > free {
                    range.open(free as usize, (s.place - free) as usize)?;
                }
                free = (s.place + s.length).next_multiple_of(ALIGN);
            }
        }
        if free < FILES_START {
            range.open(free as usize, (FILES_START - free) as usize)?;
        }
        // The window of a guest has closed memory behind it already.
        let (rest, end) = if shared { (GUESTS_START, RESERVED) } else { (CODE_START, RESERVED + GUARD) };
        range.open(rest as usize, end - rest as usize)?;
        let name = |start: u32, end: u32, name| {
            bareapk_mem::name_range(base.wrapping_add(start as usize), (end - start) as usize, name);
        };
        name(META_START, HEAP_START, "data of classes");
        name(HEAP_START, HEAP_LIMIT, "Java heap");
        name(SESSION_START, FILES_START, "tables of the runtime");
        name(FILES_START, rest, "tables of DEX files");
        name(CODE_RUN, CODE_END, "machine code of Java methods");
        // References between structures in the range are offsets, and become pointers again from this address.
        base.expose_provenance();
        let tables = size_of::<Tables>().next_multiple_of(sys::PAGE);
        // SAFETY: the part lies in the reservation, and nobody else uses it.
        unsafe { sys::commit(base.add(SESSION_START as usize), tables)? };
        let space = Space {
            base,
            range,
            files_next: Mutex::new(FILES_START),
            meta: Grown::at(META_START),
            natives: Grown::at(NATIVES_START),
            shared,
            mapped: Mutex::default(),
            image: image.and_then(|image| {
                let part = |s: &Section| (base as usize + s.place as usize, s.length as usize, s.offset);
                Some(Mapped { file: image.file.try_clone().ok()?, parts: sections.iter().map(part).collect() })
            }),
        };
        if let Some(classes) = image.and_then(|i| i.head.section(Kind::Classes)) {
            space.continue_meta(classes.place + classes.length)?;
        }
        Ok(space)
    }

    /// Puts new class data behind that of an image, on pages of its own.
    fn continue_meta(&self, end: u32) -> io::Result<()> {
        let (start, ready) = (end.next_multiple_of(ALIGN), end.next_multiple_of(META_STEP));
        if ready > HEAP_START {
            return Err(io::Error::other("the class data of the start image is too long"));
        }
        if ready > start {
            self.commit(start, ready - start)?;
        }
        self.commit(HEAT_START, (ready - META_START) / METHOD_SIZE * 4)?;
        *self.meta.lock().unwrap_or_else(|e| e.into_inner()) = Grown { next: start, ready };
        Ok(())
    }

    /// How far class data goes.
    pub fn meta_end(&self) -> u32 {
        self.meta.lock().unwrap_or_else(|e| e.into_inner()).next
    }

    /// How far files and their tables go.
    pub fn files_end(&self) -> u32 {
        *self.files_next.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Leaves out a part that the image has. False if something lies there already.
    pub fn skip_files_to(&self, end: u32) -> bool {
        let mut next = self.files_next.lock().unwrap_or_else(|e| e.into_inner());
        let fits = *next <= end && end.is_multiple_of(ALIGN) && end <= self.files_limit();
        if fits {
            *next = end;
        }
        fits
    }

    /// Bytes of the range. Only for the maker of an image, while nobody writes there.
    pub fn bytes(&self, from: u32, to: u32) -> &[u8] {
        // SAFETY: the maker passes parts that are usable, and no other thread is there.
        unsafe { std::slice::from_raw_parts(self.at(from), (to - from) as usize) }
    }

    /// Start and length of the memory that the runtime writes to, without code and without the memory of guests.
    pub fn usable_parts(&self) -> Vec<(usize, usize)> {
        let end = if self.shared { GUESTS_START } else { CODE_START };
        bareapk_mem::writable_parts(self.at(META_START) as usize, (end - META_START) as usize)
    }

    /// The start image, whose pages come back from the file.
    pub fn image(&self) -> Option<&Mapped> {
        self.image.as_ref()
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

    /// Changes the code of a word that [`add_native`](Self::add_native) has made.
    pub fn set_native(&self, at: u32, code: &'static NativeCode) {
        debug_assert!((NATIVES_START..NATIVES_END).contains(&at));
        // SAFETY: the word is usable and aligned.
        unsafe { AtomicPtr::from_ptr(self.at(at).cast::<*mut NativeCode>()) }
            .store(std::ptr::from_ref(code).cast_mut(), Release);
    }

    /// How many words for native code there are.
    pub fn natives(&self) -> u32 {
        (self.natives.lock().unwrap_or_else(|e| e.into_inner()).next - NATIVES_START)
            / size_of::<usize>() as u32
    }

    /// Like [`commit`](Self::commit), for a table of which most pages stay unused.
    pub fn commit_late(&self, offset: u32, len: u32) -> io::Result<()> {
        // SAFETY: as in `commit`.
        unsafe { sys::commit_late(self.at(offset), len as usize) }
    }

    /// Makes a part of the object range usable.
    pub fn commit(&self, offset: u32, len: u32) -> io::Result<()> {
        // SAFETY: the callers pass whole pages of the object range.
        unsafe { sys::commit(self.at(offset), len as usize) }
    }

    fn files_limit(&self) -> u32 {
        if self.shared { GUESTS_START } else { CODE_START }
    }

    /// Takes a place for a file. What is taken is not given back, because classes can name it as long as the runtime lives.
    fn file_place(&self, len: usize) -> io::Result<u32> {
        let mut next = self.files_next.lock().unwrap_or_else(|e| e.into_inner());
        let place = *next;
        let end = (place as usize).checked_add(len.next_multiple_of(sys::PAGE));
        let limit = self.files_limit();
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
        self.note_mapped(self.at(place), skip + len);
        // SAFETY: the mapping has this many bytes behind its start, and stays as long as the runtime.
        Ok(unsafe { std::slice::from_raw_parts(self.at(place).add(skip), len) })
    }

    /// Notes pages of a file that nobody writes to. They can leave the session while it rests.
    pub fn note_mapped(&self, start: *const u8, len: usize) {
        bareapk_mem::note_file_pages(start, len);
        self.mapped.lock().unwrap_or_else(|e| e.into_inner()).push((start.addr(), len));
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
        let place = self.add_zeros(len)?;
        // SAFETY: the part is new, and belongs to this function until `fill` is done.
        let bytes: &'static mut [u8] = unsafe { std::slice::from_raw_parts_mut(place, len) };
        fill(bytes)?;
        Ok(bytes)
    }

    /// New memory between the files. Pages that nobody writes cost nothing.
    pub fn add_zeros(&self, len: usize) -> io::Result<*mut u8> {
        let place = self.file_place(len)?;
        let whole = len.next_multiple_of(sys::PAGE);
        self.range.open(place as usize, whole)?;
        // SAFETY: the part was free, and nobody else has it now.
        unsafe { sys::commit(self.at(place), whole)? };
        Ok(self.at(place))
    }

    /// A word for the address of native code, which stays as long as the runtime. The result is the offset of the word.
    /// None if there are too many.
    pub fn add_native(&self, code: &'static NativeCode) -> Option<u32> {
        let mut part = self.natives.lock().unwrap_or_else(|e| e.into_inner());
        let at = part.next;
        if at == part.ready {
            let more = sys::PAGE as u32;
            if at + more > NATIVES_END {
                return None;
            }
            // SAFETY: the pages lie in the part for these words, and nobody uses them yet.
            unsafe { sys::commit(self.at(at), more as usize).ok()? };
            part.ready += more;
        }
        self.set_native(at, code);
        part.next += size_of::<usize>() as u32;
        Some(at)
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

    /// The same with the number of the values in the first of the eight bytes in front of them. Some apps read the methods of
    /// a class in this form.
    pub fn keep_counted<T: Send + Sync + 'static>(&self, values: Vec<T>) -> &'static [T] {
        if values.is_empty() {
            return &[];
        }
        const { assert!(align_of::<T>() <= 8 && !std::mem::needs_drop::<T>()) };
        let count = self.alloc_meta(COUNT_SIZE + size_of::<T>() * values.len());
        // SAFETY: the memory is new, aligned to 8 and large enough. The values have nothing to drop.
        unsafe {
            count.cast::<u32>().write(values.len() as u32);
            let p = count.add(COUNT_SIZE).cast::<T>();
            std::ptr::copy_nonoverlapping(values.as_ptr(), p, values.len());
            std::slice::from_raw_parts(p, values.len())
        }
    }

    /// Permanent zeroed memory for class data.
    pub fn alloc_meta(&self, size: usize) -> *mut u8 {
        let size = (size.next_multiple_of(8)) as u32;
        let mut part = self.meta.lock().unwrap_or_else(|e| e.into_inner());
        let start = part.next;
        let end = start.checked_add(size).filter(|e| *e <= HEAP_START);
        let Some(end) = end else { panic!("the class data of this app needs more than 255 MB") };
        if end > part.ready {
            let to = end.next_multiple_of(META_STEP);
            let heat = |at: u32| HEAT_START + (at - META_START) / METHOD_SIZE * 4;
            // SAFETY: the pages lie between the part that is ready and the end of class data, and the others are those of the
            // counters for them.
            let done = unsafe {
                sys::commit(self.at(part.ready), (to - part.ready) as usize).and_then(|()| {
                    sys::commit(self.at(heat(part.ready)), (heat(to) - heat(part.ready)) as usize)
                })
            };
            if let Err(e) = done {
                panic!("no memory for class data: {e}");
            }
            part.ready = to;
        }
        part.next = end;
        self.at(start)
    }
}

impl Drop for Space {
    fn drop(&mut self) {
        for (start, len) in self.mapped.get_mut().unwrap_or_else(|e| e.into_inner()).drain(..) {
            bareapk_mem::forget_file_pages(start as *const u8, len);
        }
        bareapk_mem::forget_range(self.base, RESERVED);
    }
}

/// The window of a guest with addresses of 32 bits, whose ends are for the runtime.
fn shared_range() -> io::Result<Range> {
    let range = Range::ends_of_window(GUESTS_START as usize)
        .map_err(|e| io::Error::other(format!("a second runtime with 32-bit code: {e}")))?;
    #[cfg(target_vendor = "apple")]
    // SAFETY: the part belongs to the runtime, and nobody uses it yet.
    if !unsafe { sys::replace_with_code(range.base().add(CODE_RUN as usize), (CODE_END - CODE_RUN) as usize) }
    {
        return Err(io::Error::other("another thread took the addresses for code"));
    }
    Ok(range)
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
