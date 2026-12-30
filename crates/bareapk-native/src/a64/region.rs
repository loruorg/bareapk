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
pub const MOST_BLOCKS: usize = 64;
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
    /// The memory from which the code comes.
    pub bytes: Range<u64>,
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
    /// For each block: its successors in the region, and whether it can leave the region with flags that matter.
    edges: Vec<([Option<usize>; 2], bool)>,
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

/// True when the code at `pc` writes the flags before it reads them. A return says nothing: compilers move a comparison that
/// several functions share into a small function, and the caller reads its flags.
fn flags_dead_at(pc: u64, tagging: [u64; 2], runnable: &impl Fn(u64) -> bool) -> bool {
    let (mut at, mut page) = (pc, None);
    for _ in 0..16 {
        if page != Some(at >> 12) {
            page = Some(at >> 12);
            if !runnable(at) {
                return false;
            }
        }
        let (_, i) = read(at, tagging);
        let u = Uses::of(&i);
        if u.reads_flags {
            return false;
        }
        if u.writes_flags {
            return true;
        }
        at = match i {
            Inst::B { offset } | Inst::Bl { offset } => at.wrapping_add(offset as i64 as u64),
            _ if i.ends_block() => return false,
            _ => at + 4,
        };
    }
    false
}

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

impl Region {
    /// Collects the region that begins at `entry`. `runnable` tells whether a page has code that may run.
    pub fn build(entry: u64, tagging: [u64; 2], runnable: impl Fn(u64) -> bool) -> Region {
        // Addresses where blocks begin, and the instructions that were read.
        let mut starts = vec![entry];
        let mut code = std::collections::BTreeMap::<u64, (u32, Inst)>::new();
        let mut next = 0;
        while next < starts.len() {
            let mut pc = starts[next];
            let first = pc;
            next += 1;
            loop {
                if code.contains_key(&pc) || code.len() >= MOST {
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
            }
            r.push(i, raw, pc);
        }
        r.finish(|to| !flags_dead_at(to, tagging, &runnable));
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

    /// Follows the edges when all blocks are there. `reads_flags` tells for an address outside whether the code there reads the
    /// flags before it writes them.
    pub fn finish(&mut self, reads_flags: impl Fn(u64) -> bool) {
        self.places = self.blocks.iter().enumerate().map(|(k, b)| (b.pc, k)).collect();
        self.places.sort_unstable();
        self.find_loops();
        let edges = self.blocks.iter().map(|b| {
            let mut leaves = (b.jump, b.next) == (None, None);
            let mut look = |to: Option<u64>| {
                let inside = self.block_at(to?);
                // Nobody knows what a function has done to the flags when it is back.
                if b.call || inside.is_none() {
                    leaves |= reads_flags(to?);
                }
                inside.filter(|_| !b.call)
            };
            let to = [look(b.jump), look(b.next)];
            (to, leaves)
        });
        self.edges = edges.collect();
        self.find_flags();
    }

    pub fn block_at(&self, pc: u64) -> Option<usize> {
        let at = self.places.binary_search_by_key(&pc, |p| p.0).ok()?;
        Some(self.places[at].1)
    }

    /// The blocks that come after block `k`: the one that it jumps to, and the next one.
    pub fn after(&self, k: usize) -> [Option<usize>; 2] {
        self.edges[k].0
    }

    /// True when flags matter behind block `k` outside of the region.
    pub fn leaves_with_flags(&self, k: usize) -> bool {
        self.edges[k].1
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
        // A call brings its flags in memory.
        for to in self.blocks.iter().filter(|b| b.call).filter_map(|b| self.block_at(b.jump?)) {
            ways[to].2 = false;
        }
        let entry = self.block_at(self.entry);
        let kind = |(k, w): (usize, &(u32, u32, bool))| match w {
            _ if Some(k) == entry => Ways::Any,
            (_, 1, true) => Ways::One,
            (1, 2, true) => Ways::Two,
            _ => Ways::Any,
        };
        ways.iter().enumerate().map(kind).collect()
    }

    /// The block to which block `k` jumps back.
    pub fn loop_of(&self, k: usize) -> Option<usize> {
        self.block_at(self.blocks[k].jump?).filter(|to| *to <= k)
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
        // For each block: flags are read before they are written, and flags pass through it.
        let mut live_in = vec![false; self.blocks.len()];
        let mut live = vec![false; self.code.len()];
        loop {
            let mut changed = false;
            for (k, b) in self.blocks.iter().enumerate().rev() {
                let ([x, y], leaves) = self.edges[k];
                let mut now = leaves || x.is_some_and(|i| live_in[i]) || y.is_some_and(|i| live_in[i]);
                for i in (b.first..b.first + b.len).rev() {
                    live[i] = now;
                    let u = &self.uses[i];
                    now = u.reads_flags || u.needs_flags || (now && !u.writes_flags);
                }
                changed |= live_in[k] != now;
                live_in[k] = now;
            }
            if !changed {
                break;
            }
        }
        (self.flags_live, self.flags_in) = (live, live_in);
    }

    /// How much each register is used: general ones with the stack pointer as 31, and vectors.
    pub fn weights(&self) -> ([u32; 32], [u32; 32]) {
        let (mut general, mut vector) = ([0u32; 32], [0u32; 32]);
        for b in &self.blocks {
            let w = 8u32.pow(b.depth);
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
        (self.flags_in, self.edges) = (vec![], vec![]);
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
            out.extend([offset(b.pc), b.first as u32, b.len as u32, maybe(b.jump), maybe(b.next)]);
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
            let (jump, next) = (maybe(next()?), maybe(next()?));
            r.blocks.push(Block { pc, first, len, jump, next, ..Block::default() });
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
        // Registers that were written on some way to a block, and on every way.
        let (mut may, mut must) = (vec![Set::default(); count], vec![ALL; count]);
        let entry = self.block_at(self.entry).unwrap_or(0);
        if let Some(m) = must.get_mut(entry) {
            *m = Set::default();
        }
        let mut changed = true;
        while changed {
            changed = false;
            for k in 0..count {
                let (some, every) = (may[k] | effects[k].1, must[k] | effects[k].1);
                for to in self.inside_after(k) {
                    let new = (may[to] | some, must[to] & every);
                    changed |= new != (may[to], must[to]);
                    (may[to], must[to]) = new;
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
        let mut load = live.get(entry).copied().unwrap_or_default();
        let mut written = vec![Set::default(); uses.len()];
        for (k, b) in self.blocks.iter().enumerate() {
            let (mut some, mut every) = (may[k], must[k]);
            for i in b.first..b.first + b.len {
                written[i] = some;
                let new = Set(uses[i].writes, uses[i].v_writes);
                // Where a register was written on some ways only, its place in the host has the old value on the others.
                load = load | (some & !every);
                (some, every) = (some | new, every | new);
            }
            load = load | (some & !every);
        }
        Flow { load, at_start: may, written }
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
    /// Registers whose values the code needs from before.
    pub load: Set,
    /// Registers that can have another value than before at the start of each block, and before each instruction.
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
