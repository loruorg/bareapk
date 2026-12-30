//! A piece of guest code that is translated at once: blocks that are connected by direct jumps.

use super::decode::decode;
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
    pub uses: Vec<Uses>,
    /// For each instruction: somebody reads the flags that are there after it.
    pub flags_live: Vec<bool>,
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

fn read(pc: u64) -> Inst {
    // SAFETY: the address of guest code that is about to run. A fault in here goes to the guest, as in the interpreter.
    // Only vectors are owned, which leak at worst.
    decode(unsafe { (pc as usize as *const u32).read_unaligned() })
}

/// True when the code at `pc` writes the flags before it reads them.
fn flags_dead_at(pc: u64) -> bool {
    let mut at = pc;
    for _ in 0..12 {
        // The next page may not be there.
        if at & 0xfff == 0 && at != pc {
            return false;
        }
        let i = read(at);
        let u = Uses::of(&i);
        if u.reads_flags {
            return false;
        }
        if u.writes_flags || matches!(i, Inst::Bl { .. } | Inst::Blr { .. } | Inst::Ret { .. }) {
            return true;
        }
        if i.ends_block() {
            return false;
        }
        at += 4;
    }
    false
}

impl Region {
    /// Collects the region that begins at `entry`. `runnable` tells whether a page has code that may run.
    pub fn build(entry: u64, runnable: impl Fn(u64) -> bool) -> Region {
        // Addresses where blocks begin, and the instructions that were read.
        let mut starts = vec![entry];
        let mut code = std::collections::BTreeMap::<u64, Inst>::new();
        let mut next = 0;
        while next < starts.len() {
            let mut pc = starts[next];
            next += 1;
            loop {
                if code.contains_key(&pc) || code.len() >= MOST {
                    break;
                }
                if (pc & 0xfff == 0 || code.is_empty()) && !runnable(pc) {
                    break;
                }
                let i = read(pc);
                code.insert(pc, i);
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
        let mut r = Region { blocks: vec![], code: vec![], uses: vec![], flags_live: vec![], entry };
        for (&pc, &i) in &code {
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
            r.uses.push(Uses::of(&i));
        }
        r.find_loops();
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

    /// Successors of a block that lie in the region, and whether it can leave the region with flags that matter.
    fn edges(&self, b: &Block) -> ([Option<usize>; 2], bool) {
        let (last, pc) = self.last(b);
        let (jump, on) = successors(last, pc);
        let mut leaves =
            matches!(last, Inst::Br { .. } | Inst::Svc { .. } | Inst::Hlt { .. } | Inst::Brk { .. })
                || matches!(last, Inst::Undefined | Inst::Cache { op: Cache::Instructions, .. });
        let mut look = |to: Option<u64>| {
            let to = to?;
            let inside = self.block_at(to);
            if inside.is_none() {
                leaves |= !flags_dead_at(to);
            }
            inside
        };
        ([look(jump), look(on)], leaves)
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
        let edges: Vec<_> = self.blocks.iter().map(|b| self.edges(b)).collect();
        // For each block: flags are read before they are written, and flags pass through it.
        let mut live_in = vec![false; self.blocks.len()];
        let mut live = vec![false; self.code.len()];
        loop {
            let mut changed = false;
            for (k, b) in self.blocks.iter().enumerate().rev() {
                let ([x, y], leaves) = edges[k];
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
