//! What happens to the memory between objects: a collection closes all blocks, a sweep hands them out again, and pages that no
//! object uses go back to the system.

use std::sync::atomic::{AtomicU64, Ordering::*};

use super::{BLOCK, BlockState, Heap, LINE, LINES};
use crate::mem::sys;

/// What a collection leaves for [`Heap::sweep`].
pub(crate) struct Rubbish {
    /// The end of the part for small objects.
    end: u32,
    /// Place and length of each large object that is dead.
    large: Vec<(u32, u32)>,
    /// Bytes of those that are alive.
    live: usize,
    pub full: bool,
}

impl Heap {
    /// Takes the blocks that can have dead objects and the large objects without a mark away from the threads, which have given
    /// up their [`Bump`]s before. The world stands still. `full` tells that old objects can be among the dead ones.
    ///
    /// Empty blocks stay where threads find them. Without them, an app that goes on during the sweep would take new memory each
    /// time, and more blocks would make the sweep longer, until the heap is full.
    pub fn close(&self, full: bool) -> Rubbish {
        let marks = &self.found().marks;
        let mut b = self.lock();
        let b = &mut *b;
        // The list is never shorter than now.
        b.unused = b.unused.min(b.free.len());
        if full {
            b.holes.clear();
        }
        for block in (self.ahead_end..b.low).step_by(BLOCK as usize) {
            match self.state(block) {
                BlockState::Used => self.set_state(block, BlockState::Closed),
                BlockState::Holes | BlockState::Full if full => self.set_state(block, BlockState::Closed),
                _ => {}
            }
        }
        let is_dead = |(at, _): &(&u32, &u32)| !marks.get(**at);
        let large: Vec<(u32, u32)> =
            b.large.objects.iter().filter(is_dead).map(|(at, len)| (*at, *len)).collect();
        let other = &self.next_found().marks;
        for (at, _) in &large {
            self.starts.clear(*at);
            // The other table can have its mark from before. Small objects can get this place, and one that starts here would
            // count as old: nobody would look at what it leads to. To empty the table later is not enough, because that leaves
            // out what lies between the small and the large objects at that time.
            if other.get(*at) {
                other.clear(*at);
            }
            b.large.objects.remove(at);
        }
        let since = self.since.swap(0, Relaxed);
        self.before.fetch_add(since as u64, Relaxed);
        // Until the sweep has counted, all of it can be alive. Threads that go on meanwhile must not take more than there is.
        self.live.fetch_add(since, Relaxed);
        self.native.store(0, Relaxed);
        let live = b.large.objects.values().map(|len| *len as usize).sum();
        Rubbish { end: b.low, large, live, full }
    }

    /// Frees each object without a mark, and tells how many bytes are alive. This can go on beside the app, because nobody
    /// gets a part of a block before this has looked at it. No other collection begins meanwhile.
    pub fn sweep(&self, rubbish: Rubbish) -> usize {
        /// Blocks for one turn of the lock.
        const BATCH: usize = 64;
        let marks = &self.found().marks;
        let mut live = rubbish.live;
        let mut done = Vec::with_capacity(BATCH);
        for block in (self.ahead_end..rubbish.end).step_by(BLOCK as usize) {
            let state = self.state(block);
            if state == BlockState::Immortal {
                continue;
            }
            // Only a collection changes the lines. So this is right for a block that a thread has taken meanwhile too.
            let used: u32 = self.lines_of(block).iter().map(|w| w.load(Relaxed).count_ones()).sum();
            live += (used * LINE) as usize;
            if state != BlockState::Closed {
                continue;
            }
            for start in (block..block + BLOCK).step_by(512) {
                // In one step, because threads look for living objects here meanwhile and must always find them.
                self.starts.word(start).store(marks.word(start).load(Relaxed), Relaxed);
            }
            let state = match used as usize {
                0 => BlockState::Free,
                // Blocks with few free lines cost more to look through than they give.
                n if n <= LINES - LINES / 8 => BlockState::Holes,
                _ => BlockState::Full,
            };
            done.push((block, state));
            if done.len() == BATCH {
                self.hand_out(&mut done);
            }
        }
        self.hand_out(&mut done);
        for (at, len) in rubbish.large {
            // Whole pages of the host go back to it.
            let page = sys::PAGE as u32;
            let (from, to) = (at.next_multiple_of(page), (at + len) & !(page - 1));
            if from < to {
                // SAFETY: the object is dead, and the pages contain nothing else.
                unsafe { sys::discard(self.space.at(from), (to - from) as usize) };
            }
            self.lock().large.give(at, len);
        }
        let mut b = self.lock();
        // Low addresses are used first, so the end of the heap becomes empty.
        b.free.sort_by(|a, b| b.cmp(a));
        b.holes.sort_by(|a, b| b.cmp(a));
        self.reserve.fill(&mut b.free);
        drop(b);
        self.live.store(live, Relaxed);
        if rubbish.full {
            self.full_live.store(live, Relaxed);
        }
        self.set_trigger(live);
        live
    }

    /// Lets threads take these blocks.
    fn hand_out(&self, blocks: &mut Vec<(u32, BlockState)>) {
        let mut b = self.lock();
        for (block, state) in blocks.drain(..) {
            self.set_state(block, state);
            match state {
                BlockState::Free => b.free.push(block),
                BlockState::Holes => b.holes.push(block),
                _ => {}
            }
        }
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

    /// Gives some of the empty blocks back to the system that no thread has needed since the last look, while the app goes on.
    /// False if there are no more, and then the next look begins. No collection runs meanwhile. `bring_back` is the same as for
    /// [`trim`](Self::trim).
    pub fn trim_unused(&self, bring_back: impl Fn(*const u8, usize)) -> bool {
        const BATCH: usize = 64;
        let mut b = self.lock();
        let (unused, mut i) = (b.unused, 0);
        let mut blocks = Vec::new();
        b.free.retain(|block| {
            // Threads take blocks from the end of the list.
            let takes = i < unused && blocks.len() < BATCH && self.state(*block) == BlockState::Free;
            i += 1;
            if takes {
                blocks.push(*block);
            }
            !takes
        });
        if blocks.is_empty() {
            b.unused = b.free.len();
            return false;
        }
        drop(b);
        let (clean, dirty) = self.forget_blocks(&blocks, bring_back);
        let mut b = self.lock();
        b.unused = b.unused.saturating_sub(clean.len());
        b.clean.splice(0..0, clean);
        b.free.splice(0..0, dirty);
        true
    }

    /// Gives the pages of empty blocks back that are in no list. The first ones of the result are full of zeros.
    fn forget_blocks(&self, blocks: &[u32], bring_back: impl Fn(*const u8, usize)) -> (Vec<u32>, Vec<u32>) {
        for row in blocks.chunk_by(|a, b| *a == *b + BLOCK) {
            let (at, len) = (self.space.at(row[row.len() - 1]), row.len() * BLOCK as usize);
            bring_back(at, len);
            // SAFETY: the blocks are empty, and no thread can take them.
            let zeroed = unsafe { sys::forget(at, len) };
            let state = if zeroed { BlockState::Clean } else { BlockState::Away };
            row.iter().for_each(|block| self.set_state(*block, state));
        }
        blocks.iter().partition(|block| self.state(**block) == BlockState::Clean)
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
        b.unused = 0;
        // Threads take blocks out of these lists under the lock, so nobody uses the ones that are in them.
        let mut free = std::mem::take(&mut b.free);
        free.extend(self.reserve.empty());
        let (full, away): (Vec<u32>, Vec<u32>) =
            free.into_iter().partition(|block| self.state(*block) == BlockState::Free);
        let (clean, dirty) = self.forget_blocks(&full, bring_back);
        b.clean.extend(clean);
        b.free = [away, dirty].concat();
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
pub(super) fn free_pages(lines: &[AtomicU64], page: u32) -> Vec<(u32, u32)> {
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
