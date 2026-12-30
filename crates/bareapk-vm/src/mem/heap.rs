//! Allocation. Small objects are bumped into free lines of blocks, large ones get whole pages.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard};

use super::space::{HEAP_LIMIT, HEAP_START, Space};
use super::sys;

pub const BLOCK: u32 = 0x8000;
pub const LINE: u32 = 128;
const LINES: usize = (BLOCK / LINE) as usize;
/// Objects from this size on get pages of their own.
pub const LARGE: u32 = 0x2000;
const LARGE_UNIT: u32 = 0x1000;
/// The heap grows by this much. It is a multiple of the page size of each system.
const CHUNK: u32 = 0x10_0000;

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
    /// No free lines, or a thread allocates in it.
    Used,
    /// Objects that live as long as the runtime.
    Immortal,
}

/// One bit for each 8 bytes of the heap.
pub struct Bits(*mut AtomicU64, usize);

// SAFETY: the words are atomic and the memory lives as long as the value.
unsafe impl Send for Bits {}
// SAFETY: as above.
unsafe impl Sync for Bits {}

const BITS_BYTES: usize = ((HEAP_LIMIT - HEAP_START) / 64) as usize;

impl Bits {
    fn new() -> std::io::Result<Bits> {
        let len = BITS_BYTES.next_multiple_of(sys::PAGE);
        let p = sys::reserve(len)?;
        // SAFETY: the range was reserved in the line above.
        unsafe { sys::commit_late(p, len)? };
        Ok(Bits(p.cast(), len))
    }

    pub fn address(&self) -> usize {
        self.0 as usize
    }

    #[inline(always)]
    pub fn word(&self, offset: u32) -> &AtomicU64 {
        let i = ((offset - HEAP_START) >> 9) as usize;
        debug_assert!(i * 8 < self.1);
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

impl Drop for Bits {
    fn drop(&mut self) {
        // SAFETY: the table was reserved with this length, and nobody uses it any more.
        unsafe { sys::release(self.0.cast(), self.1) }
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
    free: Vec<u32>,
    holes: Vec<u32>,
    /// Small objects grow up from the start of the range and large ones down from its end.
    low: u32,
    high: u32,
    large: Large,
    immortal: (u32, u32),
}

pub struct Heap {
    pub space: Arc<Space>,
    /// Which offsets are the start of an object.
    pub starts: Bits,
    /// Which objects the collector has reached. Only set during a collection.
    pub marks: Bits,
    lines: Box<[AtomicU64]>,
    states: Box<[AtomicU8]>,
    blocks: Mutex<Blocks>,
    limit: u32,
    max: usize,
    /// Bytes of blocks and large objects that were handed out since the last collection.
    since: AtomicUsize,
    /// Bytes that were alive after the last collection.
    live: AtomicUsize,
    trigger: AtomicUsize,
}

/// Collections start after this much new memory at the earliest.
const MIN_TRIGGER: usize = 8 << 20;

impl Heap {
    pub fn new(space: Arc<Space>, max: usize) -> std::io::Result<Heap> {
        let max = max.clamp(16 << 20, (HEAP_LIMIT - HEAP_START) as usize);
        let count = ((HEAP_LIMIT - HEAP_START) / BLOCK) as usize;
        Ok(Heap {
            space,
            starts: Bits::new()?,
            marks: Bits::new()?,
            lines: (0..count * LINES / 64).map(|_| AtomicU64::new(0)).collect(),
            states: (0..count).map(|_| AtomicU8::new(0)).collect(),
            blocks: Mutex::new(Blocks {
                clean: Vec::new(),
                free: Vec::new(),
                holes: Vec::new(),
                low: HEAP_START,
                high: HEAP_LIMIT,
                large: Large::default(),
                immortal: (0, 0),
            }),
            limit: HEAP_LIMIT,
            max,
            since: AtomicUsize::new(0),
            live: AtomicUsize::new(0),
            trigger: AtomicUsize::new(MIN_TRIGGER),
        })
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
            _ => BlockState::None,
        }
    }

    fn set_state(&self, offset: u32, state: BlockState) {
        self.states[Self::index(offset)].store(state as u8, Relaxed);
    }

    pub fn max(&self) -> usize {
        self.max
    }

    /// Bytes that were handed out since the last collection, counted in blocks.
    pub fn since(&self) -> usize {
        self.since.load(Relaxed)
    }

    /// Bytes in use, counted in whole blocks since the last collection.
    pub fn used(&self) -> usize {
        self.live.load(Relaxed) + self.since.load(Relaxed)
    }

    pub fn wants_collection(&self) -> bool {
        self.since.load(Relaxed) >= self.trigger.load(Relaxed)
    }

    /// Notes memory outside of the heap that dies with objects, so that it also leads to collections.
    pub fn note_native(&self, bytes: usize) {
        self.since.fetch_add(bytes, Relaxed);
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
        let is_free = |line: u32| {
            let i = Self::index(base) * LINES + line as usize;
            self.lines[i / 64].load(Relaxed) >> (i % 64) & 1 == 0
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

    fn lines_of(&self, block: u32) -> &[AtomicU64] {
        let i = Self::index(block) * LINES / 64;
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

    fn may_grow(&self, by: usize, force: bool) -> bool {
        let used = self.used() + by;
        used <= self.max && (force || !self.wants_collection())
    }

    fn next_block(&self, force: bool) -> Option<u32> {
        let mut b = self.lock();
        if let Some(block) = b.holes.pop() {
            // Half of a block is a fair guess for its holes.
            self.since.fetch_add(BLOCK as usize / 2, Relaxed);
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
        }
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
                // The merged range can start with pages that were used before.
                let at = b.large.take(len)?;
                drop(b);
                // SAFETY: as above.
                unsafe { std::ptr::write_bytes(self.space.at(at), 0, len as usize) };
                at
            }
        };
        self.since.fetch_add(len as usize, Relaxed);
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

    /// The object that a word on a machine stack points into, if there is one.
    pub fn find_object(&self, offset: u32) -> Option<u32> {
        if !(HEAP_START..self.limit).contains(&offset) {
            return None;
        }
        match self.state(offset) {
            BlockState::None => {
                let b = self.lock();
                let (start, len) = b.large.objects.range(..=offset).next_back()?;
                (offset - start < *len).then_some(*start)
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
        let (low, large): (u32, Vec<u32>) = (b.low, b.large.objects.keys().copied().collect());
        drop(b);
        for start in (HEAP_START..low).step_by(512) {
            let mut bits = self.starts.word(start).load(Relaxed);
            while bits != 0 {
                f(start + bits.trailing_zeros() * 8);
                bits &= bits - 1;
            }
        }
        large.into_iter().for_each(f);
    }

    /// Prepares the line marks. Nobody allocates until [`sweep`](Self::sweep) is done.
    pub fn begin_marking(&self) {
        let low = self.lock().low;
        for w in &self.lines[..Self::index(low) * LINES / 64] {
            w.store(0, Relaxed);
        }
    }

    /// Frees each object without a mark. The callers have given up their [`Bump`]s before.
    pub fn sweep(&self) -> usize {
        let mut b = self.lock();
        let b = &mut *b;
        b.holes.clear();
        b.free.clear();
        let mut live = 0;
        for block in (HEAP_START..b.low).step_by(BLOCK as usize) {
            match self.state(block) {
                BlockState::Clean | BlockState::None => continue,
                BlockState::Immortal => {
                    self.clear_marks(block);
                    continue;
                }
                _ => {}
            }
            let used: u32 = self.lines_of(block).iter().map(|w| w.load(Relaxed).count_ones()).sum();
            for start in (block..block + BLOCK).step_by(512) {
                let mark = self.marks.word(start);
                self.starts.word(start).store(mark.load(Relaxed), Relaxed);
                mark.store(0, Relaxed);
            }
            live += (used * LINE) as usize;
            let state = match used as usize {
                0 => BlockState::Free,
                // Blocks with few free lines cost more to look through than they give.
                n if n <= LINES - LINES / 8 => BlockState::Holes,
                _ => BlockState::Used,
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
            b.large.objects.iter().filter(|(at, _)| !self.marks.get(**at)).map(|(a, l)| (*a, *l)).collect();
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
        for (at, len) in &b.large.objects {
            self.marks.clear(*at);
            live += *len as usize;
        }
        self.live.store(live, Relaxed);
        self.since.store(0, Relaxed);
        let room = self.max.saturating_sub(live);
        self.trigger.store((live * 3 / 4).clamp(MIN_TRIGGER, 128 << 20).min(room.max(1 << 20)), Relaxed);
        live
    }

    fn clear_marks(&self, block: u32) {
        for start in (block..block + BLOCK).step_by(512) {
            self.marks.word(start).store(0, Relaxed);
        }
    }

    /// Gives the pages of empty blocks back to the system.
    pub fn trim(&self) {
        let mut b = self.lock();
        let pages = sys::PAGE as u32 / BLOCK;
        let mut blocks = std::mem::take(&mut b.free);
        blocks.sort_unstable();
        let mut i = 0;
        while i < blocks.len() {
            let at = blocks[i];
            let whole = at.is_multiple_of(sys::PAGE as u32)
                && (0..pages as usize).all(|j| blocks.get(i + j) == Some(&(at + j as u32 * BLOCK)));
            if whole {
                // SAFETY: the blocks are empty and the lock keeps them so.
                unsafe { sys::discard(self.space.at(at), sys::PAGE) };
                for j in 0..pages {
                    self.set_state(at + j * BLOCK, BlockState::Clean);
                    b.clean.push(at + j * BLOCK);
                }
                i += pages as usize;
            } else {
                b.free.push(at);
                i += 1;
            }
        }
    }
}

impl Bump {
    /// Forgets the current block, because a collection decides anew what is free.
    pub fn reset(&self) {
        for c in [&self.cur, &self.end, &self.block_end, &self.big_cur, &self.big_end] {
            c.set(0);
        }
    }
}
