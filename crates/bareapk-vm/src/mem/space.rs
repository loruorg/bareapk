//! The one address range that holds class data and objects, so that 32 bits name any of them.

use std::collections::HashSet;
use std::fs::File;
use std::io;
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering::Acquire, Ordering::Release};
use std::sync::{Mutex, MutexGuard, OnceLock};

use bareapk_mem::Mapped;

use super::range::{Access, Range};
use super::sys;
use crate::class::at::Tables;
use crate::class::{Class, METHOD_SIZE};
use crate::image::format::{self, ALIGN, ImageFile, Kind, Section};
use crate::registry::NativeCode;

/// Class data starts here. Lower offsets are never mapped, so a null reference that slips through faults.
pub const META_START: u32 = 0x0010_0000;
/// Objects start here. Small integers, resource numbers and opaque colours lie outside of the range of objects.
pub const HEAP_START: u32 = 0x1000_0000;
/// The heap cannot grow past this offset.
pub const HEAP_LIMIT: u32 = 0x3c00_0000;
/// Objects of the image of an app lie between here and the end of the heap. All others lie in front.
pub const APP_OBJECTS: u32 = 0x3b00_0000;
/// The [cards](super::cards): a byte for each part of the range with this many bytes as a power of two, from its start to the
/// end of the heap.
pub const CARDS_START: u32 = HEAP_LIMIT;
pub const CARD_SHIFT: u32 = 9;
const _: () = assert!(CARDS_START + (HEAP_LIMIT >> CARD_SHIFT) <= MARKS_START[1]);
const _: () = assert!(MARKS_START[1] + BITS_LEN <= LINES_START[0]);
/// Two tables with a bit for each line of the heap, for the collector too.
pub const LINES_START: [u32; 2] = [0x3cd0_0000, 0x3ce0_0000];
pub const LINES_LEN: u32 = (HEAP_LIMIT - HEAP_START) / super::heap::LINE / 8;
const _: () = assert!(LINES_START[1] + LINES_LEN <= SESSION_START && LINES_LEN <= 0x10_0000);
/// The tables of loaders and DEX files, which are different in each session.
pub const SESSION_START: u32 = 0x3d00_0000;
/// Words with the addresses of native code, which methods name by their offset.
const NATIVES_START: u32 = 0x3d10_0000;
const NATIVES_END: u32 = HEAT_START;
/// How often methods were called: 4 bytes for each [`METHOD_SIZE`] bytes of class data.
pub const HEAT_START: u32 = 0x3d40_0000;
/// A bit for each 8 bytes of the heap: those that say where objects start, and two tables with marks of the collector.
pub const STARTS_START: u32 = 0x3e40_0000;
pub const MARKS_START: [u32; 2] = [STARTS_START + BITS_LEN, 0x3c20_0000];
pub const BITS_LEN: u32 = (HEAP_LIMIT - HEAP_START) / 64;
const _: () = assert!(HEAT_START + (HEAP_START - META_START) / METHOD_SIZE * 4 <= STARTS_START);
const _: () = assert!(MARKS_START[0] + BITS_LEN <= FILES_START);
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
    /// Class data of the start image ends here.
    image_end: u32,
    /// Classes go to a part of their own, away from their methods and fields, while the image of an app is made. A session
    /// writes to each class that it starts, and to few methods.
    heads: Mutex<Option<Grown>>,
    /// What has a fixed place, while the image of an app is made.
    pub(crate) fixed: OnceLock<Fixed>,
    /// Mapped files that nobody writes to: start and length.
    mapped: Mutex<Vec<(usize, usize)>>,
    /// Images with a lock that tells makers to leave them.
    held: Mutex<Vec<File>>,
    /// Parts whose pages can come from another thread, and how many of them are in its hands.
    areas: Mutex<(Vec<Area>, usize)>,
    /// The parts of start images.
    images: Mutex<Vec<Mapped>>,
    /// Counts what changes the list of usable parts.
    changes: AtomicU32,
    /// That list, and the count when it was made. To ask the system for it takes longer than to pack a small app.
    usable: Mutex<(u32, Vec<(usize, usize)>)>,
}

/// A part of the range that has pages before somebody asks for them.
#[derive(Clone, Copy, Debug)]
pub struct Area {
    pub start: u32,
    pub length: u32,
    pub of: Source,
}

/// Where the pages come from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    /// The start image or its machine code.
    StartImage,
    /// The same of an app.
    AppImage,
    Dex,
    /// They are zeros, in a table of which each start uses the same places.
    Memory,
}

/// A part of the range that becomes usable step by step.
struct Grown {
    next: u32,
    ready: u32,
    /// It never goes past this place.
    limit: u32,
}

impl Grown {
    fn between(start: u32, limit: u32) -> Grown {
        Grown { next: start, ready: start, limit }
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
                open_between(&range, free, s.place)?;
                free = (s.place + s.length).next_multiple_of(ALIGN);
            }
        }
        open_between(&range, free, FILES_START)?;
        // The window of a guest has closed memory behind it already.
        let (rest, end) = if shared { (GUESTS_START, RESERVED) } else { (CODE_START, RESERVED + GUARD) };
        // The files with machine code go between the two parts.
        if rest < CODE_START {
            range.open(rest as usize, (CODE_START - rest) as usize)?;
        }
        range.open(CODE_RUN as usize, end - CODE_RUN as usize)?;
        let name = |start: u32, end: u32, name| {
            bareapk_mem::name_range(base.wrapping_add(start as usize), (end - start) as usize, name);
        };
        name(META_START, HEAP_START, "data of classes");
        name(HEAP_START, HEAP_LIMIT, "Java heap");
        name(SESSION_START, FILES_START, "tables of the runtime");
        name(FILES_START, rest, "tables of DEX files");
        name(CODE_RUN, CODE_END, "machine code of Java methods");
        name(CELLS_START, CELLS_END, "cells of machine code");
        // References between structures in the range are offsets, and become pointers again from this address.
        base.expose_provenance();
        let tables = size_of::<Tables>().next_multiple_of(sys::PAGE);
        // SAFETY: the part lies in the reservation, and nobody else uses it.
        unsafe { sys::commit(base.add(SESSION_START as usize), tables)? };
        let space = Space {
            base,
            range,
            files_next: Mutex::new(FILES_START),
            meta: Mutex::new(Grown::between(META_START, HEAP_START)),
            natives: Mutex::new(Grown::between(NATIVES_START, NATIVES_END)),
            image_end: image
                .and_then(|i| i.head.section(Kind::Classes))
                .map_or(META_START, |c| c.place + c.length),
            heads: Mutex::default(),
            fixed: OnceLock::new(),
            shared,
            mapped: Mutex::default(),
            held: Mutex::default(),
            areas: Mutex::default(),
            images: Mutex::new(image.map(|i| mapped(base, i)).into_iter().collect()),
            changes: AtomicU32::new(1),
            usable: Mutex::default(),
        };
        sections.iter().for_each(|s| space.note_area(s.place, s.length, Source::StartImage));
        space.note_area(SESSION_START, tables as u32, Source::Memory);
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
        *self.meta.lock().unwrap_or_else(|e| e.into_inner()) =
            Grown { next: start, ready, limit: HEAP_START };
        Ok(())
    }

    /// Lets class data go to two parts between the files from now on: the classes to the first one, and the rest to the second
    /// one, which lies behind it.
    pub fn put_classes_at(&self, start: u32, heads: u32, rest: u32) -> io::Result<()> {
        if self.files_end() > start || !self.skip_files_to(start + heads + rest) {
            return Err(io::Error::other("the place for class data is not free"));
        }
        self.range.open(start as usize, (heads + rest) as usize)?;
        self.note_change();
        *self.heads.lock().unwrap_or_else(|e| e.into_inner()) = Some(Grown::between(start, start + heads));
        *self.meta.lock().unwrap_or_else(|e| e.into_inner()) =
            Grown::between(start + heads, start + heads + rest);
        Ok(())
    }

    /// The end of the part for classes, if they have one.
    pub fn heads_end(&self) -> Option<u32> {
        self.heads.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|h| h.next)
    }

    /// Makes the part for the objects of an app usable.
    pub fn open_app_objects(&self) -> io::Result<()> {
        self.range.open(APP_OBJECTS as usize, (HEAP_LIMIT - APP_OBJECTS) as usize)?;
        self.commit(APP_OBJECTS, HEAP_LIMIT - APP_OBJECTS)
    }

    /// Maps the sections of a file behind everything that the session has so far, and its objects to their part of the heap.
    /// Writes to them stay in this process.
    pub fn add_sections(&self, image: &ImageFile) -> io::Result<()> {
        let (free, limit) = (self.files_end(), self.files_limit());
        let fits = |s: &format::Section| {
            let (from, to) = if s.kind == Kind::Heap { (APP_OBJECTS, HEAP_LIMIT) } else { (free, limit) };
            s.place >= from && s.length <= to - from && s.place + s.length <= to
        };
        if !image.head.sections.iter().all(fits) {
            return Err(io::Error::other("the place of a section is not free"));
        }
        for s in &image.head.sections {
            self.range.map_file(s.place as usize, &image.file, s.offset, s.length as usize, Access::Copy)?;
        }
        self.images().push(mapped(self.base, image));
        self.note_change();
        Ok(())
    }

    /// Notes a part for [`new_areas`](Self::new_areas).
    pub fn note_area(&self, start: u32, length: u32, of: Source) {
        let area = Area { start, length, of };
        self.areas.lock().unwrap_or_else(|e| e.into_inner()).0.push(area);
    }

    /// The parts that came since the last call.
    pub fn new_areas(&self) -> Vec<Area> {
        let mut noted = self.areas.lock().unwrap_or_else(|e| e.into_inner());
        let (areas, known) = &mut *noted;
        areas[std::mem::replace(known, areas.len())..].to_vec()
    }

    /// All parts.
    pub fn areas(&self) -> Vec<Area> {
        self.areas.lock().unwrap_or_else(|e| e.into_inner()).0.clone()
    }

    /// Keeps makers from removing the file of an image as long as this session uses it.
    pub fn hold(&self, file: File) {
        // A session works without the name of the file too, so nobody has to hear of an error.
        let _ = file.try_lock_shared();
        self.held.lock().unwrap_or_else(|e| e.into_inner()).push(file);
    }

    /// Puts the first `len` bytes of a file with machine code at a place that nobody uses. The rest is as for
    /// [`sys::map_code`]. The file is from [`sys::open_code`].
    pub fn map_code(
        &self,
        place: u32,
        file: &File,
        len: usize,
        signature: usize,
        copies: bool,
    ) -> io::Result<bool> {
        #[cfg(windows)]
        if self.range.has_views() {
            if !copies && self.range.map_file(place as usize, file, 0, len, Access::Run).is_ok() {
                return Ok(true);
            }
            // Some file systems have no files that run. Then the process gets a copy.
            self.range.open(place as usize, len)?;
        }
        // SAFETY: the place is a part of the range for code, and the caller says that it is free. Makers write a file with code
        // once, under a name that nobody opens.
        unsafe { sys::map_code(self.at(place), len, file, signature, copies) }
    }

    /// Makes room for the counters of methods in class data between the files.
    pub fn add_counters(&self, start: u32, len: u32) -> io::Result<()> {
        let counters = self.add_zeros((len / METHOD_SIZE * 4 + 4) as usize)?;
        self.tables().set_counters(start, self.offset_of(counters));
        Ok(())
    }

    /// Maps a part of a file so that its bytes start at a certain place, as [`add_file`](Self::add_file) did it in another
    /// session.
    pub fn place_file(&self, place: u32, file: &File, offset: u64, len: usize) -> io::Result<&'static [u8]> {
        let skip = (offset % sys::PAGE as u64) as u32;
        if place % sys::PAGE as u32 != skip || !self.skip_files_to(place - skip) {
            return Err(io::Error::other("the place of a file is not free"));
        }
        let bytes = self.add_file(file, offset, len)?;
        debug_assert_eq!(self.offset_of(bytes.as_ptr()), place);
        Ok(bytes)
    }

    /// New memory at a certain place, as [`add_zeros`](Self::add_zeros) gave it in another session.
    pub fn place_zeros(&self, place: u32, len: usize) -> io::Result<()> {
        if !self.skip_files_to(place) {
            return Err(io::Error::other("the place of the tables is not free"));
        }
        self.add_zeros(len).map(|_| ())
    }

    /// Class data of the start image ends here.
    pub fn image_end(&self) -> u32 {
        self.image_end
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

    /// Start and length of the memory that the runtime writes to, without code and without the memory of guests, in order.
    /// `packed` are pieces of it that nobody can use at the moment.
    pub fn usable_parts(&self, packed: &[(usize, usize)]) -> Vec<(usize, usize)> {
        let end = if self.shared { GUESTS_START } else { CODE_START };
        let changes = self.changes.load(Acquire);
        let mut usable = self.usable.lock().unwrap_or_else(|e| e.into_inner());
        if usable.0 != changes {
            // One question for both, because the answer lists all of the process.
            let len = (CELLS_END - META_START) as usize;
            let mut parts = bareapk_mem::writable_parts(self.at(META_START) as usize, len);
            let (end, cells) = (self.at(end) as usize, self.at(CELLS_START) as usize);
            parts.retain(|(start, _)| *start < end || *start >= cells);
            parts.extend(packed.iter().filter(|(start, _)| {
                (self.at(META_START) as usize..self.at(CELLS_END) as usize).contains(start)
            }));
            // A piece that came back is a mapping of its own. It is in both lists when it did so a moment ago.
            *usable = (changes, bareapk_mem::joined(parts));
        }
        usable.1.clone()
    }

    /// The start images, whose pages come back from their files.
    pub fn images(&self) -> MutexGuard<'_, Vec<Mapped>> {
        self.images.lock().unwrap_or_else(|e| e.into_inner())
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
        let done = unsafe { sys::commit_late(self.at(offset), len as usize) };
        self.note_table(offset, len);
        self.note_change();
        done
    }

    /// Makes a part of the object range usable.
    pub fn commit(&self, offset: u32, len: u32) -> io::Result<()> {
        // SAFETY: the callers pass whole pages of the object range.
        let done = unsafe { sys::commit(self.at(offset), len as usize) };
        self.note_table(offset, len);
        self.note_change();
        done
    }

    /// Notes a part of the tables behind the heap, such as cards and marks. Whoever brings pages ahead touches them, so this
    /// comes when they are usable.
    fn note_table(&self, offset: u32, len: u32) {
        if (HEAP_LIMIT..FILES_START).contains(&offset) {
            self.note_area(offset, len, Source::Memory);
        }
    }

    /// Says that other parts are usable now.
    pub(crate) fn note_change(&self) {
        self.changes.fetch_add(1, Release);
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
        self.note_change();
        self.note_mapped(self.at(place), skip + len);
        self.note_area(place, (skip + len) as u32, Source::Dex);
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
        self.note_change();
        Ok(self.at(place))
    }

    /// A word for the address of native code, which stays as long as the runtime. The result is the offset of the word.
    /// None if there are too many.
    pub fn add_native(&self, code: &'static NativeCode) -> Option<u32> {
        let mut part = self.natives.lock().unwrap_or_else(|e| e.into_inner());
        let at = part.next;
        if at == part.ready {
            let more = sys::PAGE as u32;
            if at + more > part.limit {
                return None;
            }
            // SAFETY: the pages lie in the part for these words, and nobody uses them yet.
            unsafe { sys::commit(self.at(at), more as usize).ok()? };
            self.note_change();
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

    /// The same for a class with its table of methods.
    pub fn alloc_head(&self, size: usize) -> *mut u8 {
        let mut heads = self.heads.lock().unwrap_or_else(|e| e.into_inner());
        match heads.as_mut() {
            Some(part) => self.alloc_in(part, size),
            None => {
                drop(heads);
                self.alloc_meta(size)
            }
        }
    }

    /// Permanent zeroed memory for class data.
    pub fn alloc_meta(&self, size: usize) -> *mut u8 {
        self.alloc_in(&mut self.meta.lock().unwrap_or_else(|e| e.into_inner()), size)
    }

    fn alloc_in(&self, part: &mut Grown, size: usize) -> *mut u8 {
        let size = (size.next_multiple_of(8)) as u32;
        let start = part.next;
        let end = start.checked_add(size).filter(|e| *e <= part.limit);
        let Some(end) = end else { panic!("the class data of this app needs more than 255 MB") };
        if end > part.ready {
            let to = end.next_multiple_of(META_STEP);
            let heat = |at: u32| HEAT_START + (at - META_START) / METHOD_SIZE * 4;
            // SAFETY: the pages lie between the part that is ready and the end of class data, and the others are those of the
            // counters for them.
            let done = unsafe {
                sys::commit(self.at(part.ready), (to - part.ready) as usize).and_then(|()| {
                    if part.ready >= HEAP_START {
                        // Methods of the maker of app classes never run.
                        return Ok(());
                    }
                    sys::commit(self.at(heat(part.ready)), (heat(to) - heat(part.ready)) as usize)
                })
            };
            if let Err(e) = done {
                panic!("no memory for class data: {e}");
            }
            self.note_change();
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

/// Where the sections of an image are.
fn mapped(base: *mut u8, image: &ImageFile) -> Mapped {
    let part = |s: &Section| (base as usize + s.place as usize, s.length as usize, s.offset);
    let parts = image.head.sections.iter().filter(|s| s.length > 0).map(part).collect();
    Mapped { file: image.file.try_clone().ok(), parts }
}

/// Opens a part of the range for memory, but not the place for the objects of an app. A file can go there later.
fn open_between(range: &Range, from: u32, to: u32) -> io::Result<()> {
    for (from, to) in [(from, to.min(APP_OBJECTS)), (from.max(HEAP_LIMIT), to)] {
        if from < to {
            range.open(from as usize, (to - from) as usize)?;
        }
    }
    Ok(())
}

/// What has the same place in each session, for the maker of the image of an app. Machine code may name only that.
pub(crate) struct Fixed {
    /// Classes of the app lie from here on.
    pub classes: u32,
    /// Small objects of the start image lie in front of this place.
    pub objects: u32,
    /// Classes of the start image that are initialized in it. A session starts others at other times.
    pub started: HashSet<u32>,
}

impl Space {
    /// True if a class has the same place in each session. That is certain while no image of an app is made.
    pub(crate) fn has_fixed_place(&self, class: &Class) -> bool {
        let Some(fixed) = self.fixed.get() else { return true };
        if class.id < self.image_end {
            return true;
        }
        let parents = class.parent().into_iter().chain(class.element()).chain(class.own_interfaces());
        // The `Class` object of a class with thousands of static fields is too large for the part of the image. It lies among
        // the other objects of this process, so each session makes the class itself.
        class.id >= fixed.classes
            && class.mirror.load(Acquire) >= APP_OBJECTS
            && class.is_of_app_image()
            && parents.into_iter().all(|c| self.has_fixed_place(c))
    }

    /// True if a class is in the start image, or will be in the image of the app that this process makes.
    pub(crate) fn is_in_image(&self, class: &Class) -> bool {
        class.id < self.image_end || self.fixed.get().is_some() && self.has_fixed_place(class)
    }

    /// The same for an object that stays as long as the runtime. False if no image of an app is made.
    pub(crate) fn is_object_in_image(&self, object: u32) -> bool {
        self.fixed.get().is_some_and(|f| object < f.objects || object >= APP_OBJECTS)
    }

    /// True if the maker of the image of an app has found the class initialized in the start image.
    pub(crate) fn is_started_in_image(&self, class: &Class) -> bool {
        self.fixed.get().is_some_and(|f| f.started.contains(&class.id))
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
