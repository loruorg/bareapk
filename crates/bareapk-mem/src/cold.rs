//! Memory of a session that does nothing. Its changed pages are packed and come back all at once.
//!
//! Only sessions on Linux do it. macOS and Windows pack cold pages by themselves when memory gets scarce, and Linux does so
//! only where somebody has set it up.

use std::cell::UnsafeCell;
use std::fs::File;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};
use std::sync::{Mutex, PoisonError};

use crate::map;
use crate::pages::page_size;
use crate::words::{self, Room};

/// Memory is packed in pieces. Each starts at a multiple of this size, so it is easy to find again.
const PIECE: usize = 64 << 10;
/// Less than this is not worth the time.
const WORTH: usize = 256 << 10;

const OPEN: u32 = 0;
const CHANGING: u32 = 1;
const CLOSED: u32 = 2;

/// All that there can be in a process. They are never freed, because a fault in any thread looks at each of them.
static ALL: [Place; 32] = [const { Place::new() }; 32];

/// How often the notes of the system about written pages began anew. The process has them only once, so they count for the
/// memory that was opened last.
static WATCHES: Mutex<u64> = Mutex::new(0);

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
    /// In order. They stay when the memory is open again, because the next time many are the same.
    pieces: Vec<Piece>,
    bytes: Vec<u8>,
    /// Room to unpack a piece. Its pages stay unused until somebody wakes up.
    room: Option<Rooms>,
    /// The number of the watch that began when the memory was opened.
    watch: Option<u64>,
}

struct Rooms {
    pages: Vec<u8>,
    words: Room,
}

/// The pages of 64 KB that lie in one part and belong to this process alone.
#[derive(Clone, Copy)]
struct Piece {
    start: usize,
    /// A bit for each page. Pages of zeros are left out, because a dropped page comes back like that.
    pages: u16,
    /// Pages of which the difference to the file is packed.
    differences: u16,
    /// They did not get smaller, so they are where they were.
    stays: bool,
    /// The end in `bytes`. It starts where the one before ends.
    end: usize,
}

/// Pages of one piece that only this process has, and which of them were written since the last watch began.
struct Own {
    start: usize,
    pages: u16,
    written: u16,
}

/// What a fault was about.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Touch {
    /// Packed pages came back.
    Closed,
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
        let inner =
            Inner { parts: Vec::new(), pieces: Vec::new(), bytes: Vec::new(), room: None, watch: None };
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

    fn open(&self, watches: bool) {
        self.change(|state, inner| {
            if state == CLOSED {
                inner.bring_back();
                if watches {
                    let mut watch = WATCHES.lock().unwrap_or_else(PoisonError::into_inner);
                    *watch += 1;
                    inner.watch = map::watch_writes().then_some(*watch);
                }
            }
            (OPEN, ())
        });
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

    pub fn is_closed(&self) -> bool {
        self.0.state.load(Acquire) == CLOSED
    }

    /// Packs the changed pages, gives their memory back, and closes the parts. Returns the bytes of the pages and what is left
    /// of them, or `None` when everything is as before.
    ///
    /// # Safety
    /// Each part has whole pages of private memory that can be read and written. The system does not touch them until they are
    /// open again, as it would for a call that writes into a buffer. A thread that touches them gets a fault, which has to go to
    /// [`on_fault`].
    pub unsafe fn close(&self, contents: Contents<'_>) -> Option<(usize, usize)> {
        self.0.change(|state, inner| {
            if state == CLOSED {
                return (CLOSED, None);
            }
            match inner.pack(contents) {
                Some((before, after)) if before >= after + WORTH => {
                    // SAFETY: the caller gives the parts away, and the pieces are packed.
                    unsafe { inner.shut() };
                    (CLOSED, Some((before, after)))
                }
                _ => {
                    inner.parts.iter().for_each(|&(start, len)| make_usable(start, len));
                    inner.forget();
                    (OPEN, None)
                }
            }
        })
    }

    /// Brings everything back. When another thread does it already, this waits for the end. Nobody writes to the parts before
    /// this returns. The packed bytes stay for the next time, until somebody calls [`forget`](Self::forget).
    pub fn open(&self) {
        self.0.open(true);
    }

    /// Frees the packed bytes after [`open`](Self::open). The parts stay known, for a thread whose fault is still on its way to
    /// the handler.
    pub fn forget(&self) {
        self.0.change(|state, inner| {
            if state == OPEN {
                inner.forget();
            }
            (state, ())
        });
    }
}

impl Drop for Cold {
    fn drop(&mut self) {
        self.0.open(false);
        self.0.change(|state, inner| {
            inner.forget();
            inner.parts = Vec::new();
            (state, ())
        });
        self.0.is_taken.store(false, Release);
    }
}

/// For the handler of memory faults: brings a page back, or gives a table its page. Then the instruction can run again. None
/// when the address belongs to nothing of that. It takes no memory from the allocator.
pub fn on_fault(address: usize) -> Option<Touch> {
    let mut known = false;
    for place in ALL.iter().filter(|place| place.is_taken.load(Acquire)) {
        let found = place.change(|state, inner| {
            if !inner.parts.iter().any(|&(start, len)| (start..start + len).contains(&address)) {
                return (state, None);
            }
            if state == CLOSED {
                inner.bring_back();
            }
            (OPEN, Some(state == CLOSED))
        });
        match found {
            Some(true) => return Some(Touch::Closed),
            Some(false) => known = true,
            None => {}
        }
    }
    if crate::late::commit_at(address) {
        return Some(Touch::Late);
    }
    known.then_some(Touch::Done)
}

impl Piece {
    fn first(&self, page: usize) -> usize {
        self.start + self.pages.trailing_zeros() as usize * page
    }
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
    fn forget(&mut self) {
        (self.pieces, self.bytes, self.room, self.watch) = Default::default();
    }

    /// The pages that belong to this process alone, and whether the pieces of the last time still count. The parts can only be
    /// read afterwards.
    fn look(&mut self) -> Option<(Vec<Own>, bool)> {
        let page = page_size();
        // Nobody begins a new watch before the notes of this one are read.
        let watch = WATCHES.lock().unwrap_or_else(PoisonError::into_inner);
        let is_watched = self.watch == Some(*watch);
        // First the protection, so that no change comes after the list.
        if !self.parts.iter().all(|&(start, len)| protect(start, len, Access::Read)) {
            return None;
        }
        let mut own: Vec<Own> = Vec::new();
        let mut last = (0, 0);
        map::own_pages(&self.parts, |part, at, is_written| {
            let (piece, bit) = (at / PIECE * PIECE, 1 << (at % PIECE / page));
            // Pages of two parts never share a piece.
            let is_next = std::mem::replace(&mut last, (part, piece)) != (part, piece);
            if own.is_empty() || is_next {
                own.push(Own { start: piece, pages: 0, written: 0 });
            }
            if let Some(own) = own.last_mut() {
                own.pages |= bit;
                own.written |= if is_written { bit } else { 0 };
            }
        })?;
        Some((own, is_watched))
    }

    /// Packs the changed pages. The parts can only be read afterwards.
    fn pack(&mut self, contents: Contents<'_>) -> Option<(usize, usize)> {
        let page = page_size();
        self.parts = contents.parts;
        self.parts.sort_unstable();
        let (own, is_watched) = self.look()?;
        let (old, old_bytes) = (std::mem::take(&mut self.pieces), std::mem::take(&mut self.bytes));
        let mut old = old.iter().scan(0, |from, piece| {
            let start = std::mem::replace(from, piece.end);
            Some((piece, start))
        });
        let mut old = old.by_ref().filter(|_| is_watched).peekable();
        let mut dead = Dead(contents.dead);
        let mut rooms = Rooms { pages: vec![0; PIECE], words: Room::new(PIECE) };
        let mut before = vec![0; page];
        let mut all = 0;
        // Pages of it that stay unused cost nothing.
        self.bytes = Vec::with_capacity((own.len() + 1) * PIECE);
        for own in &own {
            let first = own.start + own.pages.trailing_zeros() as usize * page;
            while old.next_if(|(piece, _)| piece.first(page) < first).is_some() {}
            let known = old.next_if(|(piece, _)| piece.first(page) == first);
            if let Some((piece, from)) = known
                && piece.pages == own.pages
                && own.written == 0
            {
                self.bytes.extend_from_slice(&old_bytes[from..piece.end]);
                self.pieces.push(Piece { end: self.bytes.len(), ..*piece });
                all += if piece.stays { 0 } else { piece.pages.count_ones() as usize * page };
                continue;
            }
            let (mut pages, mut differences, mut used) = (0u16, 0u16, 0);
            for i in bits(own.pages) {
                let at = own.start + i * page;
                let to = &mut rooms.pages[used..used + page];
                // SAFETY: the page lies in a part, which can be read, and nobody can write to it now.
                to.copy_from_slice(unsafe { std::slice::from_raw_parts(at as *const u8, page) });
                dead.clear(at, to);
                let place = contents.mapped.iter().find_map(|mapped| Some((mapped, mapped.place(at)?)));
                if let Some((mapped, offset)) = place {
                    if mapped.read(offset, &mut before) {
                        change_by(&mut before, to);
                        if is_small_change(&before) {
                            to.copy_from_slice(&before);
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
            let at = self.bytes.len();
            let stays = !words::pack(&rooms.pages[..used], &mut self.bytes, used / 8 * 7, &mut rooms.words);
            if stays && used > 0 {
                self.bytes.truncate(at);
                self.pieces.push(Piece {
                    start: own.start,
                    pages: own.pages,
                    differences: 0,
                    stays,
                    end: at,
                });
                continue;
            }
            all += own.pages.count_ones() as usize * page;
            if used == 0 {
                self.bytes.truncate(at);
                continue;
            }
            self.pieces.push(Piece { start: own.start, pages, differences, stays, end: self.bytes.len() });
        }
        self.room = Some(Rooms { pages: vec![0; PIECE], words: Room::new(PIECE) });
        Some((all, self.bytes.len()))
    }

    /// Closes the parts and drops all pages that are packed, or that are as in their file.
    ///
    /// # Safety
    /// As for [`Cold::close`].
    unsafe fn shut(&mut self) {
        let page = page_size();
        let mut staying = self.pieces.iter().filter(|piece| piece.stays).peekable();
        for &(start, len) in &self.parts {
            // If the system refuses, the pages can still be read, and wrong reads are not noticed. Nobody makes them.
            protect(start, len, Access::Nothing);
            let mut from = start;
            while let Some(piece) = staying.next_if(|piece| piece.first(page) < start + len) {
                for (first, count) in groups(piece.pages) {
                    let at = piece.start + first * page;
                    // SAFETY: these pages are packed, or the system has their contents, and the caller gives them away.
                    unsafe { drop_pages(from, at - from) };
                    from = at + count * page;
                }
            }
            // SAFETY: as above.
            unsafe { drop_pages(from, start + len - from) };
        }
    }

    fn bring_back(&mut self) {
        let page = page_size();
        self.watch = None;
        let Inner { parts, pieces, bytes, room, .. } = self;
        let Some(Rooms { pages: room, words }) = room else { return };
        let mut pieces = pieces.iter().peekable();
        let mut from = 0;
        for &(start, len) in parts.iter() {
            let (mut open, end) = (start, start + len);
            while let Some(piece) = pieces.next_if(|piece| piece.first(page) < end) {
                let packed = &bytes[std::mem::replace(&mut from, piece.end)..piece.end];
                if piece.stays {
                    continue;
                }
                // Pages behind the piece stay closed until they are right, for threads that touch them meanwhile.
                let stop = (piece.start + PIECE).min(end);
                make_usable(open, stop - open);
                open = stop;
                let used = &mut room[..piece.pages.count_ones() as usize * page];
                if !words::unpack(packed, used, words) {
                    // Somebody has written over the packed bytes.
                    std::process::abort();
                }
                for (first, count) in groups(piece.pages) {
                    crate::pages::populate(piece.start + first * page, count * page);
                }
                for (i, contents) in bits(piece.pages).zip(used.chunks_exact(page)) {
                    // SAFETY: the page belongs to the part and is open now.
                    let to =
                        unsafe { std::slice::from_raw_parts_mut((piece.start + i * page) as *mut u8, page) };
                    if piece.differences >> i & 1 != 0 {
                        change_by(to, contents);
                    } else {
                        to.copy_from_slice(contents);
                    }
                }
            }
            if open < end {
                make_usable(open, end - open);
            }
        }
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
    for &(start, len) in parts {
        let Some(changed) = crate::map::changed_pages(start, len) else { return };
        for (start, len) in gaps((start, len), &changed) {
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

/// # Safety
/// The range has whole private pages that nobody can touch, and whose contents nobody needs.
unsafe fn drop_pages(start: usize, len: usize) {
    if len == 0 {
        return;
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    // SAFETY: the caller owns the range. If the system refuses, the pages only stay in memory.
    unsafe {
        libc::madvise(start as *mut _, len, libc::MADV_DONTNEED);
    }
    #[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
    // SAFETY: the caller owns the range, and a new mapping takes its place.
    unsafe {
        let flags = libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_FIXED | libc::MAP_NORESERVE;
        libc::mmap(start as *mut _, len, libc::PROT_NONE, flags, -1, 0);
    }
    #[cfg(windows)]
    let _ = (start, len);
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    const LEN: usize = 4 << 20;

    /// Memory with numbers in each third part of 100 KB, and noise at the end.
    fn area() -> *mut u8 {
        let p = crate::pages::reserve(LEN).unwrap();
        // SAFETY: the memory is new.
        unsafe {
            assert!(crate::pages::commit(p, LEN));
            // A session has small pages, too.
            #[cfg(target_os = "linux")]
            libc::madvise(p.cast(), LEN, libc::MADV_NOHUGEPAGE);
            let bytes = std::slice::from_raw_parts_mut(p, LEN);
            for part in bytes.chunks_mut(100_000).step_by(3) {
                part.iter_mut().enumerate().for_each(|(i, b)| *b = (i / 7) as u8);
            }
            let mut seed = 1u32;
            for b in &mut bytes[LEN - 100_000..] {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                *b = (seed >> 16) as u8;
            }
        }
        p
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
        crate::map::changed_pages(p as usize, LEN).unwrap().iter().map(|r| r.1).sum()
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
            // Closed pages of Windows cannot be read.
            assert!(cfg!(windows) || resident(p) <= pages - from);
            // SAFETY: as above. It is closed already.
            assert!(unsafe { cold.close(all(Vec::new())) }.is_none());
            assert_eq!(on_fault(p as usize + (1 << 20)), None, "it lies between the parts");
            assert_eq!(on_fault(other + 5), Some(Touch::Closed));
            assert_eq!(on_fault(other + 5), Some(Touch::Done), "a second thread with the same fault goes on");
            cold.forget();
            assert_eq!(sum(p), before);
            // SAFETY: the memory is open again.
            unsafe { p.write(p.read()) };
        }
        drop(cold);
        assert_eq!(on_fault(other), None);
    }

    #[test]
    fn unchanged_pages_of_a_file_go_too() {
        let path = std::env::temp_dir().join(format!("bareapk-cold-{}", std::process::id()));
        // Half of it is noise.
        let mut seed = 1u32;
        let mut next = |i: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            if i % 8 < 4 { (seed >> 16) as u8 } else { 0 }
        };
        let bytes: Vec<u8> = (0..LEN).map(&mut next).collect();
        std::fs::write(&path, &bytes).unwrap();
        let file = std::fs::File::open(&path).unwrap();
        // SAFETY: nobody changes the file, and nobody else knows the mapping.
        unsafe {
            use std::os::fd::AsRawFd;
            let (access, flags) = (libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE);
            let p = libc::mmap(std::ptr::null_mut(), LEN, access, flags, file.as_raw_fd(), 0).cast::<u8>();
            std::ptr::write_bytes(p, 7, 1 << 20);
            let before = sum(p);
            let parts = vec![(p as usize, LEN)];
            release_unchanged(&parts);
            assert_eq!(sum(p), before);
            let cold = Cold::new().unwrap();
            assert!(cold.close(all(parts.clone())).is_some());
            cold.open();
            assert_eq!(sum(p), before);
            // One byte of each page changes, and all of one page.
            (0..LEN).step_by(4096).for_each(|at| *p.add(at + at / 4096) ^= 0x55);
            (0..4096).for_each(|i| *p.add((3 << 20) + i) = (i / 9) as u8);
            let before = sum(p);
            let whole = cold.close(all(parts.clone())).unwrap().1;
            cold.open();
            assert_eq!(sum(p), before);
            cold.forget();
            // The file is mapped in two parts with two pages between them, and the last page is not whole.
            let half = LEN / 2 - 4096;
            let mapped =
                vec![(p as usize, half, 0), (p as usize + half + 8192, half - 100, half as u64 + 8192)];
            let less = cold
                .close(Contents { parts, mapped: &[Mapped { file: Some(file), parts: mapped }], dead: &[] })
                .unwrap()
                .1;
            assert!(less < whole / 4, "{less} and {whole} bytes");
            assert_eq!(on_fault(p as usize), Some(Touch::Closed));
            assert_eq!(sum(p), before);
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
    fn the_second_time_only_new_pages_are_packed() {
        let (p, cold) = (area(), Cold::new().unwrap());
        let parts = || all(vec![(p as usize, 1 << 20), (p as usize + (2 << 20), 2 << 20)]);
        for round in 0..20usize {
            // SAFETY: nobody else knows the memory, and it is open here.
            unsafe {
                for i in 0..round {
                    *p.add((2 << 20) + (round * 7919 + i * 104_729) % (2 << 20)) = round as u8;
                }
                // This part is changed in some rounds only, and lies outside.
                *p.add((1 << 20) + round) = 1;
                let before = sum(p);
                cold.close(parts()).unwrap();
                cold.open();
                assert_eq!(sum(p), before, "round {round}");
                if round % 5 == 4 {
                    cold.forget();
                }
                if round % 7 == 3 {
                    // Another one takes the notes of the system for itself.
                    let (q, other) = (area(), Cold::new().unwrap());
                    other.close(all(vec![(q as usize, LEN)])).unwrap();
                    *p.add((2 << 20) + 77) ^= 1;
                    other.open();
                }
            }
        }
    }

    #[test]
    fn little_memory_stays() {
        let (p, cold) = (area(), Cold::new().unwrap());
        let before = sum(p);
        // SAFETY: nobody else knows the memory.
        assert!(unsafe { cold.close(all(vec![(p as usize, 128 << 10)])) }.is_none());
        assert!(!cold.is_closed());
        assert_eq!(sum(p), before);
        // SAFETY: as above. The end of a closed part comes back when its owner goes away.
        assert!(unsafe { cold.close(all(vec![(p as usize, LEN)])) }.is_some());
        drop(cold);
        assert_eq!(sum(p), before);
    }
}
