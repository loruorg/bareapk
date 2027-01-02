//! Memory of a session that does nothing. Its changed pages are packed in pieces. Afterwards a piece comes back when somebody
//! touches it, so a short job does not bring everything back, and what an app never uses again stays packed.
//!
//! macOS and Windows pack cold pages by themselves when memory gets scarce, but they count them in full until then. Linux does
//! it only where somebody has set it up.

mod access;
mod packer;
#[cfg(all(test, any(target_os = "linux", target_vendor = "apple")))]
mod tests;

use std::cell::{Cell, UnsafeCell};
use std::fs::File;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::*, fence};

use crate::map;
use crate::pages::page_size;
use crate::words;

pub use access::release_unchanged;
use access::{Access, forget_pages, gaps, make_usable, protect, shut, within};
pub use packer::Mapped;
use packer::{Dead, Own, Packed, Packer, Rooms, change_by};

/// Memory is packed in pieces. Each lies between two multiples of this size, so a fault finds its piece at once.
const PIECE: usize = 64 << 10;
/// Less than this is not worth the time: when all is open, and when most is packed already.
const WORTH: usize = 256 << 10;
const WORTH_MORE: usize = 64 << 10;
/// While others go on, so many pieces are packed at once. Whoever touches one of them waits until that is done. The pages
/// of the packer itself must be worth it.
const SOME: usize = 16;
const WORTH_SOME: usize = 16 << 10;

/// Whether a piece can come back in one step, which other threads see completely or not at all. Without that, all pieces come
/// back before anybody goes on, and nothing is packed beside threads that work.
pub const COMES_ALONE: bool = cfg!(any(target_os = "linux", target_os = "android", target_vendor = "apple"));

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
/// A bit for each of them that somebody has.
static TAKEN: AtomicU32 = AtomicU32::new(0);

/// Grows when memory leaves the parts of somebody. See [`is_late`].
static CHANGES: AtomicU32 = AtomicU32::new(0);

/// Bytes of the pages that have come back since the start of the process.
static BACK: AtomicUsize = AtomicUsize::new(0);

/// How many bytes of packed pages have come back since the start of the process.
pub fn bytes_back() -> usize {
    BACK.load(Relaxed)
}

thread_local! {
    /// The [`CHANGES`] at the last fault of this thread that belonged to nobody.
    static SEEN: Cell<u32> = const { Cell::new(0) };
}

/// Parts of the memory that are packed together.
pub struct Cold(&'static Place);

struct Place {
    state: AtomicU32,
    /// Belongs to whoever has changed the state to `CHANGING`.
    inner: UnsafeCell<Inner>,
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

/// Memory between two multiples of 64 KB that lies in one part.
struct Piece {
    start: usize,
    len: usize,
    /// A bit for each page with contents. The first one is for the page at the multiple of 64 KB. The others were never used,
    /// or contain zeros or what a file has.
    pages: u16,
    /// Pages of which the difference to the file is packed.
    differences: u16,
    /// It has pages of a file, changed or not.
    is_mapped: bool,
    /// The file and the place in it, when all of the pages come from there.
    source: Option<(Arc<File>, u64)>,
    is_closed: bool,
    /// [`Cold::squeeze`] was there.
    is_squeezed: bool,
    bytes: Box<[u8]>,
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

impl Piece {
    /// Whether it can come back in one step. Then this happens when somebody uses it, and otherwise before anybody goes on.
    fn comes_alone(&self) -> bool {
        COMES_ALONE && (!self.is_mapped || self.source.is_some())
    }
}

// SAFETY: only the thread that has set the state to `CHANGING` uses `inner`.
unsafe impl Sync for Place {}

impl Place {
    const fn new() -> Place {
        let inner = Inner { parts: Vec::new(), pieces: Vec::new(), room: None };
        Place { state: AtomicU32::new(OPEN), inner: UnsafeCell::new(inner) }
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

    #[cold]
    fn bring_back(&self, start: usize, len: usize) {
        self.change(|state, inner| {
            inner.bring_back(start, start.saturating_add(len));
            (if state == CLOSED { CLOSED } else { inner.present_state() }, ())
        });
    }
}

impl Cold {
    /// Whether sessions pack their memory on this system.
    pub const WORKS: bool =
        cfg!(any(target_os = "linux", target_os = "android", target_vendor = "apple", windows));

    /// `None` when the process has too many of them. Then a fault could not find the pages.
    pub fn new() -> Option<Cold> {
        if !Self::WORKS {
            return None;
        }
        let is_new = |i: &usize| TAKEN.fetch_or(1 << i, AcqRel) >> i & 1 == 0;
        (0..ALL.len()).find(is_new).map(|i| Cold(&ALL[i]))
    }

    /// True from [`close`](Self::close) to [`open`](Self::open).
    pub fn is_closed(&self) -> bool {
        self.0.change(|state, _| (state, state == CLOSED))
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
            inner.set_parts(&contents);
            let worth = if inner.pieces.iter().any(|piece| piece.is_closed) { WORTH_MORE } else { WORTH };
            // SAFETY: passed on to the caller.
            match unsafe { inner.pack(&contents, inner.parts.clone(), worth) } {
                Some(sizes) => (CLOSED, Some(sizes)),
                None => (inner.present_state(), None),
            }
        })
    }

    /// Packs what is open and changed between two addresses from [`changed_places`], while others go on. Their next use of a
    /// piece brings it back. Memory of files stays as it is. Returns the bytes before and after, or None when `is_free` says no:
    /// then the system works with some of the memory. Whoever wants to give it to the system notes that where `is_free` sees it,
    /// then sets a [`fence`], and calls [`bring_back`].
    ///
    /// # Safety
    /// As for [`close`](Self::close), but others can use the memory.
    pub unsafe fn pack(
        &self,
        contents: &Contents<'_>,
        limits: (usize, usize),
        is_free: impl FnOnce() -> bool,
    ) -> Option<(usize, usize)> {
        if !COMES_ALONE {
            return None;
        }
        self.0.change(|state, inner| {
            fence(SeqCst);
            if state == CLOSED || !is_free() {
                return (state, None);
            }
            // Pieces of files can be packed since an earlier sleep, and a fault there can come late. So they are parts, too.
            inner.set_parts(contents);
            let (low, high) = limits;
            let files = contents.mapped.iter().flat_map(Mapped::ranges);
            let mut others: Vec<_> = files.chain([(0, low), (high, usize::MAX)]).collect();
            others.sort_unstable();
            let parts = map::without(inner.parts.clone(), &others);
            // SAFETY: passed on to the caller. Whoever uses the memory meanwhile gets a fault and waits.
            let sizes = unsafe { inner.pack(contents, parts, WORTH_SOME) };
            (inner.present_state(), Some(sizes.unwrap_or_default()))
        })
    }

    /// Forgets a range before its owner changes how it can be used. Its contents are as before.
    pub fn let_go(&self, start: usize, len: usize) {
        self.0.change(|state, inner| {
            let end = start + len;
            inner.bring_back(start, end);
            // A piece that is back answers for each fault in it.
            inner.pieces.retain(|piece| piece.start >= end || piece.start + piece.len <= start);
            if inner.parts.iter().any(|&(at, size)| at < end && start < at + size) {
                let rest = |&(at, size): &(usize, usize)| {
                    let (low, high) = (start.clamp(at, at + size), end.clamp(at, at + size));
                    [(at, low - at), (high, at + size - high)].into_iter().filter(|part| part.1 > 0)
                };
                inner.parts = inner.parts.iter().flat_map(rest).collect();
            }
            CHANGES.fetch_add(1, Relaxed);
            (if state == CLOSED { CLOSED } else { inner.present_state() }, ())
        });
    }

    /// Lets everybody use the memory again. Nobody does before this returns.
    pub fn open(&self) {
        self.0.change(|state, inner| {
            if state != CLOSED {
                return (state, ());
            }
            for i in 0..inner.pieces.len() {
                // Two threads could see half of a piece whose pages stay in their place.
                if !inner.pieces[i].comes_alone() {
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
            self.0.bring_back(start, len);
        }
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
            CHANGES.fetch_add(1, Relaxed);
            (OPEN, ())
        });
        if let Some(i) = ALL.iter().position(|place| std::ptr::eq(place, self.0)) {
            TAKEN.fetch_and(!(1 << i), Release);
        }
    }
}

fn taken() -> impl Iterator<Item = &'static Place> {
    let taken = TAKEN.load(Acquire);
    ALL.iter().enumerate().filter(move |(i, _)| taken >> i & 1 != 0).map(|(_, place)| place)
}

/// Where the changed pages of some parts lie, as start and end, in steps for [`Cold::pack`].
pub fn changed_places(parts: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut bases: Vec<usize> = Vec::new();
    let is_listed = map::own_pages(parts, |_, at| {
        let base = at / PIECE * PIECE;
        if bases.last() != Some(&base) {
            bases.push(base);
        }
    });
    if is_listed.is_none() {
        return Vec::new();
    }
    bases.sort_unstable();
    bases.dedup();
    bases.chunks(SOME).map(|some| (some[0], some[some.len() - 1] + PIECE)).collect()
}

/// Brings the pieces back that have some of these bytes, whoever has packed them.
pub fn bring_back(start: usize, len: usize) {
    taken().filter(|place| place.state.load(Acquire) != OPEN).for_each(|place| place.bring_back(start, len));
}

/// For the handler of memory faults: brings a piece back, or gives a table its page. Then the instruction can run again. None
/// when the address belongs to nothing of that. It takes no memory from the allocator.
pub fn on_fault(address: usize) -> Option<Touch> {
    let mut known = false;
    for place in taken() {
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
    (known || is_late()).then_some(Touch::Done)
}

/// A page was closed when a thread used it, and its owner took it out of the parts before the fault came here. Then the
/// instruction can run again, and a real mistake comes back as the next fault. So this is true once in each thread after such
/// changes.
fn is_late() -> bool {
    let changes = CHANGES.load(Relaxed);
    SEEN.replace(changes) != changes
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

    /// Opens the pieces that have some of the bytes between two addresses.
    fn bring_back(&mut self, start: usize, end: usize) {
        let mut i = self.pieces.partition_point(|piece| piece.start + piece.len <= start);
        while self.pieces.get(i).is_some_and(|piece| piece.start < end) {
            self.open_piece(i);
            i += 1;
        }
    }

    fn set_parts(&mut self, contents: &Contents<'_>) {
        // Memory in two parts would be packed twice, and the second copy would come back over newer contents.
        self.parts = map::joined(contents.parts.clone());
        CHANGES.fetch_add(1, Relaxed);
    }

    /// Packs the changed pages of parts that are open. Returns the bytes before and after, or None when all of it is as before,
    /// because it would not save as much as `worth`.
    ///
    /// # Safety
    /// As for [`Cold::close`].
    unsafe fn pack(
        &mut self,
        contents: &Contents<'_>,
        parts: Vec<(usize, usize)>,
        worth: usize,
    ) -> Option<(usize, usize)> {
        let page = page_size();
        self.pieces.retain(|piece| piece.is_closed);
        let packed: Vec<_> = self.pieces.iter().map(|piece| (piece.start, piece.len)).collect();
        let ranges: Vec<_> = parts.into_iter().flat_map(|part| gaps(part, within(&packed, part))).collect();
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
        let new_rooms = || Rooms { pages: vec![0; PIECE], words: words::Room::new(PIECE) };
        let mut rooms = self.room.take().unwrap_or_else(new_rooms);
        let mut packer = Packer { mapped: contents.mapped, dead: Dead(contents.dead), before: vec![0; page] };
        let (mut before, mut after) = (0, 0);
        let mut new: Vec<Piece> = Vec::with_capacity(own.len());
        // Pages that nobody could pack, which stay where they are.
        let mut stays: Vec<(usize, usize)> = Vec::new();
        for own in &own {
            let (start, len) = ranges[own.range];
            let (from, to) = (own.base.max(start), (own.base + PIECE).min(start + len));
            let is_mapped = contents.mapped.iter().any(|mapped| mapped.has_some_of(from, to));
            let source = contents.mapped.iter().find_map(|mapped| mapped.source(from, to));
            let can_go = !is_mapped || source.is_some() || access::DROPS_CHANGES;
            match can_go.then(|| packer.pack(own, &mut rooms)).flatten() {
                Some(Packed { pages, differences, bytes }) => {
                    before += own.pages.count_ones() as usize * page;
                    after += bytes.len();
                    if pages != 0 {
                        let (start, len) = (from, to - from);
                        let (is_closed, is_squeezed) = (true, false);
                        new.push(Piece {
                            start,
                            len,
                            pages,
                            differences,
                            is_mapped,
                            source,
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
        // The room for the faults is ready, but takes no memory while nobody wakes up.
        crate::pages::empty(&mut rooms.pages);
        rooms.words.empty();
        self.room = Some(rooms);
        if before < after + worth {
            give_up();
            return None;
        }
        // Everything but the pieces and what stays is as in a file, or zero, and comes back like that.
        let mut keep: Vec<_> = new.iter().map(|piece| (piece.start, piece.len)).chain(stays).collect();
        keep.sort_unstable();
        for range in &ranges {
            for (start, len) in gaps(*range, within(&keep, *range)) {
                let is_mapped = contents.mapped.iter().any(|mapped| mapped.has_some_of(start, start + len));
                forget_pages(start, len, is_mapped);
            }
        }
        for run in new.chunk_by(|a, b| !a.is_mapped && !b.is_mapped && a.start + a.len == b.start) {
            let len = run.iter().map(|piece| piece.len).sum();
            // SAFETY: the pages are packed, and the caller gives them away.
            unsafe { shut(run[0].start, len, run[0].is_mapped, run[0].source.as_ref()) };
        }
        let shut: Vec<_> = new.iter().map(|piece| (piece.start, piece.len)).collect();
        for range in &ranges {
            gaps(*range, within(&shut, *range)).into_iter().for_each(|(start, len)| make_usable(start, len));
        }
        self.pieces.append(&mut new);
        self.pieces.sort_unstable_by_key(|piece| piece.start);
        Some((before, after))
    }

    /// Brings a piece back. Other threads see all of it or nothing if it [comes alone](Piece::comes_alone).
    fn open_piece(&mut self, i: usize) {
        let page = page_size();
        let (piece, Some(Rooms { pages: room, words })) = (&mut self.pieces[i], &mut self.room) else {
            return;
        };
        if !std::mem::replace(&mut piece.is_closed, false) {
            return;
        }
        BACK.fetch_add(piece.pages.count_ones() as usize * page, Relaxed);
        let used = &mut room[..piece.pages.count_ones() as usize * page];
        if !words::unpack(&piece.bytes, used, words) {
            // Somebody has written over the packed bytes.
            std::process::abort();
        }
        let base = piece.start / PIECE * PIECE;
        // They are made elsewhere and come all at once.
        let new = match &piece.source {
            Some((file, offset)) => crate::pages::new_from_file(file, *offset, piece.len),
            None if piece.is_mapped => None,
            None => crate::pages::new_usable(piece.len),
        };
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
