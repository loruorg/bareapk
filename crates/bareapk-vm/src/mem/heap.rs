//! Allocation. Small objects are bumped into free lines of blocks, large ones get whole pages.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use super::cards::Cards;
use super::idle::Activity;
use super::space::{
    APP_OBJECTS, BITS_LEN, HEAP_LIMIT, HEAP_START, LINES_LEN, LINES_START, MARKS_START, STARTS_START, Space,
};
use super::sys;

pub const BLOCK: u32 = 0x8000;
pub const LINE: u32 = 128;
const LINES: usize = (BLOCK / LINE) as usize;
/// Objects from this size on get pages of their own.
pub const LARGE: u32 = 0x2000;
const LARGE_UNIT: u32 = 0x1000;
/// The heap grows by this much. It is a multiple of the page size of each system.
const CHUNK: u32 = 0x10_0000;
/// So many blocks get their pages at once.
const TOGETHER: usize = 4;

/// What a block is used for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum BlockState {
    /// Not part of the heap yet, or part of the large objects.
    None = 0,
    /// Empty and full of zeros.
    Clean,
    /// Empty, with old contents.
    Free,
    /// Has free lines.
    Holes,
    /// A thread allocates in it, or has done so since the last collection.
    Used,
    /// Objects that live as long as the runtime.
    Immortal,
    /// No free lines, and nothing new.
    Full,
}

/// One bit for each 8 bytes of the heap.
pub struct Bits(*mut AtomicU64);

// SAFETY: the words are atomic and the memory lives as long as the value.
unsafe impl Send for Bits {}
// SAFETY: as above.
unsafe impl Sync for Bits {}

impl Bits {
    /// The table at a fixed place of the range. The first `ready` bytes of it are there already.
    fn new(space: &Space, place: u32, ready: u32) -> std::io::Result<Bits> {
        space.commit_late(place + ready, BITS_LEN - ready)?;
        Ok(Bits(space.at(place).cast()))
    }

    /// A table in other memory, which has [`BITS_LEN`] bytes.
    pub(super) fn at(table: *mut u64) -> Bits {
        Bits(table.cast())
    }

    pub fn address(&self) -> usize {
        self.0 as usize
    }

    #[inline(always)]
    pub fn word(&self, offset: u32) -> &AtomicU64 {
        let i = ((offset - HEAP_START) >> 9) as usize;
        debug_assert!(i * 8 < BITS_LEN as usize);
        // SAFETY: offsets of the heap are below HEAP_LIMIT, so the word is in the table.
        unsafe { &*self.0.add(i) }
    }

    #[inline(always)]
    pub fn get(&self, offset: u32) -> bool {
        self.word(offset).load(Relaxed) >> (offset >> 3 & 63) & 1 != 0
    }

    /// Sets a bit that no other thread changes at the same time.
    #[inline(always)]
    pub fn set_alone(&self, offset: u32) {
        let w = self.word(offset);
        w.store(w.load(Relaxed) | 1 << (offset >> 3 & 63), Relaxed);
    }

    /// Sets a bit. True if it was not set before.
    #[inline(always)]
    pub fn set(&self, offset: u32) -> bool {
        let bit = 1 << (offset >> 3 & 63);
        let w = self.word(offset);
        w.load(Relaxed) & bit == 0 && w.fetch_or(bit, Relaxed) & bit == 0
    }

    pub fn clear(&self, offset: u32) {
        self.word(offset).fetch_and(!(1 << (offset >> 3 & 63)), Relaxed);
    }

    /// The last set bit at or below `offset`, but not below `floor`.
    pub fn last_at(&self, offset: u32, floor: u32) -> Option<u32> {
        let bit = offset >> 3 & 63;
        let mut bits = self.word(offset).load(Relaxed) & (u64::MAX >> (63 - bit));
        let mut start = offset & !511;
        loop {
            if bits != 0 {
                let found = start + (63 - bits.leading_zeros()) * 8;
                return (found >= floor).then_some(found);
            }
            if start <= floor {
                return None;
            }
            start -= 512;
            bits = self.word(start).load(Relaxed);
        }
    }
}

/// The place where one thread allocates.
#[derive(Default)]
#[repr(C)]
pub struct Bump {
    pub cur: Cell<u32>,
    pub end: Cell<u32>,
    /// Lines behind `end` that this thread may still use, up to the end of the block.
    block_end: Cell<u32>,
    /// A whole block for objects that do not fit into the current hole.
    big_cur: Cell<u32>,
    big_end: Cell<u32>,
}

#[derive(Default)]
struct Large {
    /// Offset and length of each object, for lookups from the middle of an object.
    objects: BTreeMap<u32, u32>,
    free: BTreeMap<u32, u32>,
    free_by_size: BTreeSet<(u32, u32)>,
}

impl Large {
    fn give(&mut self, mut start: u32, mut len: u32) {
        if let Some((s, l)) =
            self.free.range(..start).next_back().map(|(s, l)| (*s, *l)).filter(|(s, l)| s + l == start)
        {
            self.free.remove(&s);
            self.free_by_size.remove(&(l, s));
            (start, len) = (s, len + l);
        }
        if let Some(l) = self.free.remove(&(start + len)) {
            self.free_by_size.remove(&(l, start + len));
            len += l;
        }
        self.free.insert(start, len);
        self.free_by_size.insert((len, start));
    }

    fn take(&mut self, len: u32) -> Option<u32> {
        let (size, start) = *self.free_by_size.range((len, 0)..).next()?;
        self.free_by_size.remove(&(size, start));
        self.free.remove(&start);
        if size > len {
            self.free.insert(start + len, size - len);
            self.free_by_size.insert((size - len, start + len));
        }
        self.objects.insert(start, len);
        Some(start)
    }
}

/// The parts that need a lock. Threads take it once for each block, not for each object.
struct Blocks {
    clean: Vec<u32>,
    /// How many blocks at the end of `clean` have got their pages. A block that was only made clean has none.
    ready: usize,
    free: Vec<u32>,
    holes: Vec<u32>,
    /// Small objects grow up from the start of the range and large ones down from its end.
    low: u32,
    high: u32,
    large: Large,
    immortal: (u32, u32),
    /// The end of the objects of an app that have fixed places, or [`APP_OBJECTS`].
    app_end: u32,
    /// Large objects of the start image by their place. They stay.
    ahead_large: &'static [[u32; 2]],
}

/// The parts of the heap that a start image has.
#[derive(Default, Clone, Copy)]
pub(crate) struct HeapImage {
    /// Bytes of the table of object starts.
    pub starts: u32,
    /// The end of the part for small objects.
    pub end: u32,
    pub large: &'static [[u32; 2]],
}

/// What a collection has found.
pub(crate) struct Found {
    /// Which objects it has reached.
    pub marks: Bits,
    /// Which lines they cover.
    lines: &'static [AtomicU64],
}

impl Found {
    fn new(space: &Space, table: usize) -> std::io::Result<Found> {
        let marks = Bits::new(space, MARKS_START[table], 0)?;
        space.commit_late(LINES_START[table], LINES_LEN)?;
        // SAFETY: the memory is usable, aligned and full of zeros, and it lives as long as the space, which the heap keeps.
        let lines = unsafe {
            std::slice::from_raw_parts(space.at(LINES_START[table]).cast(), LINES_LEN as usize / 8)
        };
        Ok(Found { marks, lines })
    }

    fn lines_of(&self, block: u32) -> &[AtomicU64] {
        let i = Heap::index(block) * LINES / 64;
        &self.lines[i..i + LINES / 64]
    }

    /// Marks the lines that an object covers.
    pub fn mark_lines(&self, offset: u32, size: u32) {
        let first = ((offset - HEAP_START) / LINE) as usize;
        let last = ((offset - HEAP_START + size - 1) / LINE) as usize;
        for line in first..=last {
            let (word, bit) = (&self.lines[line / 64], 1 << (line % 64));
            if word.load(Relaxed) & bit == 0 {
                word.fetch_or(bit, Relaxed);
            }
        }
    }
}

pub struct Heap {
    pub space: Arc<Space>,
    /// Which offsets are the start of an object.
    pub starts: Bits,
    /// The result of the last collection, which counts, and a table for a collection that works beside the app.
    found: [Found; 2],
    /// Which of the two counts.
    now: AtomicUsize,
    /// A collection works beside the app. Until it is done, new objects lead to no other one.
    pub(crate) is_marking: AtomicBool,
    /// Which objects got a reference since then.
    pub(crate) cards: Cards,
    /// The start image has all small objects in front of this place. It is the start of the heap if there is no image.
    pub(crate) ahead_end: u32,
    states: Box<[AtomicU8]>,
    blocks: Mutex<Blocks>,
    limit: u32,
    max: AtomicUsize,
    /// Bytes of blocks and large objects that were handed out since the last collection.
    since: AtomicUsize,
    /// The same for all collections before.
    before: AtomicU64,
    /// Memory outside of the heap that dies with objects, since then.
    native: AtomicUsize,
    /// Bytes that were alive after the last collection.
    live: AtomicUsize,
    /// The same for the last one that looked at all objects.
    full_live: AtomicUsize,
    trigger: AtomicUsize,
    /// The least new memory that leads to a collection. See [`Heap::adapt`].
    step: AtomicUsize,
    pub(crate) activity: Arc<Activity>,
}

/// While an app starts, it makes objects that stay, and a collection would only cost time.
const START_STEP: usize = 8 << 20;
/// Afterwards short-lived objects share this much memory.
const LEAST_STEP: usize = 2 << 20;
const MOST_STEP: usize = 32 << 20;

/// A size that the range has room for, and that the runtime can start with.
fn within(max: usize) -> usize {
    max.clamp(16 << 20, (HEAP_LIMIT - HEAP_START) as usize)
}

impl Heap {
    pub(crate) fn new(space: Arc<Space>, max: usize, ahead: HeapImage) -> std::io::Result<Heap> {
        let max = within(max);
        let count = ((HEAP_LIMIT - HEAP_START) / BLOCK) as usize;
        let ahead_end = ahead.end.max(HEAP_START);
        let state = |i: usize| {
            let is_ahead = HEAP_START + i as u32 * BLOCK < ahead_end;
            if is_ahead { BlockState::Immortal } else { BlockState::None }
        };
        let page = sys::PAGE as u32;
        let heap = Heap {
            starts: Bits::new(&space, STARTS_START, ahead.starts)?,
            found: [Found::new(&space, 0)?, Found::new(&space, 1)?],
            now: AtomicUsize::new(0),
            is_marking: AtomicBool::new(false),
            cards: Cards::new(&space)?,
            space,
            ahead_end,
            states: (0..count).map(|i| AtomicU8::new(state(i) as u8)).collect(),
            blocks: Mutex::new(Blocks {
                clean: Vec::new(),
                ready: 0,
                free: Vec::new(),
                holes: Vec::new(),
                low: ahead_end.next_multiple_of(page),
                high: ahead.large.first().map_or(APP_OBJECTS, |l| l[0] & !(page - 1)),
                large: Large::default(),
                immortal: (0, 0),
                app_end: APP_OBJECTS,
                ahead_large: ahead.large,
            }),
            limit: HEAP_LIMIT,
            max: AtomicUsize::new(max),
            since: AtomicUsize::new(0),
            before: AtomicU64::new(0),
            native: AtomicUsize::new(0),
            step: AtomicUsize::new(START_STEP),
            activity: Arc::default(),
            live: AtomicUsize::new(0),
            full_live: AtomicUsize::new(0),
            trigger: AtomicUsize::new(START_STEP),
        };
        for [at, _] in ahead.large {
            heap.starts.set_alone(*at);
            // They are old from the start, like the small ones, which the collector knows by their place.
            heap.found().marks.set_alone(*at);
        }
        Ok(heap)
    }

    /// The end of the part for small objects, and each large object with its length. For the maker of a start image.
    pub(crate) fn parts(&self) -> (u32, Vec<[u32; 2]>) {
        let b = self.lock();
        let used =
            |b: &u32| !matches!(self.state(*b), BlockState::None | BlockState::Clean | BlockState::Free);
        let last = (HEAP_START..b.low).step_by(BLOCK as usize).rev().find(used);
        let end = last.map_or(HEAP_START, |b| b + BLOCK);
        (end, b.large.objects.iter().map(|(at, len)| [*at, *len]).collect())
    }

    /// Fills everything that is not part of an object with zeros. The world is stopped after a collection.
    pub(crate) fn clear_free(&self, size: impl Fn(u32) -> u32) {
        let (end, _) = self.parts();
        let mut at = HEAP_START;
        let clear = |from: u32, to: u32| {
            // SAFETY: no object lies between the two places.
            unsafe { std::ptr::write_bytes(self.space.at(from), 0, (to - from) as usize) }
        };
        for start in (HEAP_START..end).step_by(512) {
            let mut bits = self.starts.word(start).load(Relaxed);
            while bits != 0 {
                let object = start + bits.trailing_zeros() * 8;
                clear(at, object);
                at = object + size(object);
                bits &= bits - 1;
            }
        }
        clear(at, end);
    }

    fn lock(&self) -> MutexGuard<'_, Blocks> {
        self.blocks.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn index(offset: u32) -> usize {
        ((offset - HEAP_START) / BLOCK) as usize
    }

    pub fn state(&self, offset: u32) -> BlockState {
        match self.states[Self::index(offset)].load(Relaxed) {
            1 => BlockState::Clean,
            2 => BlockState::Free,
            3 => BlockState::Holes,
            4 => BlockState::Used,
            5 => BlockState::Immortal,
            6 => BlockState::Full,
            _ => BlockState::None,
        }
    }

    fn set_state(&self, offset: u32, state: BlockState) {
        self.states[Self::index(offset)].store(state as u8, Relaxed);
    }

    pub fn max(&self) -> usize {
        self.max.load(Relaxed)
    }

    /// Lets the heap grow to another size.
    pub(crate) fn set_max(&self, max: usize) {
        self.max.store(within(max), Relaxed);
    }

    /// Bytes that were handed out since the last collection, counted in blocks.
    pub fn since(&self) -> usize {
        self.since.load(Relaxed)
    }

    /// Bytes that were handed out in the whole life of the heap.
    pub fn handed_out(&self) -> u64 {
        self.before.load(Relaxed) + self.since() as u64
    }

    /// Bytes in use, counted in whole blocks since the last collection.
    pub fn used(&self) -> usize {
        self.live.load(Relaxed) + self.since.load(Relaxed)
    }

    pub fn wants_collection(&self) -> bool {
        self.since() + self.native.load(Relaxed) >= self.trigger.load(Relaxed)
    }

    /// Notes memory outside of the heap that dies with objects, so that it also leads to collections.
    pub fn note_native(&self, bytes: usize) {
        self.native.fetch_add(bytes, Relaxed);
    }

    /// Allocates `size` bytes of zeros, a multiple of 8, and marks the start of an object. None if the heap is full
    /// or a collection is due and `force` is not set.
    #[inline(always)]
    pub fn alloc(&self, bump: &Bump, size: u32, force: bool) -> Option<u32> {
        debug_assert!(size.is_multiple_of(8) && size >= 8);
        let at = bump.cur.get();
        if size <= bump.end.get() - at {
            bump.cur.set(at + size);
            self.starts.set_alone(at);
            return Some(at);
        }
        self.alloc_slow(bump, size, force)
    }

    #[cold]
    fn alloc_slow(&self, bump: &Bump, size: u32, force: bool) -> Option<u32> {
        if size >= LARGE {
            return self.alloc_large(size, force);
        }
        if size > LINE && bump.end.get() != bump.cur.get() {
            // Do not give up a hole for one object that is too long for it.
            if size > bump.big_end.get() - bump.big_cur.get() {
                let block = self.empty_block(force)?;
                bump.big_cur.set(block);
                bump.big_end.set(block + BLOCK);
            }
            let at = bump.big_cur.get();
            bump.big_cur.set(at + size);
            self.starts.set_alone(at);
            return Some(at);
        }
        while size > bump.end.get() - bump.cur.get() {
            self.next_hole(bump, force)?;
        }
        self.alloc(bump, size, force)
    }

    fn next_hole(&self, bump: &Bump, force: bool) -> Option<()> {
        let mut from = bump.end.get();
        if from == bump.block_end.get() {
            from = self.next_block(force)?;
            bump.block_end.set(from + BLOCK);
        }
        let end = bump.block_end.get();
        let base = end - BLOCK;
        if self.lines_of(base).iter().all(|w| w.load(Relaxed) == 0) && from == base {
            bump.cur.set(base);
            bump.end.set(end);
            return Some(());
        }
        let lines = &self.found().lines;
        let is_free = |line: u32| {
            let i = Self::index(base) * LINES + line as usize;
            lines[i / 64].load(Relaxed) >> (i % 64) & 1 == 0
        };
        let mut line = (from - base) / LINE;
        while line < LINES as u32 && !is_free(line) {
            line += 1;
        }
        let start = line;
        while line < LINES as u32 && is_free(line) {
            line += 1;
        }
        let (start, stop) = (base + start * LINE, base + line * LINE);
        // SAFETY: the lines are free and belong to this thread.
        unsafe { std::ptr::write_bytes(self.space.at(start), 0, (stop - start) as usize) };
        bump.cur.set(start);
        bump.end.set(stop);
        Some(())
    }

    /// What the last collection has found.
    pub(crate) fn found(&self) -> &Found {
        &self.found[self.now.load(Relaxed)]
    }

    /// The table for the next one that works beside the app.
    pub(crate) fn next_found(&self) -> &Found {
        &self.found[1 - self.now.load(Relaxed)]
    }

    /// Lets the other table count. The world is stopped.
    pub(crate) fn turn_found(&self) {
        self.now.fetch_xor(1, Relaxed);
    }

    /// True for an object that was there at the last collection.
    pub fn is_old(&self, offset: u32) -> bool {
        self.found().marks.get(offset)
    }

    fn lines_of(&self, block: u32) -> &[AtomicU64] {
        self.found().lines_of(block)
    }

    fn may_grow(&self, by: usize, force: bool) -> bool {
        let used = self.used() + by;
        // While a collection works beside the app, no other one can start. It is done soon.
        used <= self.max() && (force || !self.wants_collection() || self.is_marking.load(Relaxed))
    }

    fn next_block(&self, force: bool) -> Option<u32> {
        let mut b = self.lock();
        if let Some(block) = b.holes.pop() {
            // Half of a block is a fair guess for its holes.
            self.since.fetch_add(BLOCK as usize / 2, Relaxed);
            self.activity.note();
            self.set_state(block, BlockState::Used);
            return Some(block);
        }
        drop(b);
        self.empty_block(force)
    }

    /// A block of zeros.
    fn empty_block(&self, force: bool) -> Option<u32> {
        if !self.may_grow(BLOCK as usize, force) {
            return None;
        }
        let mut b = self.lock();
        let (block, dirty) = match b.free.pop() {
            Some(block) => (block, true),
            None => (self.clean_block(&mut b)?, false),
        };
        drop(b);
        self.since.fetch_add(BLOCK as usize, Relaxed);
        self.activity.note();
        self.set_state(block, BlockState::Used);
        if dirty {
            // SAFETY: the block is empty and belongs to this thread now.
            unsafe { std::ptr::write_bytes(self.space.at(block), 0, BLOCK as usize) };
        }
        Some(block)
    }

    fn clean_block(&self, b: &mut Blocks) -> Option<u32> {
        if b.clean.is_empty() {
            if b.high - b.low < CHUNK {
                return None;
            }
            self.space.commit(b.low, CHUNK).ok()?;
            b.clean.extend((0..CHUNK / BLOCK).rev().map(|i| b.low + i * BLOCK));
            for block in &b.clean {
                self.set_state(*block, BlockState::Clean);
            }
            b.low += CHUNK;
            b.ready = 0;
        }
        if b.ready == 0 {
            // New pages come faster together than with a fault for each.
            let first = *b.clean.last()?;
            let next = b.clean.iter().rev().take(TOGETHER).enumerate();
            let count = next.take_while(|(i, block)| **block == first + *i as u32 * BLOCK).count();
            if bareapk_mem::populate(self.space.at(first) as usize, count * BLOCK as usize) {
                b.ready = count;
            }
        }
        b.ready = b.ready.saturating_sub(1);
        b.clean.pop()
    }

    fn alloc_large(&self, size: u32, force: bool) -> Option<u32> {
        let len = size.checked_next_multiple_of(LARGE_UNIT)?;
        if !self.may_grow(len as usize, force) {
            return None;
        }
        let mut b = self.lock();
        let at = match b.large.take(len) {
            Some(at) => {
                drop(b);
                // SAFETY: the pages are free and belong to this object now.
                unsafe { std::ptr::write_bytes(self.space.at(at), 0, len as usize) };
                at
            }
            None => {
                let grow = len.checked_next_multiple_of(CHUNK)?;
                if b.high - b.low < grow {
                    return None;
                }
                self.space.commit(b.high - grow, grow).ok()?;
                b.high -= grow;
                let start = b.high;
                b.large.give(start, grow);
                let at = b.large.take(len)?;
                drop(b);
                // The merged range can go on with pages that were used before.
                if at < start || at + len > start + grow {
                    // SAFETY: as above.
                    unsafe { std::ptr::write_bytes(self.space.at(at), 0, len as usize) };
                }
                at
            }
        };
        self.since.fetch_add(len as usize, Relaxed);
        self.activity.note();
        self.starts.set(at);
        Some(at)
    }

    /// Allocates an object that is never freed.
    pub fn alloc_immortal(&self, size: u32) -> Option<u32> {
        let mut b = self.lock();
        if size > BLOCK {
            return None;
        }
        if size > b.immortal.1 - b.immortal.0 {
            let block = self.clean_block(&mut b)?;
            self.set_state(block, BlockState::Immortal);
            b.immortal = (block, block + BLOCK);
        }
        let at = b.immortal.0;
        b.immortal.0 += size;
        self.starts.set(at);
        Some(at)
    }

    /// Lets immortal objects go to the part for those of an app from now on, for the maker of its image.
    pub(crate) fn fill_app_part(&self) -> std::io::Result<()> {
        self.space.open_app_objects()?;
        let mut b = self.lock();
        b.immortal = (APP_OBJECTS, HEAP_LIMIT);
        b.app_end = HEAP_LIMIT;
        (APP_OBJECTS..HEAP_LIMIT)
            .step_by(BLOCK as usize)
            .for_each(|b| self.set_state(b, BlockState::Immortal));
        Ok(())
    }

    /// The end of the objects in that part.
    pub(crate) fn app_part_end(&self) -> u32 {
        self.lock().immortal.0
    }

    /// The bits for the starts of the objects in that part.
    pub(crate) fn app_part_starts(&self, end: u32) -> Vec<u64> {
        (APP_OBJECTS..end).step_by(512).map(|at| self.starts.word(at).load(Relaxed)).collect()
    }

    /// Takes an object out of that part that no session may see.
    pub(crate) fn forget_object(&self, at: u32, size: u32) {
        debug_assert!((APP_OBJECTS..HEAP_LIMIT).contains(&at));
        self.starts.clear(at);
        // SAFETY: the object has this size, and no code uses it any more.
        unsafe { std::ptr::write_bytes(self.space.at(at), 0, size as usize) };
    }

    /// Takes over the objects of an app image, whose memory is there already. `starts` has the bits for their starts.
    pub(crate) fn take_app_part(&self, end: u32, starts: &[u64]) {
        let mut b = self.lock();
        b.app_end = end.next_multiple_of(BLOCK);
        (APP_OBJECTS..end).step_by(BLOCK as usize).for_each(|b| self.set_state(b, BlockState::Immortal));
        for (at, bits) in (APP_OBJECTS..b.app_end).step_by(512).zip(starts) {
            self.starts.word(at).store(*bits, Relaxed);
        }
    }

    /// The object that a word on a machine stack points into, if there is one.
    pub fn find_object(&self, offset: u32) -> Option<u32> {
        if !(HEAP_START..self.limit).contains(&offset) {
            return None;
        }
        match self.state(offset) {
            BlockState::None => {
                let b = self.lock();
                let own = b.large.objects.range(..=offset).next_back().map(|(start, len)| [*start, *len]);
                let after = b.ahead_large.partition_point(|l| l[0] <= offset);
                let ahead = after.checked_sub(1).map(|i| b.ahead_large[i]);
                [own, ahead].into_iter().flatten().find(|[start, len]| offset - start < *len).map(|l| l[0])
            }
            BlockState::Clean | BlockState::Free => None,
            _ => self.starts.last_at(offset & !7, offset & !(BLOCK - 1)),
        }
    }

    /// True if `offset` is the start of an object.
    #[inline]
    pub fn is_object(&self, offset: u32) -> bool {
        (HEAP_START..self.limit).contains(&offset) && offset.is_multiple_of(8) && self.starts.get(offset)
    }

    pub fn is_large(&self, offset: u32) -> bool {
        self.state(offset) == BlockState::None
    }

    /// Calls `f` with each object of the heap. The world is stopped.
    pub fn each_object(&self, mut f: impl FnMut(u32)) {
        let b = self.lock();
        let ahead = b.ahead_large.iter().map(|l| l[0]);
        let (low, large): (u32, Vec<u32>) = (b.low, b.large.objects.keys().copied().chain(ahead).collect());
        let app = APP_OBJECTS..b.app_end;
        drop(b);
        for start in (HEAP_START..low).step_by(512).chain(app.step_by(512)) {
            let mut bits = self.starts.word(start).load(Relaxed);
            while bits != 0 {
                f(start + bits.trailing_zeros() * 8);
                bits &= bits - 1;
            }
        }
        large.into_iter().for_each(f);
    }

    /// The large objects of the start image.
    pub(crate) fn ahead_large(&self) -> &'static [[u32; 2]] {
        self.lock().ahead_large
    }

    /// Calls `f` with each small object that has bytes between two places.
    pub(crate) fn each_object_between(&self, from: u32, to: u32, mut f: impl FnMut(u32)) {
        // The first one can start in front of the part. An object of another block ends before.
        let first = self.starts.last_at(from, from & !(BLOCK - 1)).unwrap_or(from);
        for start in (first & !511..to).step_by(512) {
            let mut bits = self.starts.word(start).load(Relaxed);
            while bits != 0 {
                let object = start + bits.trailing_zeros() * 8;
                bits &= bits - 1;
                if (first..to).contains(&object) {
                    f(object);
                }
            }
        }
    }

    /// The parts of the range that can have objects: small ones, large ones, and those of an app with fixed places.
    pub(crate) fn used_parts(&self) -> [(u32, u32); 3] {
        let b = self.lock();
        [(HEAP_START, b.low), (b.high, APP_OBJECTS), (APP_OBJECTS, b.app_end)]
    }

    /// Empties a table for a collection that looks at all objects.
    pub(crate) fn forget(&self, found: &Found) {
        // Lines and small objects of the image are never free, so they have no marks.
        let parts = self.used_parts();
        let low = parts[0].1;
        let (first, last) = (Self::index(self.ahead_end), (low - HEAP_START).div_ceil(BLOCK) as usize);
        // Pages of the tables that are all zero stay as they are.
        let clear = |word: &AtomicU64| {
            if word.load(Relaxed) != 0 {
                word.store(0, Relaxed);
            }
        };
        found.lines[first * LINES / 64..last * LINES / 64].iter().for_each(clear);
        for (from, to) in [(self.ahead_end, low), parts[1], parts[2]] {
            (from..to).step_by(512).for_each(|start| clear(found.marks.word(start)));
        }
    }

    /// True if a collection that looks at all objects can free much of what the ones since the last such one have kept.
    pub(crate) fn wants_full(&self) -> bool {
        /// An app that starts makes some megabytes that stay. The collection at rest looks at them soon.
        const LEAST: usize = 16 << 20;
        let (live, before) = (self.live.load(Relaxed), self.full_live.load(Relaxed));
        live > before + before / 2 + LEAST
    }

    /// True if there is so little room that a collection of new objects alone does not help for long.
    pub(crate) fn is_nearly_full(&self) -> bool {
        self.used() + self.step.load(Relaxed) > self.max()
    }

    /// Frees each object without a mark. The callers have given up their [`Bump`]s before. `full` tells that old objects can
    /// be among them.
    pub fn sweep(&self, full: bool) -> usize {
        let marks = &self.found().marks;
        let mut b = self.lock();
        let b = &mut *b;
        b.holes.clear();
        b.free.clear();
        let mut live = 0;
        for block in (self.ahead_end..b.low).step_by(BLOCK as usize) {
            let before = self.state(block);
            if matches!(before, BlockState::Clean | BlockState::None | BlockState::Immortal) {
                continue;
            }
            let used: u32 = self.lines_of(block).iter().map(|w| w.load(Relaxed).count_ones()).sum();
            if full || before == BlockState::Used {
                for start in (block..block + BLOCK).step_by(512) {
                    self.starts.word(start).store(marks.word(start).load(Relaxed), Relaxed);
                }
            }
            live += (used * LINE) as usize;
            let state = match used as usize {
                0 => BlockState::Free,
                // Blocks with few free lines cost more to look through than they give.
                n if n <= LINES - LINES / 8 => BlockState::Holes,
                _ => BlockState::Full,
            };
            match state {
                BlockState::Free => b.free.push(block),
                BlockState::Holes => b.holes.push(block),
                _ => {}
            }
            self.set_state(block, state);
        }
        // Low addresses are used first, so the end of the heap becomes empty.
        b.free.reverse();
        b.holes.reverse();
        let dead: Vec<(u32, u32)> =
            b.large.objects.iter().filter(|(at, _)| !marks.get(**at)).map(|(a, l)| (*a, *l)).collect();
        for (at, len) in dead {
            self.starts.clear(at);
            b.large.objects.remove(&at);
            // Whole pages of the host go back to it.
            let page = sys::PAGE as u32;
            let (from, to) = (at.next_multiple_of(page), (at + len) & !(page - 1));
            if from < to {
                // SAFETY: the object is dead, and the pages contain nothing else.
                unsafe { sys::discard(self.space.at(from), (to - from) as usize) };
            }
            b.large.give(at, len);
        }
        live += b.large.objects.values().map(|len| *len as usize).sum::<usize>();
        self.live.store(live, Relaxed);
        if full {
            self.full_live.store(live, Relaxed);
        }
        self.before.fetch_add(self.since.swap(0, Relaxed) as u64, Relaxed);
        self.native.store(0, Relaxed);
        self.set_trigger(live);
        live
    }

    fn set_trigger(&self, live: usize) {
        /// A collection looks at each block once, and this many bytes of them take little of its time.
        const PART: usize = 32;
        let room = self.max().saturating_sub(live);
        let wanted = self.step.load(Relaxed).max(live / PART);
        self.trigger.store(wanted.min(room.max(1 << 20)), Relaxed);
    }

    /// Chooses the step after a collection that paused the app for `pause`, `between` after the one before. An app that makes
    /// much garbage gets more memory, so that collections take little of its time.
    pub fn adapt(&self, pause: Duration, between: Duration) {
        const MUCH: u32 = 25;
        const LITTLE: u32 = 200;
        /// Longer pauses can cost a frame. Most of a pause goes to the objects that came since the last one.
        const LONG: Duration = Duration::from_millis(4);
        let step = self.step.load(Relaxed);
        let new = if pause * MUCH > between && pause * 2 <= LONG {
            (step * 2).min(MOST_STEP)
        } else if pause * LITTLE < between || pause > LONG {
            (step / 2).max(LEAST_STEP)
        } else {
            return;
        };
        self.step.store(new, Relaxed);
        self.set_trigger(self.live.load(Relaxed));
    }

    /// The app has started and stands still. What it makes from now on is mostly garbage.
    pub fn settle(&self) {
        self.step.store(LEAST_STEP, Relaxed);
        self.set_trigger(self.live.load(Relaxed));
    }

    /// Start and length of the memory between the objects that nobody has taken, in order. Whoever gets it writes zeros first.
    /// The world stands still, and no collection runs.
    pub fn dead_parts(&self) -> Vec<(usize, usize)> {
        let b = self.lock();
        let mut blocks: Vec<(u32, bool)> = b.holes.iter().map(|block| (*block, false)).collect();
        blocks.extend(b.free.iter().map(|block| (*block, true)));
        blocks.sort_unstable();
        let mut out: Vec<(usize, usize)> = Vec::new();
        for (block, is_empty) in blocks {
            let at = self.space.at(block) as usize;
            if is_empty {
                out.push((at, BLOCK as usize));
                continue;
            }
            for (i, used) in self.lines_of(block).iter().enumerate() {
                let (mut free, first) = (!used.load(Relaxed), i * 64);
                while free != 0 {
                    let from = free.trailing_zeros() as usize;
                    let count = (free >> from).trailing_ones() as usize;
                    let start = at + (first + from) * LINE as usize;
                    match out.last_mut() {
                        Some((last, len)) if *last + *len == start => *len += count * LINE as usize,
                        _ => out.push((start, count * LINE as usize)),
                    }
                    free = if from + count == 64 { 0 } else { free & !0 << (from + count) };
                }
            }
        }
        out
    }

    /// Gives pages back to the system that no object uses: those of empty blocks, and whole pages between objects. No
    /// collection runs meanwhile. `bring_back` gets the address of each block that has to be full of zeros afterwards, because
    /// packed pages would come back as they were.
    pub fn trim(&self, bring_back: impl Fn(*const u8, usize)) {
        let mut b = self.lock();
        let b = &mut *b;
        for block in b.clean.iter().rev().take(std::mem::take(&mut b.ready)) {
            // SAFETY: the block is empty.
            unsafe { sys::forget(self.space.at(*block), BLOCK as usize) };
        }
        // Threads take blocks out of these lists under the lock, so nobody uses the ones that are in them.
        b.free.retain(|block| {
            bring_back(self.space.at(*block), BLOCK as usize);
            // SAFETY: the block is empty.
            let zeroed = unsafe { sys::forget(self.space.at(*block), BLOCK as usize) };
            if zeroed {
                self.set_state(*block, BlockState::Clean);
                b.clean.push(*block);
            }
            !zeroed
        });
        let page = sys::page_size() as u32;
        for block in &b.holes {
            for (from, to) in free_pages(self.lines_of(*block), page) {
                // SAFETY: the lines are free, and whoever gets them writes zeros first.
                unsafe { sys::forget(self.space.at(block + from), (to - from) as usize) };
            }
        }
    }
}

/// The parts of a block that consist of whole pages without a used line.
fn free_pages(lines: &[AtomicU64], page: u32) -> Vec<(u32, u32)> {
    let is_free = |line: u32| lines[line as usize / 64].load(Relaxed) >> (line % 64) & 1 == 0;
    let mut parts: Vec<(u32, u32)> = Vec::new();
    for from in (0..BLOCK).step_by(page as usize) {
        let to = from + page;
        // Some systems have pages that are larger than a block.
        if to > BLOCK || !(from / LINE..to / LINE).all(is_free) {
            continue;
        }
        match parts.last_mut() {
            Some(last) if last.1 == from => last.1 = to,
            _ => parts.push((from, to)),
        }
    }
    parts
}

impl Bump {
    /// Forgets the current block, because a collection decides anew what is free.
    pub fn reset(&self) {
        for c in [&self.cur, &self.end, &self.block_end, &self.big_cur, &self.big_end] {
            c.set(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heap() -> Heap {
        Heap::new(Arc::new(Space::new(false).unwrap()), 64 << 20, HeapImage::default()).unwrap()
    }

    #[test]
    fn finds_whole_free_pages() {
        let lines: Vec<AtomicU64> = (0..LINES / 64).map(|_| AtomicU64::new(0)).collect();
        assert_eq!(free_pages(&lines, 4096), [(0, BLOCK)]);
        lines[0].store(1 << 33, Relaxed);
        assert_eq!(free_pages(&lines, 4096), [(0, 4096), (8192, BLOCK)]);
        assert_eq!(free_pages(&lines, 16384), [(16384, BLOCK)]);
        assert_eq!(free_pages(&lines, 65536), []);
    }

    /// Fills some blocks, keeps one object in every third block, and gives the rest back.
    #[test]
    fn free_memory_goes_back_and_living_objects_stay() {
        let heap = heap();
        let bump = Bump::default();
        let mut all = Vec::new();
        for i in 0..4000u32 {
            let at = heap.alloc(&bump, 1024, true).unwrap();
            // SAFETY: the object is new and has 1024 bytes.
            unsafe { heap.space.at(at).cast::<[u32; 256]>().write([i + 1; 256]) };
            all.push((at, i + 1));
        }
        let used = heap.used();
        assert!((4000 * 1024..6000 * 1024).contains(&used), "{used}");
        bump.reset();
        heap.forget(heap.found());
        let kept: Vec<_> = all.iter().step_by(96).copied().collect();
        for (at, _) in &kept {
            heap.found().marks.set(*at);
            heap.found().mark_lines(*at, 1024);
        }
        let live = heap.sweep(true);
        assert_eq!(live, kept.len() * 1024);
        // Without new marks, a collection of new objects frees what came since then and nothing else.
        for _ in 0..1000 {
            heap.alloc(&bump, 1024, true).unwrap();
        }
        bump.reset();
        assert_eq!(heap.sweep(false), live);
        heap.trim(|_, _| ());
        for (at, value) in &kept {
            // SAFETY: the object is alive.
            assert_eq!(unsafe { heap.space.at(*at).cast::<[u32; 256]>().read() }, [*value; 256]);
            assert!(heap.is_object(*at));
        }
        assert_eq!(all.iter().filter(|(at, _)| heap.is_object(*at)).count(), kept.len());
        // New objects are full of zeros, wherever they lie.
        for _ in 0..4000 {
            let at = heap.alloc(&bump, 1024, true).unwrap();
            // SAFETY: as above.
            assert_eq!(unsafe { heap.space.at(at).cast::<[u32; 256]>().read() }, [0; 256]);
        }
    }

    #[test]
    fn the_step_follows_the_time_that_collections_take() {
        let heap = heap();
        let ms = Duration::from_millis;
        let wants_after = |bytes: usize| {
            heap.since.store(bytes, Relaxed);
            heap.wants_collection()
        };
        assert!(!wants_after(START_STEP - 1) && wants_after(START_STEP));
        heap.settle();
        assert!(!wants_after(LEAST_STEP - 1) && wants_after(LEAST_STEP));
        heap.adapt(ms(1), ms(10));
        assert!(!wants_after(LEAST_STEP) && wants_after(LEAST_STEP * 2));
        heap.adapt(ms(1), ms(100));
        assert!(!wants_after(LEAST_STEP) && wants_after(LEAST_STEP * 2), "2 percent of the time is fine");
        heap.adapt(ms(1), ms(1000));
        assert!(wants_after(LEAST_STEP));
        heap.adapt(ms(1), ms(10));
        heap.adapt(ms(10), ms(100));
        assert!(wants_after(LEAST_STEP), "a long pause leads to shorter ones");
    }
}
