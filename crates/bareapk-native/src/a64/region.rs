//! A piece of guest code that is translated at once: blocks that are connected by direct jumps.

use super::decode::decode_at;
use super::inst::*;
use super::uses::Uses;

/// Instructions in a region at most.
const MOST: usize = 384;
const MOST_BLOCKS: usize = 64;

pub struct Block {
    pub pc: u64,
    /// Place of its first instruction in the region.
    pub first: usize,
    pub len: usize,
    /// How many loops it lies in, as far as jumps back tell.
    pub depth: u32,
}

impl Block {
    pub fn end(&self) -> u64 {
        self.pc + 4 * self.len as u64
    }
}

pub struct Region {
    /// In the order of their addresses.
    pub blocks: Vec<Block>,
    pub code: Vec<Inst>,
    /// The instructions as the program has them.
    pub raw: Vec<u32>,
    /// The address of each instruction.
    pub pcs: Vec<u64>,
    pub uses: Vec<Uses>,
    /// For each instruction: somebody reads the flags that are there after it.
    pub flags_live: Vec<bool>,
    /// For each block: its successors in the region, and whether it can leave the region with flags that matter.
    edges: Vec<([Option<usize>; 2], bool)>,
    pub entry: u64,
}

/// Where a block goes: the target of its jump, and the next address if it can go on there.
pub fn successors(inst: &Inst, pc: u64) -> (Option<u64>, Option<u64>) {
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
fn is_quiet(i: &Inst) -> bool {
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
        let mut r = Region {
            blocks: vec![],
            code: vec![],
            raw: vec![],
            pcs: vec![],
            uses: vec![],
            flags_live: vec![],
            edges: vec![],
            entry,
        };
        for (&pc, &(raw, i)) in &code {
            let fresh = match r.blocks.last() {
                None => true,
                Some(b) => {
                    b.end() != pc || starts.contains(&pc) || r.code.last().is_some_and(Inst::ends_block)
                }
            };
            if fresh {
                r.blocks.push(Block { pc, first: r.code.len(), len: 0, depth: 0 });
            }
            if let Some(b) = r.blocks.last_mut() {
                b.len += 1;
            }
            r.code.push(i);
            r.pcs.push(pc);
            r.raw.push(raw);
            r.uses.push(Uses::of(&i));
        }
        r.find_loops();
        r.edges = r.blocks.iter().map(|b| r.edges_of(b, tagging, &runnable)).collect();
        r.find_flags();
        r
    }

    pub fn block_at(&self, pc: u64) -> Option<usize> {
        self.blocks.binary_search_by_key(&pc, |b| b.pc).ok()
    }

    /// The last instruction of a block and its address.
    pub fn last(&self, b: &Block) -> (&Inst, u64) {
        (&self.code[b.first + b.len - 1], b.end() - 4)
    }

    fn edges_of(
        &self,
        b: &Block,
        tagging: [u64; 2],
        runnable: &impl Fn(u64) -> bool,
    ) -> ([Option<usize>; 2], bool) {
        let (last, pc) = self.last(b);
        let (jump, on) = successors(last, pc);
        let mut leaves = false;
        let mut look = |to: Option<u64>| {
            let to = to?;
            let inside = self.block_at(to);
            if inside.is_none() {
                leaves |= !flags_dead_at(to, tagging, runnable);
            }
            inside
        };
        let to = [look(jump), look(on)];
        if (jump, on) == (None, None) {
            leaves = match last {
                Inst::Bl { offset } => {
                    !flags_dead_at(pc.wrapping_add(*offset as i64 as u64), tagging, runnable)
                }
                _ => true,
            };
        }
        (to, leaves)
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
                        && !(o.writes_flags || o.reads_flags)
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
        let mut spans = vec![];
        for b in &self.blocks {
            let (last, pc) = self.last(b);
            if let (Some(to), _) = successors(last, pc)
                && to <= pc
                && self.block_at(to).is_some()
            {
                spans.push((to, pc));
            }
        }
        for b in &mut self.blocks {
            b.depth = spans.iter().filter(|(from, to)| (*from..=*to).contains(&b.pc)).count().min(4) as u32;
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
                    now = u.reads_flags || (now && !u.writes_flags);
                }
                changed |= live_in[k] != now;
                live_in[k] = now;
            }
            if !changed {
                break;
            }
        }
        self.flags_live = live;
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

    /// All registers that the region writes.
    pub fn written(&self) -> (u32, u32) {
        self.uses.iter().fold((0, 0), |(g, v), u| (g | u.writes, v | u.v_writes))
    }
}

/// The `count` registers with the most use, best first.
pub fn best(weights: &[u32; 32], count: usize) -> Vec<u8> {
    let mut all: Vec<u8> = (0..32).filter(|r| weights[*r as usize] > 0).collect();
    all.sort_by_key(|r| std::cmp::Reverse(weights[*r as usize]));
    all.truncate(count);
    all
}
