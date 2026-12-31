//! The pages of the heap: one reserved range of addresses, a record for each page, and bitmaps of what is in use.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicUsize, Ordering::Acquire, Ordering::Relaxed, Ordering::Release};

use super::PAGE;
use super::lock::{Guard, Lock};
use crate::pages;

/// What the heap can hold. Only addresses are reserved, and less when the system refuses.
const MOST_PAGES: usize = (32 << 30) / PAGE;
const LEAST_PAGES: usize = (256 << 20) / PAGE;
/// The start of the range, and with it of each run of pages, has this alignment at least.
const ALIGN: usize = 1 << 16;
/// Pages become usable in steps, because each step is a system call.
const STEP: usize = (4 << 20) / PAGE;
/// More free pages than this go back to the system after a short time.
const KEEP: usize = (256 << 10) / PAGE;
/// Small runs of new pages get their memory together with the free pages behind them, up to this many. While an app starts,
/// the heap needs all of them a moment later.
const TOGETHER: usize = (64 << 10) / PAGE;

pub const FREE: u8 = 0;
/// The first page of a slab.
pub const SLAB: u8 = 1;
/// Another page of a slab. `next` is the number of the first one.
pub const INNER: u8 = 2;
/// The first page of a large object. `next` is the number of its pages.
pub const LARGE: u8 = 3;

/// The record of a page. What it means depends on `kind`.
#[repr(C)]
pub struct Page {
    pub kind: u8,
    pub class: u8,
    /// The first free object plus one, or zero.
    pub free: u16,
    /// Objects that are in use or kept by threads.
    pub used: u16,
    /// Objects from this number on were never used.
    pub fresh: u16,
    /// Neighbours in the list of slabs with free objects, as page numbers plus one.
    pub next: u32,
    pub prev: u32,
}

struct State {
    /// How many pages the range has.
    limit: usize,
    /// Pages below this one have a record.
    ready: usize,
    /// Pages from this one on were never used.
    high: usize,
    /// All pages below this one are in use.
    low: usize,
    /// Free pages that can have contents.
    dirty: usize,
    /// The least that `dirty` was since the last trim: nobody has needed so many of them.
    spare: usize,
    in_use: usize,
    /// The start of the bitmaps.
    maps: *mut u64,
}

/// The bitmaps, one bit for each page.
#[derive(Clone, Copy)]
enum Map {
    Used,
    /// The page can have contents.
    Dirty,
}

pub struct Pages {
    lock: Lock,
    state: UnsafeCell<State>,
    /// Address of the first page, or 0 before the first use.
    base: AtomicUsize,
    /// Address of the first record.
    records: AtomicUsize,
}

// SAFETY: `state` is only used by the holder of the lock.
unsafe impl Sync for Pages {}

impl State {
    fn word(&self, map: Map, index: usize) -> *mut u64 {
        debug_assert!(index < self.limit.div_ceil(64));
        // SAFETY: each map has a bit for each page, and the maps follow each other.
        unsafe { self.maps.add(map as usize * self.limit.div_ceil(64) + index) }
    }

    fn get(&self, map: Map, index: usize) -> u64 {
        // SAFETY: the holder of the lock is the only user of the maps.
        unsafe { *self.word(map, index) }
    }

    /// Calls `f` with each word that a run touches and the bits of the run in it.
    fn words(at: usize, count: usize, mut f: impl FnMut(usize, u64)) {
        let (mut at, end) = (at, at + count);
        while at < end {
            let bit = at % 64;
            let n = (64 - bit).min(end - at);
            f(at / 64, (u64::MAX >> (64 - n)) << bit);
            at += n;
        }
    }

    /// Sets the bits of a run and returns how many of them were set before.
    fn set(&mut self, map: Map, at: usize, count: usize, on: bool) -> usize {
        let mut before = 0;
        Self::words(at, count, |i, bits| {
            let word = self.word(map, i);
            // SAFETY: as in `get`.
            unsafe {
                before += (*word & bits).count_ones() as usize;
                *word = if on { *word | bits } else { *word & !bits };
            }
        });
        before
    }

    /// The first page from `at` on whose bit in the map is `on`, or `end`.
    fn find(&self, map: Map, on: bool, at: usize, end: usize) -> usize {
        let mut at = at;
        while at < end {
            let word = if on { self.get(map, at / 64) } else { !self.get(map, at / 64) };
            let rest = word >> (at % 64);
            if rest != 0 {
                return (at + rest.trailing_zeros() as usize).min(end);
            }
            at = (at / 64 + 1) * 64;
        }
        end
    }

    /// A run of free pages with the lowest place that fits. `align` is in pages.
    fn find_run(&self, count: usize, first: usize, align: usize) -> Option<usize> {
        let mut at = self.low;
        loop {
            at = self.find(Map::Used, false, at, self.high);
            at = (first + at).next_multiple_of(align) - first;
            let end = at.checked_add(count).filter(|end| *end <= self.limit)?;
            // Nothing is in use from `high` on.
            let used = self.find(Map::Used, true, at, end.min(self.high));
            if used >= end.min(self.high) {
                return Some(at);
            }
            at = used + 1;
        }
    }
}

impl Pages {
    pub const fn new() -> Pages {
        let state = State {
            limit: 0,
            ready: 0,
            high: 0,
            low: 0,
            dirty: 0,
            spare: 0,
            in_use: 0,
            maps: std::ptr::null_mut(),
        };
        Pages {
            lock: Lock::new(),
            state: UnsafeCell::new(state),
            base: AtomicUsize::new(0),
            records: AtomicUsize::new(0),
        }
    }

    /// The state, for the holder of the lock.
    #[allow(clippy::mut_from_ref)]
    fn state<'a>(&'a self, _guard: &'a Guard<'_>) -> &'a mut State {
        // SAFETY: the guard shows that this thread holds the lock, and no caller keeps two of these.
        unsafe { &mut *self.state.get() }
    }

    #[inline]
    pub fn address(&self, page: usize) -> *mut u8 {
        (self.base.load(Acquire) + page * PAGE) as *mut u8
    }

    #[inline]
    pub fn number(&self, address: usize) -> usize {
        (address - self.base.load(Acquire)) / PAGE
    }

    #[inline]
    pub fn record(&self, page: usize) -> *mut Page {
        (self.records.load(Relaxed) + page * size_of::<Page>()) as *mut Page
    }

    /// Reserves the range. False when the system refuses.
    fn start(&self, s: &mut State) -> bool {
        let mut limit = MOST_PAGES;
        while limit >= LEAST_PAGES {
            let maps = (2 * limit.div_ceil(64) * 8).next_multiple_of(ALIGN);
            let records = (limit * size_of::<Page>()).next_multiple_of(ALIGN);
            let len = maps + records + limit * PAGE + ALIGN;
            if let Some(p) = pages::reserve(len) {
                let start = (p as usize).next_multiple_of(ALIGN);
                // SAFETY: the maps lie at the start of the range from the line above.
                if !unsafe { pages::commit(start as *mut u8, maps) } {
                    return false;
                }
                s.maps = start as *mut u64;
                s.limit = limit;
                self.records.store(start + maps, Relaxed);
                self.base.store(start + maps + records, Release);
                return true;
            }
            limit /= 2;
        }
        false
    }

    /// Makes the pages below `end` usable, with their records.
    fn make_ready(&self, s: &mut State, end: usize) -> bool {
        if end <= s.ready {
            return true;
        }
        let to = end.next_multiple_of(STEP).min(s.limit);
        let (from, records) = (s.ready, self.records.load(Relaxed));
        // Records of one step can share a page with those of the step before. To make a page usable twice does no harm.
        let page = pages::page_size();
        let low = (records + from * size_of::<Page>()) & !(page - 1);
        let high = (records + to * size_of::<Page>()).next_multiple_of(page);
        // SAFETY: both ranges lie in the reservation, and nobody uses them yet.
        let ok = unsafe {
            pages::commit(low as *mut u8, high - low)
                && (pages::COMMIT_ON_USE || pages::commit(self.address(from), (to - from) * PAGE))
        };
        if ok {
            s.ready = to;
        }
        ok
    }

    /// Makes free pages usable if they are not. Those that can have contents are.
    fn commit(&self, s: &State, at: usize, count: usize) -> bool {
        if !pages::COMMIT_ON_USE || s.find(Map::Dirty, false, at, at + count) == at + count {
            return true;
        }
        // SAFETY: the pages lie in the reservation. This keeps the contents of those that are usable already.
        unsafe { pages::commit(self.address(at), count * PAGE) }
    }

    /// Takes a run of pages. `align` is in bytes. The second value tells that all of its bytes are zero.
    pub fn take(&self, count: usize, align: usize) -> Option<(usize, bool)> {
        let guard = self.lock.lock();
        let s = self.state(&guard);
        if s.maps.is_null() && !self.start(s) {
            return None;
        }
        let first = self.base.load(Relaxed) / PAGE;
        let at = s.find_run(count, first, align.div_ceil(PAGE).max(1))?;
        if !self.make_ready(s, at + count) || !self.commit(s, at, count) {
            return None;
        }
        if at <= s.low {
            s.low = at + count;
        }
        s.high = s.high.max(at + count);
        self.mark_used(s, at, count);
        let dirty = s.set(Map::Dirty, at, count, true);
        s.dirty -= dirty;
        s.spare = s.spare.min(s.dirty);
        if dirty == 0 && count < TOGETHER {
            self.populate(s, at, count);
        }
        Some((at, dirty == 0))
    }

    /// Takes the memory of a new run and of the new pages behind it with one call.
    fn populate(&self, s: &mut State, at: usize, count: usize) {
        let from = at + count;
        // Only pages that are ready, because more of them take a call of their own.
        let end = (at + TOGETHER).min(s.ready);
        let end = s.find(Map::Used, true, from, end.max(from));
        let end = s.find(Map::Dirty, true, from, end);
        if pages::populate(self.address(at) as usize, (end - at) * PAGE) && end > from {
            // They are free and cost memory now, so a trim has to find them.
            s.set(Map::Dirty, from, end - from, true);
            s.dirty += end - from;
            s.high = s.high.max(end);
        }
    }

    fn mark_used(&self, s: &mut State, at: usize, count: usize) {
        s.set(Map::Used, at, count, true);
        s.in_use += count;
    }

    /// Makes a run longer where it is, if the pages behind it are free.
    pub fn grow(&self, at: usize, count: usize, new: usize) -> bool {
        let guard = self.lock.lock();
        let s = self.state(&guard);
        let (from, end) = (at + count, at + new);
        if end > s.limit || s.find(Map::Used, true, from, end.min(s.high.max(from))) < end.min(s.high) {
            return false;
        }
        if !self.make_ready(s, end) || !self.commit(s, from, new - count) {
            return false;
        }
        s.high = s.high.max(end);
        self.mark_used(s, from, new - count);
        let dirty = s.set(Map::Dirty, from, new - count, true);
        s.dirty -= dirty;
        s.spare = s.spare.min(s.dirty);
        true
    }

    /// Gives a run of pages back.
    pub fn give(&self, at: usize, count: usize) {
        let guard = self.lock.lock();
        let s = self.state(&guard);
        s.set(Map::Used, at, count, false);
        s.low = s.low.min(at);
        s.dirty += count;
        s.in_use -= count;
        if s.dirty > KEEP {
            crate::rest::trim_soon();
        }
    }

    /// Gives the contents of all free pages back to the system.
    pub fn trim(&self) {
        let guard = self.lock.lock();
        let s = self.state(&guard);
        self.discard_free(s, 0);
    }

    /// The same for the free pages that nobody has needed since the last trim. Who works with large blocks, such as the
    /// pictures of a film, gets the same ones again. True if so many stay that another trim makes sense.
    pub fn trim_spare(&self) -> bool {
        let guard = self.lock.lock();
        let s = self.state(&guard);
        let keep = s.dirty - s.spare;
        self.discard_free(s, keep);
        keep > KEEP
    }

    /// Discards free pages, but not the `keep` lowest ones, which are the next that somebody gets.
    fn discard_free(&self, s: &mut State, mut keep: usize) {
        if s.dirty <= keep {
            s.spare = s.dirty;
            return;
        }
        let unit = (pages::page_size() / PAGE).max(1);
        let mut at = 0;
        while at < s.high {
            at = s.find(Map::Dirty, true, at, s.high);
            let mut end = s.find(Map::Dirty, false, at, s.high);
            let used = s.find(Map::Used, true, at, end);
            if used == at {
                at = s.find(Map::Used, false, at, s.high);
                continue;
            }
            end = end.min(used);
            let kept = keep.min(end - at);
            keep -= kept;
            // Pages of the host can be larger than those of the heap.
            let (low, high) = ((at + kept).next_multiple_of(unit), end / unit * unit);
            if low < high {
                // SAFETY: the pages are usable and nobody has them, and the lock keeps it so.
                unsafe { pages::discard(self.address(low), (high - low) * PAGE) };
                s.dirty -= s.set(Map::Dirty, low, high - low, false);
            }
            at = end;
        }
        s.spare = s.dirty;
    }

    /// All addresses that the heap has reserved.
    pub fn range(&self) -> (usize, usize) {
        let guard = self.lock.lock();
        let s = self.state(&guard);
        (s.maps as usize, self.address(s.limit) as usize)
    }

    /// Pages in use, free pages with contents, and the number of the first page that was never used.
    pub fn count(&self) -> (usize, usize, usize) {
        let guard = self.lock.lock();
        let s = self.state(&guard);
        (s.in_use, s.dirty, s.high)
    }
}
