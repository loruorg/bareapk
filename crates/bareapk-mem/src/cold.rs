//! Memory of a session that does nothing. Its changed pages are packed in pieces. Afterwards a piece comes back when somebody
//! touches it, so a short job does not bring everything back, and what an app never uses again stays packed.
//!
//! Only sessions on Linux do it. macOS and Windows pack cold pages by themselves when memory gets scarce, and Linux does so
//! only where somebody has set it up.

use std::cell::UnsafeCell;
use std::fs::File;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};

use crate::map;
use crate::pages::page_size;
use crate::words::{self, Room};

/// Memory is packed in pieces. Each lies between two multiples of this size, so a fault finds its piece at once.
const PIECE: usize = 64 << 10;
/// Less than this is not worth the time: when all is open, and when most is packed already.
const WORTH: usize = 256 << 10;
const WORTH_MORE: usize = 64 << 10;

/// Nothing is packed.
const OPEN: u32 = 0;
/// Somebody works with the pieces.
const CHANGING: u32 = 1;
/// Everybody can use the memory. Some pieces are packed and come back with a fault.
const PARTLY: u32 = 2;
/// Nobody uses the memory.
const CLOSED: u32 = 3;

/// All that there can be in a process. They are never freed, because a fault in any thread looks at each of them.
static ALL: [Place; 32] = [const { Place::new() }; 32];

/// Parts of the memory that are packed together.
pub struct Cold(&'static Place);

struct Place {
    is_taken: AtomicBool,
    state: AtomicU32,
    /// Belongs to whoever has changed the state to `CHANGING`.
    inner: UnsafeCell<Inner>,
}

/// Parts of a file that are private memory. When a changed page of them is dropped, it is again as in the file. So only the
/// difference is packed, which is often a few words.
pub struct Mapped {
    /// None if the process has no descriptor for it. Then the pages are packed as they are.
    pub file: Option<File>,
    /// The address of each part, its length, and its place in the file.
    pub parts: Vec<(usize, usize, u64)>,
}

struct Inner {
    /// Start and length of each part, in order.
    parts: Vec<(usize, usize)>,
    /// In order. Those that are open again stay in the list until somebody can free their bytes, which a handler for faults
    /// cannot do.
    pieces: Vec<Piece>,
    /// Room to unpack a piece.
    room: Option<Rooms>,
}

struct Rooms {
    pages: Vec<u8>,
    words: Room,
}

/// Memory between two multiples of 64 KB that lies in one part.
struct Piece {
    start: usize,
    len: usize,
    /// A bit for each page with contents. The first one is for the page at the multiple of 64 KB. The others were never used,
    /// or contain zeros or what a file has.
    pages: u16,
    /// Pages of which the difference to the file is packed.
    differences: u16,
    /// It has pages of a file, changed or not. Such a piece comes back before anybody uses it.
    is_mapped: bool,
    is_closed: bool,
    /// [`Cold::squeeze`] was there.
    is_squeezed: bool,
    bytes: Box<[u8]>,
}

/// Pages of one piece that only this process has.
struct Own {
    /// The number of the range that it lies in.
    range: usize,
    base: usize,
    pages: u16,
}

/// What a fault was about.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Touch {
    /// Somebody has used memory that nobody should use. It came back.
    Closed,
    /// A piece came back.
    Packed,
    /// A page of a table from [`commit_late`](crate::commit_late) came.
    Late,
    /// Another thread has brought the page back in the meantime.
    Done,
}

/// What to pack.
pub struct Contents<'a> {
    /// Start and length of each part.
    pub parts: Vec<(usize, usize)>,
    /// Which pages come from files.
    pub mapped: &'a [Mapped],
    /// Start and length of bytes that nobody needs, in order. They can come back as zeros.
    pub dead: &'a [(usize, usize)],
}

// SAFETY: only the thread that has set the state to `CHANGING` uses `inner`.
unsafe impl Sync for Place {}

impl Place {
    const fn new() -> Place {
        let inner = Inner { parts: Vec::new(), pieces: Vec::new(), room: None };
        Place { is_taken: AtomicBool::new(false), state: AtomicU32::new(OPEN), inner: UnsafeCell::new(inner) }
    }

    /// Calls `f` with the state and the contents. `f` returns the new state. Others wait meanwhile, also in a handler for faults.
    fn change<R>(&self, f: impl FnOnce(u32, &mut Inner) -> (u32, R)) -> R {
        let before = loop {
            let now = self.state.load(Relaxed);
            if now != CHANGING && self.state.compare_exchange_weak(now, CHANGING, Acquire, Relaxed).is_ok() {
                break now;
            }
            std::thread::yield_now();
        };
        // SAFETY: the state says that this thread has it.
        let (after, result) = f(before, unsafe { &mut *self.inner.get() });
        self.state.store(after, Release);
        result
    }
}

impl Cold {
    /// `None` when the process has too many of them. Then a fault could not find the pages.
    pub fn new() -> Option<Cold> {
        if !cfg!(any(target_os = "linux", target_os = "android")) {
            // The other systems pack cold pages by themselves.
            return None;
        }
        ALL.iter().find(|place| !place.is_taken.swap(true, AcqRel)).map(Cold)
    }

    /// True from [`close`](Self::close) to [`open`](Self::open).
    pub fn is_closed(&self) -> bool {
        self.0.state.load(Acquire) == CLOSED
    }

    /// Packs what is open and changed, and gives its memory back. Returns the bytes of the pages and what is left of them, or
    /// `None` when everything is as before.
    ///
    /// # Safety
    /// Each part has whole pages of private memory that can be read and written, but for the pieces that are packed. Nobody
    /// uses them until [`open`](Self::open), also not the system, as it would for a call that writes into a buffer. Whoever
    /// touches a piece later gets a fault, which has to go to [`on_fault`]. The system cannot do that, so memory for it goes
    /// through [`bring_back`](Self::bring_back) first.
    pub unsafe fn close(&self, contents: Contents<'_>) -> Option<(usize, usize)> {
        self.0.change(|state, inner| {
            if state == CLOSED {
                return (CLOSED, None);
            }
            // SAFETY: passed on to the caller.
            match unsafe { inner.pack(contents) } {
                Some(sizes) => (CLOSED, Some(sizes)),
                None => (inner.present_state(), None),
            }
        })
    }

    /// Lets everybody use the memory again. Nobody does before this returns.
    pub fn open(&self) {
        self.0.change(|state, inner| {
            if state != CLOSED {
                return (state, ());
            }
            for i in 0..inner.pieces.len() {
                // Two threads could see half of such a piece, because its pages stay in their place.
                if inner.pieces[i].is_mapped {
                    inner.open_piece(i);
                }
            }
            (inner.present_state(), ())
        });
    }

    /// Brings the pieces back that have some of these bytes.
    #[inline]
    pub fn bring_back(&self, start: usize, len: usize) {
        if self.0.state.load(Acquire) != OPEN {
            self.bring_back_slowly(start, len);
        }
    }

    #[cold]
    fn bring_back_slowly(&self, start: usize, len: usize) {
        self.0.change(|state, inner| {
            let first = inner.pieces.partition_point(|piece| piece.start + piece.len <= start);
            let mut i = first;
            while inner.pieces.get(i).is_some_and(|piece| piece.start < start.saturating_add(len)) {
                inner.open_piece(i);
                i += 1;
            }
            (if state == CLOSED { CLOSED } else { inner.present_state() }, ())
        });
    }

    /// Start and length of the pieces that are packed, in order.
    pub fn packed(&self) -> Vec<(usize, usize)> {
        self.0.change(|state, inner| {
            let closed = inner.pieces.iter().filter(|piece| piece.is_closed);
            (state, closed.map(|piece| (piece.start, piece.len)).collect())
        })
    }

    /// Makes the packed bytes smaller, for pieces that nobody has used for long. Returns their size before and after.
    pub fn squeeze(&self) -> (usize, usize) {
        let (mut sizes, mut next) = ((0, 0), 0);
        let mut bytes = Vec::with_capacity(PIECE);
        // One piece at a time, so that no fault has to wait for all of them.
        while self.0.change(|state, inner| {
            let first = inner.pieces.partition_point(|piece| piece.start < next);
            let is_new = |piece: &&mut Piece| piece.is_closed && !piece.is_squeezed;
            let (piece, room) = (inner.pieces[first..].iter_mut().find(is_new), &mut inner.room);
            let (Some(piece), Some(Rooms { words: room, .. })) = (piece, room) else { return (state, false) };
            (next, piece.is_squeezed) = (piece.start + 1, true);
            sizes.0 += piece.bytes.len();
            bytes.clear();
            if words::squeeze(&piece.bytes, &mut bytes, room) && bytes.len() < piece.bytes.len() {
                piece.bytes = bytes.as_slice().into();
            }
            sizes.1 += piece.bytes.len();
            (state, true)
        }) {}
        sizes
    }

    /// Frees the packed bytes of pieces that are back.
    pub fn forget(&self) {
        self.0.change(|state, inner| {
            inner.pieces.retain(|piece| piece.is_closed);
            if inner.pieces.is_empty() {
                inner.room = None;
            }
            (state, ())
        });
    }
}

impl Drop for Cold {
    fn drop(&mut self) {
        self.bring_back(0, usize::MAX);
        self.0.change(|_, inner| {
            (inner.parts, inner.pieces, inner.room) = Default::default();
            (OPEN, ())
        });
        self.0.is_taken.store(false, Release);
    }
}

/// For the handler of memory faults: brings a piece back, or gives a table its page. Then the instruction can run again. None
/// when the address belongs to nothing of that. It takes no memory from the allocator.
pub fn on_fault(address: usize) -> Option<Touch> {
    let mut known = false;
    for place in ALL.iter().filter(|place| place.is_taken.load(Acquire)) {
        let found = place.change(|state, inner| {
            let after = inner.pieces.partition_point(|piece| piece.start <= address);
            let piece =
                after.checked_sub(1).filter(|i| address - inner.pieces[*i].start < inner.pieces[*i].len);
            match piece {
                Some(i) if inner.pieces[i].is_closed => {
                    inner.open_piece(i);
                    let touch = if state == CLOSED { Touch::Closed } else { Touch::Packed };
                    (if state == CLOSED { CLOSED } else { inner.present_state() }, Some(touch))
                }
                // It came back while the fault was on its way here, or it was only read-only for a moment.
                Some(_) => (state, Some(Touch::Done)),
                None => {
                    let is_part = |&(start, len): &(usize, usize)| (start..start + len).contains(&address);
                    (state, inner.parts.iter().any(is_part).then_some(Touch::Done))
                }
            }
        });
        match found {
            Some(Touch::Done) => known = true,
            Some(touch) => return Some(touch),
            None => {}
        }
    }
    if crate::late::commit_at(address) {
        return Some(Touch::Late);
    }
    known.then_some(Touch::Done)
}

/// The places of the bits that are set.
fn bits(mut set: u16) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        let first = (set != 0).then(|| set.trailing_zeros() as usize)?;
        set &= set - 1;
        Some(first)
    })
}

/// Pages next to each other: the first one and their number.
fn groups(mut set: u16) -> impl Iterator<Item = (usize, usize)> {
    std::iter::from_fn(move || {
        let first = (set != 0).then(|| set.trailing_zeros())?;
        let count = (set >> first).trailing_ones();
        set &= !(((1u32 << count) - 1) << first) as u16;
        Some((first as usize, count as usize))
    })
}

impl Inner {
    /// The state when the memory can be used.
    fn present_state(&self) -> u32 {
        if self.pieces.iter().any(|piece| piece.is_closed) { PARTLY } else { OPEN }
    }

    /// Packs the changed pages of what is open. Returns the bytes before and after, or None when all of it is as before.
    ///
    /// # Safety
    /// As for [`Cold::close`].
    unsafe fn pack(&mut self, contents: Contents<'_>) -> Option<(usize, usize)> {
        let page = page_size();
        self.parts = contents.parts;
        self.parts.sort_unstable();
        self.pieces.retain(|piece| piece.is_closed);
        let packed: Vec<_> = self.pieces.iter().map(|piece| (piece.start, piece.len)).collect();
        let ranges: Vec<_> = self.parts.iter().flat_map(|part| gaps(*part, within(&packed, *part))).collect();
        let give_up = || ranges.iter().for_each(|&(start, len)| make_usable(start, len));
        // First the protection, so that no change comes after the list.
        let mut own: Vec<Own> = Vec::new();
        let is_listed = ranges.iter().all(|&(start, len)| protect(start, len, Access::Read))
            && map::own_pages(&ranges, |range, at| {
                let (base, bit) = (at / PIECE * PIECE, 1 << (at % PIECE / page));
                match own.last_mut().filter(|last| last.range == range && last.base == base) {
                    Some(last) => last.pages |= bit,
                    None => own.push(Own { range, base, pages: bit }),
                }
            })
            .is_some();
        if !is_listed {
            give_up();
            return None;
        }
        let mut rooms = Rooms { pages: vec![0; PIECE], words: Room::new(PIECE) };
        let mut packer = Packer { mapped: contents.mapped, dead: Dead(contents.dead), before: vec![0; page] };
        let (mut before, mut after) = (0, 0);
        let mut new: Vec<Piece> = Vec::with_capacity(own.len());
        // Pages that nobody could pack, which stay where they are.
        let mut stays: Vec<(usize, usize)> = Vec::new();
        for own in &own {
            let (start, len) = ranges[own.range];
            match packer.pack(own, &mut rooms) {
                Some(Packed { pages, differences, bytes }) => {
                    before += own.pages.count_ones() as usize * page;
                    after += bytes.len();
                    if pages != 0 {
                        let (from, to) = (own.base.max(start), (own.base + PIECE).min(start + len));
                        let is_mapped = contents.mapped.iter().any(|mapped| mapped.has_some_of(from, to));
                        let (start, len) = (from, to - from);
                        let (is_closed, is_squeezed) = (true, false);
                        new.push(Piece {
                            start,
                            len,
                            pages,
                            differences,
                            is_mapped,
                            is_closed,
                            is_squeezed,
                            bytes,
                        });
                    }
                }
                None => {
                    let groups = groups(own.pages);
                    stays.extend(groups.map(|(first, count)| (own.base + first * page, count * page)));
                }
            }
        }
        let worth = if self.pieces.is_empty() { WORTH } else { WORTH_MORE };
        if before < after + worth {
            give_up();
            return None;
        }
        // Everything but the pieces and what stays is as in a file, or zero, and comes back like that.
        let mut keep: Vec<_> = new.iter().map(|piece| (piece.start, piece.len)).chain(stays).collect();
        keep.sort_unstable();
        for range in &ranges {
            for (start, len) in gaps(*range, within(&keep, *range)) {
                forget_pages(start, len);
            }
        }
        for run in new.chunk_by(|a, b| !a.is_mapped && !b.is_mapped && a.start + a.len == b.start) {
            let len = run.iter().map(|piece| piece.len).sum();
            // SAFETY: the pages are packed, and the caller gives them away.
            unsafe { shut(run[0].start, len, run[0].is_mapped) };
        }
        let shut: Vec<_> = new.iter().map(|piece| (piece.start, piece.len)).collect();
        for range in &ranges {
            gaps(*range, within(&shut, *range)).into_iter().for_each(|(start, len)| make_usable(start, len));
        }
        self.pieces.append(&mut new);
        self.pieces.sort_unstable_by_key(|piece| piece.start);
        // The room for the faults is ready, but takes no memory while nobody wakes up.
        crate::pages::empty(&mut rooms.pages);
        rooms.words.empty();
        self.room = Some(rooms);
        Some((before, after))
    }

    /// Brings a piece back. Other threads see all of it or nothing, but for pieces of a file.
    fn open_piece(&mut self, i: usize) {
        let page = page_size();
        let (piece, Some(Rooms { pages: room, words })) = (&mut self.pieces[i], &mut self.room) else {
            return;
        };
        if !std::mem::replace(&mut piece.is_closed, false) {
            return;
        }
        let used = &mut room[..piece.pages.count_ones() as usize * page];
        if !words::unpack(&piece.bytes, used, words) {
            // Somebody has written over the packed bytes.
            std::process::abort();
        }
        let base = piece.start / PIECE * PIECE;
        // Pages of a file have to stay in their place. The others are made elsewhere and come all at once.
        let new = if piece.is_mapped { None } else { crate::pages::new_usable(piece.len) };
        let place = new.unwrap_or_else(|| {
            make_usable(piece.start, piece.len);
            piece.start
        });
        let at = |i: usize| base + i * page - piece.start + place;
        for (first, count) in groups(piece.pages) {
            crate::pages::populate(at(first), count * page);
        }
        for (i, contents) in bits(piece.pages).zip(used.chunks_exact(page)) {
            // SAFETY: the page belongs to the new memory or to the piece, and can be written.
            let to = unsafe { std::slice::from_raw_parts_mut(at(i) as *mut u8, page) };
            if piece.differences >> i & 1 != 0 {
                change_by(to, contents);
            } else {
                to.copy_from_slice(contents);
            }
        }
        if let Some(new) = new {
            // SAFETY: the new memory belongs to this function, and the piece has no contents.
            unsafe { crate::pages::move_to(new, piece.len, piece.start) };
        }
    }
}

/// The parts of a list, in order, that lie in a range.
fn within(list: &[(usize, usize)], (start, len): (usize, usize)) -> &[(usize, usize)] {
    let first = list.partition_point(|(at, _)| *at < start);
    let end = list.partition_point(|(at, _)| *at < start + len);
    &list[first..end.max(first)]
}

struct Packer<'a> {
    mapped: &'a [Mapped],
    dead: Dead<'a>,
    /// Room for a page of a file.
    before: Vec<u8>,
}

struct Packed {
    pages: u16,
    differences: u16,
    bytes: Box<[u8]>,
}

impl Packer<'_> {
    /// Packs the pages of a piece, which can only be read now. None if they do not get smaller.
    fn pack(&mut self, own: &Own, rooms: &mut Rooms) -> Option<Packed> {
        let page = page_size();
        let (mut pages, mut differences, mut used) = (0u16, 0u16, 0);
        for i in bits(own.pages) {
            let at = own.base + i * page;
            let to = &mut rooms.pages[used..used + page];
            // SAFETY: the page lies in a part, which can be read, and nobody can write to it now.
            to.copy_from_slice(unsafe { std::slice::from_raw_parts(at as *const u8, page) });
            self.dead.clear(at, to);
            let place = self.mapped.iter().find_map(|mapped| Some((mapped, mapped.place(at)?)));
            if let Some((mapped, offset)) = place {
                if mapped.read(offset, &mut self.before) {
                    change_by(&mut self.before, to);
                    if is_small_change(&self.before) {
                        to.copy_from_slice(&self.before);
                        differences |= 1 << i;
                    }
                }
            } else if is_empty(to) {
                // Only a page without a file comes back like that.
                continue;
            }
            pages |= 1 << i;
            used += page;
        }
        if used == 0 {
            return Some(Packed { pages, differences, bytes: Box::default() });
        }
        let mut bytes = Vec::with_capacity(used);
        words::pack(&rooms.pages[..used], &mut bytes, used / 8 * 7, &mut rooms.words).then(|| Packed {
            pages,
            differences,
            bytes: bytes.as_slice().into(),
        })
    }
}

/// What is left of a list of bytes that nobody needs.
struct Dead<'a>(&'a [(usize, usize)]);

impl Dead<'_> {
    /// Writes zeros over the dead bytes in a copy of a page. The pages come in order.
    fn clear(&mut self, at: usize, copy: &mut [u8]) {
        let end = at + copy.len();
        while let Some((_, rest)) = self.0.split_first().filter(|((start, len), _)| start + len <= at) {
            self.0 = rest;
        }
        for &(start, len) in self.0.iter().take_while(|(start, _)| *start < end) {
            copy[start.max(at) - at..(start + len).min(end) - at].fill(0);
        }
    }
}

impl Mapped {
    fn has_some_of(&self, start: usize, end: usize) -> bool {
        self.parts.iter().any(|(at, len, _)| *at < end && start < (at + len).next_multiple_of(page_size()))
    }

    /// The place of a page in the file.
    fn place(&self, page: usize) -> Option<u64> {
        let (at, _, offset) = self.parts.iter().find(|(at, len, _)| (*at..at + len).contains(&page))?;
        Some(offset + (page - at) as u64)
    }

    /// Reads how a page was before somebody has changed it.
    fn read(&self, offset: u64, out: &mut [u8]) -> bool {
        let Some(file) = &self.file else { return false };
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            use std::os::unix::fs::FileExt;
            let mut done = 0;
            while done < out.len() {
                match file.read_at(&mut out[done..], offset + done as u64) {
                    // Behind its end a mapped file has zeros.
                    Ok(0) => {
                        out[done..].fill(0);
                        return true;
                    }
                    Ok(n) => done += n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => return false,
                }
            }
            true
        }
        // Elsewhere a dropped page does not become that of the file again.
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            let _ = (file, offset, out);
            false
        }
    }
}

/// Makes a difference from two contents, or one content from the other and the difference.
fn change_by(contents: &mut [u8], other: &[u8]) {
    contents.iter_mut().zip(other).for_each(|(a, b)| *a ^= b);
}

/// Whether most of the contents are as before. Otherwise the difference is only noise.
fn is_small_change(difference: &[u8]) -> bool {
    let words = difference.as_chunks::<4>().0;
    words.iter().filter(|word| **word != [0; 4]).count() < words.len() / 4
}

fn is_empty(page: &[u8]) -> bool {
    page.chunks(256).all(|part| part.iter().fold(0, |all, b| all | b) == 0)
}

/// The places between pages that lie in a part, in order. All are start and length.
fn gaps((start, len): (usize, usize), pages: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut from = start;
    let mut out = Vec::with_capacity(pages.len() + 1);
    for &(at, size) in pages.iter().chain(&[(start + len, 0)]) {
        if at > from {
            out.push((from, at - from));
        }
        from = at + size;
    }
    out
}

/// Takes pages that are as in their file out of the memory of this process. A later use brings them back.
///
/// # Safety
/// Each part has whole pages of private memory, and nobody writes to them until this returns, also not the system.
pub unsafe fn release_unchanged(parts: &[(usize, usize)]) {
    let mut own: Vec<(usize, usize)> = Vec::new();
    let mut last = 0;
    let is_listed = map::own_pages(parts, |part, at| {
        let is_same = std::mem::replace(&mut last, part) == part;
        match own.last_mut() {
            // A part can start where another one ends.
            Some((start, len)) if is_same && *start + *len == at => *len += page_size(),
            _ => own.push((at, page_size())),
        }
    });
    if is_listed.is_none() {
        return;
    }
    own.sort_unstable();
    for part in parts {
        for (start, len) in gaps(*part, within(&own, *part)) {
            forget_pages(start, len);
        }
    }
}

/// Drops pages without a change. Only Linux says surely which ones have none.
fn forget_pages(start: usize, len: usize) {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    // SAFETY: the range has pages as they are in a file, or as zeros, and the system brings them back in the same way.
    unsafe {
        libc::madvise(start as *mut _, len, libc::MADV_DONTNEED);
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let _ = (start, len);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Nothing,
    Read,
    Write,
}

/// Opens closed pages. When the system refuses that, the memory of the program is lost, and it cannot go on.
fn make_usable(start: usize, len: usize) {
    if !protect(start, len, Access::Write) {
        std::process::abort();
    }
}

fn protect(start: usize, len: usize, access: Access) -> bool {
    #[cfg(unix)]
    {
        let how = match access {
            Access::Nothing => libc::PROT_NONE,
            Access::Read => libc::PROT_READ,
            Access::Write => libc::PROT_READ | libc::PROT_WRITE,
        };
        // SAFETY: the range belongs to a part, whose owner has given it to `Cold::close`.
        unsafe { libc::mprotect(start as *mut _, len, how) == 0 }
    }
    #[cfg(windows)]
    // SAFETY: as above. Pages that are committed again contain zeros.
    unsafe {
        use windows_sys::Win32::System::Memory::*;
        let (p, mut old) = (start as *mut std::ffi::c_void, 0);
        match access {
            Access::Nothing => VirtualFree(p, len, MEM_DECOMMIT) != 0,
            Access::Read => VirtualProtect(p, len, PAGE_READONLY, &mut old) != 0,
            Access::Write => {
                !VirtualAlloc(p, len, MEM_COMMIT, PAGE_READWRITE).is_null()
                    && VirtualProtect(p, len, PAGE_READWRITE, &mut old) != 0
            }
        }
    }
}

/// Drops the pages of a piece, or of some without a file that lie next to each other, and lets nobody use them.
///
/// # Safety
/// These are whole private pages whose contents nobody needs.
unsafe fn shut(start: usize, len: usize, is_mapped: bool) {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    if !is_mapped {
        // A new mapping joins its neighbours. Otherwise each piece that came back once would stay a mapping of its own.
        // SAFETY: the caller gives the range away.
        let p = unsafe {
            let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED | libc::MAP_NORESERVE;
            libc::mmap(start as *mut _, len, libc::PROT_NONE, flags, -1, 0)
        };
        if p != libc::MAP_FAILED {
            return;
        }
    }
    let _ = is_mapped;
    // If the system refuses, the pages can still be read, and wrong reads are not noticed. Nobody makes them.
    protect(start, len, Access::Nothing);
    forget_pages(start, len);
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::sync::{Once, RwLock};

    use super::*;

    const LEN: usize = 4 << 20;

    extern "C" fn handle(signal: libc::c_int, info: *mut libc::siginfo_t, _: *mut libc::c_void) {
        // SAFETY: the system passes a valid description.
        let address = unsafe { (*info).si_addr() } as usize;
        if on_fault(address).is_none() {
            // The instruction runs again and ends the process.
            // SAFETY: the call only changes what the signal does.
            unsafe { libc::signal(signal, libc::SIG_DFL) };
        }
    }

    /// Memory with numbers in each third part of 100 KB, and noise at the end.
    fn area() -> *mut u8 {
        static HANDLER: Once = Once::new();
        HANDLER.call_once(|| {
            // SAFETY: the structure is plain data, and the function has the form that the flag asks for.
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = handle as *const () as usize;
                action.sa_flags = libc::SA_SIGINFO | libc::SA_NODEFER;
                assert_eq!(libc::sigaction(libc::SIGSEGV, &action, std::ptr::null_mut()), 0);
            }
        });
        let p = crate::pages::reserve(LEN).unwrap();
        // SAFETY: the memory is new.
        unsafe {
            assert!(crate::pages::commit(p, LEN));
            // A session has small pages, too.
            libc::madvise(p.cast(), LEN, libc::MADV_NOHUGEPAGE);
            let bytes = std::slice::from_raw_parts_mut(p, LEN);
            for part in bytes.chunks_mut(100_000).step_by(3) {
                part.iter_mut().enumerate().for_each(|(i, b)| *b = (i / 7) as u8);
            }
            bytes[LEN - 100_000..].copy_from_slice(&noise(100_000));
        }
        p
    }

    fn noise(len: usize) -> Vec<u8> {
        let mut seed = 1u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) as u8
        };
        (0..len).map(|_| next()).collect()
    }

    fn all(parts: Vec<(usize, usize)>) -> Contents<'static> {
        Contents { parts, mapped: &[], dead: &[] }
    }

    fn sum(p: *const u8) -> u64 {
        // SAFETY: the area has this length and is open.
        let bytes = unsafe { std::slice::from_raw_parts(p, LEN) };
        bytes.iter().enumerate().map(|(i, b)| (i as u64 + 1) * u64::from(*b)).fold(0, u64::wrapping_add)
    }

    fn resident(p: *const u8) -> usize {
        let mut bytes = 0;
        map::own_pages(&[(p as usize, LEN)], |_, _| bytes += page_size()).unwrap();
        bytes
    }

    #[test]
    fn pages_go_and_come_back() {
        let (p, cold) = (area(), Cold::new().unwrap());
        assert!(resident(p) < LEN * 2 / 3, "pages that nobody has touched are left out");
        let before = sum(p);
        let other = p as usize + (2 << 20);
        for _ in 0..3 {
            // Pages that were only read are in the list, too.
            let pages = resident(p);
            let parts = vec![(p as usize, 1 << 20), (other, LEN - (2 << 20))];
            // SAFETY: nobody else knows the memory.
            let (from, to) = unsafe { cold.close(all(parts)) }.expect("it is worth it");
            assert!(cold.is_closed() && to < from / 4, "{from} bytes became {to}");
            assert!(resident(p) <= pages - from);
            // SAFETY: as above. It is closed already.
            assert!(unsafe { cold.close(all(Vec::new())) }.is_none());
            assert_eq!(on_fault(p as usize + (1 << 20)), None, "it lies between the parts");
            assert_eq!(on_fault(other + (400 << 10)), Some(Touch::Closed), "nobody should use it now");
            assert_eq!(
                on_fault(other + (400 << 10)),
                Some(Touch::Done),
                "a second thread with the same fault goes on"
            );
            cold.open();
            assert!(!cold.is_closed() && !cold.packed().is_empty());
            assert_eq!(on_fault(p as usize), Some(Touch::Packed));
            assert_eq!(sum(p), before);
            assert_eq!(cold.packed(), [], "each piece was used");
            // SAFETY: the memory is open again.
            unsafe { p.write(p.read()) };
        }
        drop(cold);
        assert_eq!(on_fault(other), None);
    }

    #[test]
    fn only_used_pieces_come_back() {
        let (p, cold) = (area(), Cold::new().unwrap());
        let before = sum(p);
        let parts = || all(vec![(p as usize, LEN)]);
        // SAFETY: nobody else knows the memory, and it is only used when it is open.
        unsafe {
            cold.close(parts()).unwrap();
            cold.open();
            let count = cold.packed().len();
            assert!(count > 15);
            let (from, to) = cold.squeeze();
            assert!(to <= from && from > 0, "{from} bytes became {to}");
            assert_eq!(cold.squeeze(), (0, 0), "once is enough");
            *p.add(10) ^= 1;
            assert_eq!(cold.packed().len(), count - 1);
            assert!(cold.close(parts()).is_none(), "one piece is not worth it");
            assert!(!cold.is_closed());
            // The system gets the memory itself, so nobody could answer its fault.
            cold.bring_back(p as usize + (320 << 10), 70 << 10);
            assert_eq!(cold.packed().len(), count - 3);
            let mut pipe = [0; 2];
            assert_eq!(libc::pipe(pipe.as_mut_ptr()), 0);
            assert_eq!(libc::write(pipe[1], p.add(320 << 10).cast(), 4096), 4096);
            pipe.iter().for_each(|end| assert_eq!(libc::close(*end), 0));
            cold.forget();
            let (from, _) = cold.close(parts()).unwrap();
            assert!(from <= 3 * PIECE, "{from} bytes, but most were packed already");
            cold.open();
            *p.add(10) ^= 1;
        }
        assert_eq!(sum(p), before);
        // What is left comes back with the end.
        // SAFETY: as above.
        unsafe { cold.close(parts()) };
        drop(cold);
        assert_eq!(sum(p), before);
    }

    #[test]
    fn threads_use_it_meanwhile() {
        let (p, cold, world) = (area() as usize, Cold::new().unwrap(), RwLock::new(false));
        const THREADS: usize = 4;
        std::thread::scope(|scope| {
            for n in 0..THREADS {
                let world = &world;
                scope.spawn(move || {
                    // Each thread has some words in each page for itself, and knows what is there.
                    let place = |i: usize| (p + i * 4096 + 2048 + n * 8) as *mut u64;
                    let mut known = vec![0u64; LEN / 4096];
                    // SAFETY: the words lie in the area, and no other thread uses them.
                    known.iter_mut().enumerate().for_each(|(i, word)| *word = unsafe { place(i).read() });
                    let mut hash = n as u64 + 1;
                    loop {
                        let is_over = world.read().unwrap();
                        for _ in 0..50 {
                            hash = hash.wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(23) ^ 5;
                            let i = hash as usize % known.len();
                            // SAFETY: as above, and nobody closes the memory while this thread has the lock.
                            unsafe {
                                assert_eq!(place(i).read(), known[i], "page {i}");
                                known[i] = hash >> 40;
                                place(i).write(known[i]);
                            }
                        }
                        if *is_over {
                            return;
                        }
                        drop(is_over);
                        std::thread::yield_now();
                    }
                });
            }
            let mut closed = 0;
            for round in 0..300 {
                let guard = world.write().unwrap();
                // SAFETY: no thread uses the memory while this one has the lock.
                closed += usize::from(unsafe { cold.close(all(vec![(p, LEN)])) }.is_some());
                cold.open();
                drop(guard);
                match round % 10 {
                    0 => cold.forget(),
                    3 | 6 | 9 => _ = cold.squeeze(),
                    _ => {}
                }
                std::thread::sleep(std::time::Duration::from_micros(300));
            }
            *world.write().unwrap() = true;
            assert!(closed > 100, "{closed}");
        });
    }

    #[test]
    fn unchanged_pages_of_a_file_go_too() {
        let path = std::env::temp_dir().join(format!("bareapk-cold-{}", std::process::id()));
        // Half of it is noise.
        let mut bytes = noise(LEN);
        bytes.iter_mut().enumerate().filter(|(i, _)| i % 8 >= 4).for_each(|(_, b)| *b = 0);
        std::fs::write(&path, &bytes).unwrap();
        let file = std::fs::File::open(&path).unwrap();
        area();
        // SAFETY: nobody changes the file, and nobody else knows the mapping.
        unsafe {
            use std::os::fd::AsRawFd;
            let (access, flags) = (libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE);
            let p = libc::mmap(std::ptr::null_mut(), LEN, access, flags, file.as_raw_fd(), 0).cast::<u8>();
            std::ptr::write_bytes(p, 7, 1 << 20);
            // One byte of each page changes, all of one page, and one page becomes empty.
            (0..LEN).step_by(4096).for_each(|at| *p.add(at + at / 4096) ^= 0x55);
            (0..4096).for_each(|i| *p.add((3 << 20) + i) = (i / 9) as u8);
            std::ptr::write_bytes(p.add(2 << 20), 0, 4096);
            let (before, parts) = (sum(p), vec![(p as usize, LEN)]);
            release_unchanged(&parts);
            assert_eq!(sum(p), before);
            let cold = Cold::new().unwrap();
            // The file is mapped in two parts, and the last page is not whole.
            let half = LEN / 2;
            let places = || vec![(p as usize, half, 0), (p as usize + half, half - 100, half as u64)];
            let close = |file| {
                let mapped = [Mapped { file, parts: places() }];
                let sizes = cold.close(Contents { parts: parts.clone(), mapped: &mapped, dead: &[] });
                cold.open();
                assert_eq!(cold.packed(), [], "pieces of a file come back at once");
                assert_eq!(sum(p), before);
                sizes.unwrap().1
            };
            let (whole, less) = (close(None), close(Some(file)));
            assert!(less < whole / 4, "{less} and {whole} bytes");
            assert_eq!((*p, *p.add(LEN - 1)), (7 ^ 0x55, bytes[LEN - 1]));
            libc::munmap(p.cast(), LEN);
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn gaps_lie_between_pages() {
        assert_eq!(gaps((10, 30), &[]), [(10, 30)]);
        assert_eq!(gaps((10, 30), &[(10, 5), (20, 10)]), [(15, 5), (30, 10)]);
        assert_eq!(gaps((10, 30), &[(12, 28)]), [(10, 2)]);
        assert_eq!(within(&[(1, 2), (10, 5), (39, 1), (40, 2)], (10, 30)), [(10, 5), (39, 1)]);
    }

    #[test]
    fn dead_bytes_become_zeros() {
        let (p, cold) = (area(), Cold::new().unwrap());
        let dead = [(p as usize + 100, 5000), (p as usize + 6000, 100), (p as usize + (1 << 20) - 8, 70_000)];
        // SAFETY: nobody else knows the memory.
        let bytes = unsafe { std::slice::from_raw_parts_mut(p, LEN) };
        let mut wanted = bytes.to_vec();
        for (start, len) in dead {
            bytes[start - p as usize..][..len].fill(9);
            wanted[start - p as usize..][..len].fill(0);
        }
        let contents = Contents { parts: vec![(p as usize, LEN)], mapped: &[], dead: &dead };
        // SAFETY: as above.
        unsafe { cold.close(contents) }.unwrap();
        cold.open();
        assert!(*bytes == wanted[..]);
    }

    #[test]
    fn little_memory_stays() {
        let (p, cold) = (area(), Cold::new().unwrap());
        let before = sum(p);
        // SAFETY: nobody else knows the memory.
        assert!(unsafe { cold.close(all(vec![(p as usize, 128 << 10)])) }.is_none());
        assert!(!cold.is_closed());
        assert_eq!(sum(p), before);
        // SAFETY: as above. The rest comes back when its owner goes away.
        assert!(unsafe { cold.close(all(vec![(p as usize, LEN)])) }.is_some());
        drop(cold);
        assert_eq!(on_fault(p as usize), None);
        assert_eq!(sum(p), before);
    }
}
