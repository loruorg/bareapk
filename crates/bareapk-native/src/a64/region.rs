//! A piece of guest code that is translated at once: blocks that are connected by direct jumps.
//!
//! The code of other guests comes here too, as instructions of arm64 that do the same. See `front::region`, which makes such
//! regions.

use std::ops::Range;

use super::decode::{decode, decode_at};
use super::inst::*;
use super::uses::Uses;

/// Instructions in a region at most.
pub const MOST: usize = 384;
pub const MOST_BLOCKS: usize = 128;
/// The code behind a call belongs to the region of the call. Where translated code lets the processor predict returns, it
/// comes back into the middle of the region.
pub const GOES_ON: bool = cfg!(target_arch = "x86_64");
/// Set in the address of a block that is only a part of an instruction, so no other region can go there.
pub const INNER: u64 = 1 << 63;

#[derive(Default)]
pub struct Block {
    /// The address, by which jumps name it.
    pub pc: u64,
    /// Place of its first instruction in the region.
    pub first: usize,
    pub len: usize,
    /// How many loops it lies in, as far as jumps back tell.
    pub depth: u32,
    /// The target of the jump at its end, when that is known.
    pub jump: Option<u64>,
    /// The jump is a call.
    pub call: bool,
    /// Where it goes on when it does not jump.
    pub next: Option<u64>,
    /// Where the program goes on when the call at its end returns.
    pub back: Option<u64>,
    /// The code there reads flags that the called function leaves.
    pub reads_result: bool,
    /// The memory from which the code comes.
    pub bytes: Range<u64>,
}

/// What comes behind a block.
#[derive(Default)]
struct Edge {
    /// Its successors in the region: the target of its jump, and the block that it goes on with.
    to: [Option<usize>; 2],
    /// It can leave the region with flags that somebody may read, and with flags that somebody does read.
    may_leave: bool,
    leaves: bool,
}

/// How control comes to a block.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ways {
    /// From one block before it.
    One,
    /// By a jump from before, and from the block directly before it.
    Two,
    /// From anywhere.
    Any,
}

#[derive(Default)]
pub struct Region {
    /// In the order of their code.
    pub blocks: Vec<Block>,
    /// The addresses of the blocks in their order, with the places in `blocks`.
    places: Vec<(u64, usize)>,
    pub code: Vec<Inst>,
    /// The instructions as the program has them.
    pub raw: Vec<u32>,
    /// The address of each instruction.
    pub pcs: Vec<u64>,
    pub uses: Vec<Uses>,
    /// For each instruction: somebody reads the flags that are there after it.
    pub flags_live: Vec<bool>,
    /// For each block: somebody reads the flags that are there at its start.
    pub flags_in: Vec<bool>,
    /// The same without returns, whose callers are not known.
    pub flags_read: Vec<bool>,
    edges: Vec<Edge>,
    pub entry: u64,
    /// The code comes from a front end. Then one address can belong to more than one instruction.
    pub is_expanded: bool,
    /// Registers that have nothing at the start and at the end: general ones and vectors.
    pub temporary: Set,
    /// Operations without an instruction of arm64, for [`Inst::Rare`].
    pub rare: Vec<crate::front::Rare>,
}

/// Where a block goes: the target of its jump, and the next address if it can go on there.
fn successors(inst: &Inst, pc: u64) -> (Option<u64>, Option<u64>) {
    let to = |offset: i32| Some(pc.wrapping_add(offset as i64 as u64));
    let next = Some(pc + 4);
    match *inst {
        Inst::B { offset } => (to(offset), None),
        Inst::BCond { cond, offset } if cond >= 14 => (to(offset), None),
        Inst::BCond { offset, .. } | Inst::Cbz { offset, .. } | Inst::Tbz { offset, .. } => {
            (to(offset), next)
        }
        // The code behind a call is reached by a return, from outside.
        Inst::Bl { .. } | Inst::Br { .. } | Inst::Blr { .. } | Inst::Ret { .. } => (None, None),
        Inst::Svc { .. } | Inst::Brk { .. } | Inst::Hlt { .. } | Inst::Undefined => (None, None),
        Inst::Cache { op: Cache::Instructions, .. } => (None, None),
        _ => (None, next),
    }
}

fn read(pc: u64, tagging: [u64; 2]) -> (u32, Inst) {
    // SAFETY: the address of guest code that is about to run. A fault in here goes to the guest, as in the interpreter.
    // Only vectors are owned, which leak at worst.
    unsafe { decode_at(pc, tagging) }
}

/// What the code at an address does with the flags from before.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flags {
    /// Reads them, or nobody can tell.
    Read,
    /// Writes them first.
    Written,
    /// Goes back to its caller with them. Compilers move a comparison that several functions share into a small function, and
    /// its caller reads the flags. That caller shows it behind its call.
    Returned,
}

impl Flags {
    fn or(self, other: Flags) -> Flags {
        match (self, other) {
            (Flags::Read, _) | (_, Flags::Read) => Flags::Read,
            (Flags::Returned, _) | (_, Flags::Returned) => Flags::Returned,
            _ => Flags::Written,
        }
    }
}

/// Looks for the first use of the flags from an address on. `returns` has the addresses behind the calls on the way, and
/// `left` counts the instructions that it may still read.
fn flags_at(
    from: u64,
    mut returns: Vec<u64>,
    left: &mut u32,
    tagging: [u64; 2],
    runnable: &impl Fn(u64) -> bool,
) -> Flags {
    let (mut at, mut page) = (from, None);
    loop {
        if page != Some(at >> 12) {
            page = Some(at >> 12);
            if !runnable(at) {
                return Flags::Read;
            }
        }
        if *left == 0 {
            return Flags::Read;
        }
        *left -= 1;
        let (_, i) = read(at, tagging);
        let u = Uses::of(&i);
        if u.reads_flags {
            return Flags::Read;
        }
        if u.writes_flags {
            return Flags::Written;
        }
        at = match i {
            Inst::B { offset } => at.wrapping_add(offset as i64 as u64),
            Inst::Bl { offset } => {
                returns.push(at + 4);
                at.wrapping_add(offset as i64 as u64)
            }
            Inst::Cbz { offset, .. } | Inst::Tbz { offset, .. } => {
                let to = at.wrapping_add(offset as i64 as u64);
                match flags_at(to, returns.clone(), left, tagging, runnable) {
                    Flags::Read => return Flags::Read,
                    other => return other.or(flags_at(at + 4, returns, left, tagging, runnable)),
                }
            }
            Inst::Ret { .. } => match returns.pop() {
                Some(back) => back,
                None => return Flags::Returned,
            },
            // No function expects flags from a call that can go anywhere.
            Inst::Blr { .. } => return Flags::Returned,
            _ if i.ends_block() => return Flags::Read,
            _ => at + 4,
        };
    }
}

/// How many instructions such a look reads.
const LOOK: u32 = 48;

/// Instructions that only compute with registers and never fault, so their order does not matter to anybody else.
pub fn is_quiet(i: &Inst) -> bool {
    match i {
        Inst::Data2 { op, .. } => !matches!(op, Data2::Crc32 { .. }),
        Inst::AddImm { .. }
        | Inst::AddReg { .. }
        | Inst::AddExt { .. }
        | Inst::LogicImm { .. }
        | Inst::LogicReg { .. }
        | Inst::MoveWide { .. }
        | Inst::Adr { .. }
        | Inst::Bitfield { .. }
        | Inst::Extract { .. }
        | Inst::Data1 { .. }
        | Inst::Data3 { .. }
        | Inst::V3 { .. } => true,
        _ => false,
    }
}

/// How much more an instruction in a loop counts than one outside.
const LOOP: u32 = 8;
/// About as many registers as a host has for those of the guest.
const PLACES: usize = 11;

impl Region {
    /// Collects the region that begins at `entry`. `runnable` tells whether a page has code that may run, and `known` whether
    /// an address has a translation already.
    pub fn build(
        entry: u64,
        tagging: [u64; 2],
        runnable: impl Fn(u64) -> bool,
        known: &dyn Fn(u64) -> bool,
    ) -> Region {
        let whole = Region::collect(entry, tagging, &runnable, known, GOES_ON);
        // One register has the same place in all of a region. The loops of a long function would take the places from each
        // other, and calls are where one piece of its work ends.
        if GOES_ON && whole.is_crowded() {
            return Region::collect(entry, tagging, &runnable, known, false);
        }
        whole
    }

    /// True when loops use more registers than a host has.
    pub fn is_crowded(&self) -> bool {
        let used = |weights: [u32; 32]| weights.iter().filter(|w| **w >= LOOP).count();
        let (general, vector) = self.weights();
        self.blocks.iter().any(|b| b.back.is_some()) && (used(general) > PLACES || used(vector) > PLACES)
    }

    /// `goes_on`: the code behind calls belongs to the region.
    fn collect(
        entry: u64,
        tagging: [u64; 2],
        runnable: &impl Fn(u64) -> bool,
        known: &dyn Fn(u64) -> bool,
        goes_on: bool,
    ) -> Region {
        // Addresses where blocks begin, and the instructions that were read.
        let mut starts = vec![entry];
        let mut code = std::collections::BTreeMap::<u64, (u32, Inst)>::new();
        let mut next = 0;
        while next < starts.len() {
            let mut pc = starts[next];
            let first = pc;
            next += 1;
            loop {
                // Code that is translated already is not translated again. A jump leads there.
                if code.contains_key(&pc) || code.len() >= MOST || pc != entry && known(pc) {
                    break;
                }
                if (pc & 0xfff == 0 || pc == first) && !runnable(pc) {
                    break;
                }
                let (raw, i) = read(pc, tagging);
                code.insert(pc, (raw, i));
                let (jump, on) = successors(&i, pc);
                if let Some(to) = jump
                    && starts.len() < MOST_BLOCKS
                    && !starts.contains(&to)
                    && to.abs_diff(entry) < 1 << 20
                {
                    starts.push(to);
                }
                if i.ends_block() {
                    // A call comes back.
                    let on =
                        on.or((goes_on && matches!(i, Inst::Bl { .. } | Inst::Blr { .. })).then_some(pc + 4));
                    if let Some(n) = on
                        && starts.len() < MOST_BLOCKS
                        && !starts.contains(&n)
                    {
                        starts.push(n);
                    }
                    break;
                }
                pc += 4;
            }
        }
        let mut r = Region { entry, ..Region::default() };
        for (&pc, &(raw, i)) in &code {
            let fresh = match r.blocks.last() {
                None => true,
                Some(b) => {
                    b.bytes.end != pc || starts.contains(&pc) || r.code.last().is_some_and(Inst::ends_block)
                }
            };
            if fresh {
                r.blocks.push(Block { pc, first: r.code.len(), bytes: pc..pc, ..Block::default() });
            }
            if let Some(b) = r.blocks.last_mut() {
                b.len += 1;
                b.bytes.end = pc + 4;
                (b.jump, b.next) = successors(&i, pc);
                if let Inst::Bl { offset } = i {
                    (b.jump, b.call) = (Some(pc.wrapping_add(offset as i64 as u64)), true);
                }
                if matches!(i, Inst::Bl { .. } | Inst::Blr { .. }) {
                    b.back = Some(pc + 4);
                }
            }
            r.push(i, raw, pc);
        }
        r.finish(|to| flags_at(to, vec![], &mut { LOOK }, tagging, runnable));
        r
    }

    /// A region without code for a front end.
    pub fn expanded(entry: u64, temporary: (u32, u32)) -> Region {
        Region { entry, is_expanded: true, temporary: Set(temporary.0, temporary.1), ..Region::default() }
    }

    /// Adds an instruction at the end. The caller counts it in its block.
    pub fn push(&mut self, i: Inst, raw: u32, pc: u64) {
        self.uses.push(Uses::of(&i));
        self.code.push(i);
        self.raw.push(raw);
        self.pcs.push(pc);
    }

    /// Follows the edges when all blocks are there. `flags` tells what the code at an address outside does with the flags.
    pub fn finish(&mut self, flags: impl Fn(u64) -> Flags) {
        self.places = self.blocks.iter().enumerate().map(|(k, b)| (b.pc, k)).collect();
        self.places.sort_unstable();
        self.find_loops();
        let edges = self.blocks.iter().map(|b| {
            let inside = |to: Option<u64>| self.block_at(to?);
            if let Some(back) = b.back {
                // The called function reads the flags, or it lets them pass and the code behind the call reads them.
                let is_read = |to: Option<u64>| to.is_some_and(|to| flags(to) == Flags::Read);
                let leaves = is_read(b.jump) || is_read(Some(back));
                return Edge { to: [None, None], may_leave: leaves, leaves };
            }
            let returns = matches!(self.code.get((b.first + b.len).wrapping_sub(1)), Some(Inst::Ret { .. }));
            let mut e = Edge { to: [inside(b.jump), inside(b.next)], may_leave: returns, leaves: false };
            if !returns && (b.jump, b.next) == (None, None) {
                (e.may_leave, e.leaves) = (true, true);
            }
            for to in [b.jump, b.next].into_iter().flatten().filter(|to| inside(Some(*to)).is_none()) {
                let use_there = flags(to);
                e.may_leave |= use_there != Flags::Written;
                e.leaves |= use_there == Flags::Read;
            }
            e
        });
        self.edges = edges.collect();
        self.find_flags();
        for k in 0..self.blocks.len() {
            let Some(back) = self.blocks[k].back else { continue };
            self.blocks[k].reads_result = match self.block_at(back) {
                Some(there) => self.flags_read[there],
                None => flags(back) == Flags::Read,
            };
        }
    }

    pub fn block_at(&self, pc: u64) -> Option<usize> {
        let at = self.places.binary_search_by_key(&pc, |p| p.0).ok()?;
        Some(self.places[at].1)
    }

    /// The blocks that come after block `k`: the one that it jumps to, and the next one.
    pub fn after(&self, k: usize) -> [Option<usize>; 2] {
        self.edges[k].to
    }

    /// True when flags matter behind block `k` outside of the region.
    pub fn leaves_with_flags(&self, k: usize) -> bool {
        self.edges[k].may_leave
    }

    /// For each block: how the code before it can leave the flags in the processor. Then all ways to the block are known when
    /// its code is made, and at most one of them is a jump.
    pub fn takes_flags(&self) -> Vec<Ways> {
        // Jumps to the block, all ways, and whether they come from code that lies before it.
        let mut ways = vec![(0, 0, true); self.blocks.len()];
        for k in 0..self.blocks.len() {
            for (side, to) in self.after(k).into_iter().enumerate() {
                let Some(to) = to else { continue };
                let falls = side == 1 && to == k + 1;
                ways[to].0 += !falls as u32;
                ways[to].1 += 1;
                ways[to].2 &= k < to;
            }
        }
        // A call brings its flags in memory, and so does a return.
        for b in &self.blocks {
            let called = b.jump.filter(|_| b.call);
            for to in [called, b.back].into_iter().flatten().filter_map(|to| self.block_at(to)) {
                ways[to].2 = false;
            }
        }
        let entry = self.block_at(self.entry);
        // The look for attention at the head of a loop changes the flags of the processor.
        let heads = self.heads();
        let kind = |(k, w): (usize, &(u32, u32, bool))| match w {
            _ if Some(k) == entry || heads[k] => Ways::Any,
            (_, 1, true) => Ways::One,
            (1, 2, true) => Ways::Two,
            _ => Ways::Any,
        };
        ways.iter().enumerate().map(kind).collect()
    }

    /// The block to which block `k` jumps back.
    fn loop_of(&self, k: usize) -> Option<usize> {
        self.block_at(self.blocks[k].jump?).filter(|to| *to <= k)
    }

    /// The block behind the call at the end of block `k`.
    pub fn returns_to(&self, k: usize) -> Option<usize> {
        self.block_at(self.blocks[k].back?)
    }

    /// For each block: every way around a loop comes through one of these, and calls inside of the region go to them.
    pub fn heads(&self) -> Vec<bool> {
        let mut heads = vec![false; self.blocks.len()];
        // Blocks on the way from the entry, with the number of their edges that were followed.
        let mut way = vec![(self.block_at(self.entry).unwrap_or(0), 0)];
        let mut seen = vec![false; self.blocks.len()];
        let mut open = vec![false; self.blocks.len()];
        while let Some((k, edge)) = way.last_mut().filter(|(k, _)| *k < self.blocks.len()) {
            let k = *k;
            (seen[k], open[k]) = (true, true);
            let b = &self.blocks[k];
            let to = [b.jump, b.next, b.back].get(*edge).copied();
            *edge += 1;
            match to {
                None => {
                    open[k] = false;
                    way.pop();
                }
                Some(to) => {
                    let Some(to) = to.and_then(|to| self.block_at(to)) else { continue };
                    if open[to] {
                        heads[to] = true;
                    } else if !seen[to] {
                        way.push((to, 0));
                    }
                }
            }
        }
        for to in self.blocks.iter().filter(|b| b.call).filter_map(|b| self.block_at(b.jump?)) {
            heads[to] = true;
        }
        heads
    }

    /// Moves each instruction that sets the flags behind the instructions that do not care, so that the flags of the host
    /// processor still have the result when somebody reads it.
    pub fn delay_flags(&mut self) {
        for b in &self.blocks {
            let end = b.first + b.len;
            for i in (b.first..end).rev() {
                let u = self.uses[i];
                if !u.writes_flags || u.reads_flags || !is_quiet(&self.code[i]) {
                    continue;
                }
                let apart = |k: &usize| {
                    let o = &self.uses[*k];
                    let own = u.reads | u.writes;
                    is_quiet(&self.code[*k])
                        && !(o.writes_flags || o.reads_flags || o.needs_flags)
                        && (o.writes & own) | (o.reads & u.writes) == 0
                };
                let to = (i + 1..end).take_while(apart).count();
                self.code[i..=i + to].rotate_left(1);
                self.pcs[i..=i + to].rotate_left(1);
                self.raw[i..=i + to].rotate_left(1);
                self.uses[i..=i + to].rotate_left(1);
            }
        }
        self.find_flags();
    }

    fn find_loops(&mut self) {
        let jumps = (0..self.blocks.len()).filter(|k| !self.blocks[*k].call);
        let spans: Vec<_> = jumps.filter_map(|k| Some(self.loop_of(k)?..=k)).collect();
        for (k, b) in self.blocks.iter_mut().enumerate() {
            b.depth = spans.iter().filter(|s| s.contains(&k)).count().min(4) as u32;
        }
    }

    fn find_flags(&mut self) {
        let (live, live_in) = self.follow_flags(|e| e.may_leave);
        self.flags_read = self.follow_flags(|e| e.leaves).1;
        (self.flags_live, self.flags_in) = (live, live_in);
    }

    /// For each instruction, whether somebody reads the flags behind it, and for each block, whether somebody reads those at
    /// its start. `leaves` tells whether they matter behind the end of a block outside of the region.
    fn follow_flags(&self, leaves: impl Fn(&Edge) -> bool) -> (Vec<bool>, Vec<bool>) {
        let mut live_in = vec![false; self.blocks.len()];
        let mut live = vec![false; self.code.len()];
        loop {
            let mut changed = false;
            for (k, b) in self.blocks.iter().enumerate().rev() {
                let e = &self.edges[k];
                let mut now = leaves(e) || e.to.into_iter().flatten().any(|to| live_in[to]);
                for i in (b.first..b.first + b.len).rev() {
                    live[i] = now;
                    let u = &self.uses[i];
                    now = u.reads_flags || u.needs_flags || (now && !u.writes_flags);
                }
                changed |= live_in[k] != now;
                live_in[k] = now;
            }
            if !changed {
                return (live, live_in);
            }
        }
    }

    /// How much each register is used: general ones with the stack pointer as 31, and vectors.
    pub fn weights(&self) -> ([u32; 32], [u32; 32]) {
        let (mut general, mut vector) = ([0u32; 32], [0u32; 32]);
        for b in &self.blocks {
            let w = LOOP.pow(b.depth);
            for u in &self.uses[b.first..b.first + b.len] {
                for r in 0..32 {
                    let count = |set: u32| set >> r & 1;
                    general[r] = general[r].saturating_add(w * (count(u.reads) + count(u.writes)));
                    vector[r] = vector[r].saturating_add(w * (count(u.v_reads) + count(u.v_writes)));
                }
            }
        }
        (general, vector)
    }

    /// The blocks to which control can go from block `k` without leaving the region, also by a call.
    fn inside_after(&self, k: usize) -> impl Iterator<Item = usize> + '_ {
        let b = &self.blocks[k];
        [b.jump, b.next].into_iter().flatten().filter_map(|to| self.block_at(to))
    }

    /// Drops what only the translation needs. [`flow`](Self::flow) can make it again.
    pub fn shrink(&mut self) {
        (self.code, self.uses, self.flags_live) = (vec![], vec![], vec![]);
        (self.flags_in, self.flags_read, self.edges) = (vec![], vec![], vec![]);
        self.pcs.shrink_to_fit();
        self.raw.shrink_to_fit();
        self.blocks.shrink_to_fit();
        self.places.shrink_to_fit();
    }

    /// What [`from_words`](Self::from_words) needs, with addresses that count from `base`. Only for regions without rare
    /// operations.
    pub fn to_words(&self, base: u64, out: &mut Vec<u32>) {
        let offset = |pc: u64| pc.wrapping_sub(base) as u32;
        let maybe = |pc: Option<u64>| pc.map_or(NOWHERE, offset);
        out.extend([offset(self.entry), self.raw.len() as u32, self.blocks.len() as u32]);
        out.extend(&self.raw);
        out.extend(self.pcs.iter().map(|pc| offset(*pc)));
        for b in &self.blocks {
            out.extend([offset(b.pc), b.first as u32, b.len as u32]);
            out.extend([maybe(b.jump), maybe(b.next), maybe(b.back)]);
        }
    }

    /// A region as it is behind [`shrink`](Self::shrink). `None` when the words are wrong.
    pub fn from_words(words: &mut impl Iterator<Item = u32>, base: u64) -> Option<Region> {
        let mut next = || words.next();
        let (entry, insts, blocks) = (next()?, next()? as usize, next()? as usize);
        if insts > MOST || blocks > insts {
            return None;
        }
        let address = |offset: u32| base + offset as u64;
        let maybe = |offset: u32| (offset != NOWHERE).then(|| address(offset));
        let mut r = Region { entry: address(entry), ..Region::default() };
        for _ in 0..insts {
            r.raw.push(next()?);
        }
        for _ in 0..insts {
            r.pcs.push(address(next()?));
        }
        for _ in 0..blocks {
            let (pc, first, len) = (address(next()?), next()? as usize, next()? as usize);
            if first.checked_add(len).is_none_or(|end| end > insts) {
                return None;
            }
            let (jump, on, back) = (maybe(next()?), maybe(next()?), maybe(next()?));
            r.blocks.push(Block { pc, first, len, jump, next: on, back, ..Block::default() });
        }
        r.places = r.blocks.iter().enumerate().map(|(k, b)| (b.pc, k)).collect();
        r.places.sort_unstable();
        Some(r)
    }

    /// Follows the registers through the region.
    pub fn flow(&self) -> Flow {
        let again: Vec<Uses>;
        let uses = if self.uses.is_empty() {
            again = self.raw.iter().map(|raw| Uses::of(&from_raw(*raw))).collect();
            &again
        } else {
            &self.uses
        };
        let effect = |k: usize| {
            let b = &self.blocks[k];
            let mut e = (Set::default(), Set::default());
            for u in &uses[b.first..b.first + b.len] {
                // Read before a write in this block.
                e.0 = e.0 | (Set(u.reads, u.v_reads) & !e.1);
                e.1 = e.1 | Set(u.writes, u.v_writes);
            }
            e
        };
        let count = self.blocks.len();
        let effects: Vec<(Set, Set)> = (0..count).map(effect).collect();
        // Registers that were written on every way to a block since all of them came from memory.
        let mut must = vec![ALL; count];
        let entry = self.block_at(self.entry).unwrap_or(0);
        for k in (0..count).filter_map(|k| self.returns_to(k)).chain([entry]) {
            if let Some(m) = must.get_mut(k) {
                *m = Set::default();
            }
        }
        let mut changed = true;
        while changed {
            changed = false;
            for k in 0..count {
                for to in self.inside_after(k) {
                    let new = must[to] & (must[k] | effects[k].1);
                    changed |= new != must[to];
                    must[to] = new;
                }
            }
        }
        let mut live: Vec<Set> = effects.iter().map(|e| e.0).collect();
        changed = true;
        while changed {
            changed = false;
            for k in (0..count).rev() {
                let behind = self.inside_after(k).fold(Set::default(), |all, to| all | live[to]);
                let new = live[k] | (behind & !effects[k].1);
                changed |= new != live[k];
                live[k] = new;
            }
        }
        // A register that only some of the ways to a block have written, and that nobody reads there, goes to memory on those
        // ways.
        let mut at_start = vec![Set::default(); count];
        changed = true;
        while changed {
            changed = false;
            for k in 0..count {
                let behind = at_start[k] | effects[k].1;
                for to in self.inside_after(k) {
                    let new = at_start[to] | (behind & (must[to] | live[to]));
                    changed |= new != at_start[to];
                    at_start[to] = new;
                }
            }
        }
        let mut written = vec![Set::default(); uses.len()];
        for (k, b) in self.blocks.iter().enumerate() {
            let mut now = at_start[k];
            for i in b.first..b.first + b.len {
                written[i] = now;
                now = now | Set(uses[i].writes, uses[i].v_writes);
            }
        }
        Flow { live, at_start, written }
    }
}

/// In the place of the offset of an address that is not known.
const NOWHERE: u32 = u32::MAX;

/// Numbers that no instruction has stand for the rare operations of a front end.
pub fn raw_of_rare(number: u16) -> u32 {
    1 + number as u32
}

fn from_raw(raw: u32) -> Inst {
    match raw {
        1..=0x1_0000 => Inst::Rare((raw - 1) as u16),
        _ => decode(raw),
    }
}

/// General and vector registers.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Set(pub u32, pub u32);

pub const ALL: Set = Set(u32::MAX, u32::MAX);

impl std::ops::BitOr for Set {
    type Output = Set;
    fn bitor(self, o: Set) -> Set {
        Set(self.0 | o.0, self.1 | o.1)
    }
}

impl std::ops::BitAnd for Set {
    type Output = Set;
    fn bitand(self, o: Set) -> Set {
        Set(self.0 & o.0, self.1 & o.1)
    }
}

impl std::ops::Not for Set {
    type Output = Set;
    fn not(self) -> Set {
        Set(!self.0, !self.1)
    }
}

/// What the registers of the host must have when the guest's live there inside of a region.
pub struct Flow {
    /// For each block, the registers whose values it needs from before. Code that comes from outside loads them.
    pub live: Vec<Set>,
    /// Registers with another value than in memory at the start of each block, and before each instruction.
    pub at_start: Vec<Set>,
    pub written: Vec<Set>,
}

/// The `count` registers with the most use, best first.
pub fn best(weights: &[u32; 32], count: usize) -> Vec<u8> {
    let mut all: Vec<u8> = (0..32).filter(|r| weights[*r as usize] > 0).collect();
    all.sort_by_key(|r| std::cmp::Reverse(weights[*r as usize]));
    all.truncate(count);
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    const RET: u32 = 0xd65f_03c0;
    const CMP_X0_X1: u32 = 0xeb01_001f;
    const ADD_X5: u32 = 0x9100_04a5;
    const MOV_X9: u32 = 0xd280_0029;

    /// `cbz x0` over some instructions, which can be negative.
    fn cbz(over: i32) -> u32 {
        0xb400_0000 | (over as u32 & 0x7_ffff) << 5
    }

    fn bl(over: i32) -> u32 {
        0x9400_0000 | over as u32 & 0x3ff_ffff
    }

    fn region(code: &[u32]) -> Region {
        Region::build(code.as_ptr() as u64, [0; 2], |_| true, &|_| false)
    }

    #[test]
    fn a_register_that_one_way_writes_goes_to_memory_there() {
        let code = [cbz(3), ADD_X5, MOV_X9, RET];
        let r = region(&code);
        let (flow, end) = (r.flow(), r.block_at(r.entry + 12).unwrap());
        assert_eq!(flow.live[0].0, 1 | 1 << 5 | 1 << 30);
        assert_eq!(flow.at_start[end], Set::default());
        // Behind both ways, the register stays where it is.
        let code = [MOV_X9, cbz(2), ADD_X5, RET];
        let r = region(&code);
        assert_eq!(r.flow().at_start[r.block_at(r.entry + 12).unwrap()].0, 1 << 9);
    }

    #[test]
    fn every_loop_has_a_head() {
        // Two loops in one: the inner one is the second instruction alone.
        let code = [ADD_X5, cbz(0), cbz(-2), RET];
        let r = region(&code);
        let heads = r.heads();
        let at = |k: u64| r.block_at(r.entry + 4 * k).unwrap();
        assert!(heads[at(0)] && heads[at(1)]);
        assert_eq!(heads.iter().filter(|h| **h).count(), 2);
    }

    #[test]
    fn a_head_takes_its_flags_from_memory() {
        // The entry is the third instruction, in the middle of a loop. The way around it comes to the fourth from code that
        // lies before it.
        let b_eq = 0x5400_0040;
        let code = [CMP_X0_X1, b_eq, CMP_X0_X1, 0x54ff_ffa0, RET];
        let r = Region::build(code.as_ptr() as u64 + 8, [0; 2], |_| true, &|_| false);
        let (heads, ways) = (r.heads(), r.takes_flags());
        assert!(heads.iter().any(|h| *h));
        for (k, is_head) in heads.iter().enumerate() {
            assert!(!is_head || ways[k] == Ways::Any, "block {k}");
        }
    }

    #[test]
    fn only_a_caller_that_reads_them_wants_flags_from_a_call() {
        // The called function at the end compares and returns.
        let b_eq = 0x5400_0040;
        for (behind, reads) in [(b_eq, true), (CMP_X0_X1, false), (MOV_X9, false)] {
            let code = [bl(4), behind, RET, RET, CMP_X0_X1, RET];
            let r = region(&code);
            assert_eq!(r.blocks[0].reads_result, reads, "{behind:x}");
            if GOES_ON {
                assert_eq!(r.returns_to(0), r.block_at(r.entry + 4));
            }
        }
    }
}
