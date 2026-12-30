//! The code of a method as blocks, from one entry on.

use std::ops::Range;

use bareapk_dex::{Code, Insn, Payload};

use crate::Refused;

/// What a block does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// It has instructions of the method.
    Code,
    /// Finds out how far the main part of a loop may count, by its place in [`Body::counted`](crate::plan::Body::counted).
    Limit(usize),
    /// Goes to the main part of the loop below that limit, else to the original loop.
    Guard(usize),
}

/// Instructions without a jump in or out in the middle.
pub struct Block {
    /// Its instructions, as a range of [`Flow::insns`].
    pub insns: Range<usize>,
    /// Where it can go, without exceptions.
    pub next: Vec<usize>,
    /// A jump from later code comes here.
    pub is_loop: bool,
    /// All ways from here end with an exception, so the code runs rarely.
    pub is_cold: bool,
    pub kind: Kind,
}

#[derive(Clone)]
pub struct Step {
    pub pc: u32,
    pub insn: Insn,
    /// The handlers of exceptions, as an index into [`Flow::catches`]. Only for instructions that can throw.
    pub catches: Option<usize>,
}

pub struct Flow {
    pub insns: Vec<Step>,
    pub blocks: Vec<Block>,
    /// The block where the code starts.
    pub entry: usize,
    /// Lists of handlers in the order of the DEX file.
    pub catches: Vec<Vec<usize>>,
}

/// True for instructions that can throw or run other code.
pub fn can_throw(code: u8) -> bool {
    matches!(code,
        0x1a..=0x27 | 0x44..=0x6d | 0x6e..=0x72 | 0x74..=0x78 | 0x93 | 0x94 | 0x9e | 0x9f | 0xb3 | 0xb4 | 0xbe | 0xbf
        | 0xd3 | 0xd4 | 0xdb | 0xdc | 0xfa..=0xff)
}

pub fn is_call(code: u8) -> bool {
    matches!(code, 0x6e..=0x72 | 0x74..=0x78 | 0xfa..=0xfd)
}

/// The places where an instruction can jump to.
pub fn targets(code: &Code, pc: u32, insn: &Insn) -> Result<Vec<u32>, Refused> {
    let to = |offset: i32| pc.checked_add_signed(offset).ok_or(Refused::Damaged);
    match insn.code {
        0x28..=0x2a | 0x32..=0x3d => Ok(vec![to(insn.offset)?]),
        0x2b | 0x2c => {
            let data = Payload::decode(code.insns, to(insn.offset)? as usize).map_err(|_| Refused::Damaged)?;
            data.cases().iter().map(|(_, o)| to(*o)).collect()
        }
        _ => Ok(Vec::new()),
    }
}

/// Marks the blocks that throw and those that only lead to them.
fn mark_cold(insns: &[Step], blocks: &mut [Block]) {
    const THROW: u8 = 0x27;
    for b in blocks.iter_mut() {
        b.is_cold = insns[b.insns.end - 1].insn.code == THROW;
    }
    // Most blocks come before those that they lead to, so one round from the end finds nearly all.
    let mut changed = true;
    while changed {
        changed = false;
        for n in (0..blocks.len()).rev() {
            let leads = !blocks[n].next.is_empty() && blocks[n].next.iter().all(|to| blocks[*to].is_cold);
            if leads && !blocks[n].is_cold {
                blocks[n].is_cold = true;
                changed = true;
            }
        }
    }
}

impl Flow {
    /// Finds what can be reached from `entry`. `limit` is the largest number of instructions.
    pub fn new(code: &Code, entry: u32, limit: usize) -> Result<Flow, Refused> {
        let damaged = |_| Refused::Damaged;
        // For each unit of the code: 1 if an instruction starts there, 2 if a block does.
        let mut marks = vec![0u8; code.insns.len()];
        let mut work = vec![entry];
        let mut lists: Vec<Vec<u32>> = Vec::new();
        let mut ranges = Vec::new();
        for t in code.tries() {
            let list = code.catches(&t).map_err(damaged)?.map(|c| c.map(|c| c.address));
            lists.push(list.collect::<Result<_, _>>().map_err(damaged)?);
            ranges.push(t.start..t.start + u32::from(t.count));
        }
        let mut count = 0;
        while let Some(start) = work.pop() {
            *marks.get_mut(start as usize).ok_or(Refused::Damaged)? |= 2;
            let mut pc = start;
            loop {
                let mark = marks.get_mut(pc as usize).ok_or(Refused::Damaged)?;
                if *mark & 1 != 0 {
                    break;
                }
                *mark |= 1;
                count += 1;
                if count > limit {
                    return Err(Refused::Large);
                }
                let insn = Insn::decode(code.insns, pc as usize).map_err(damaged)?;
                let mut to = targets(code, pc, &insn)?;
                if can_throw(insn.code)
                    && let Some(n) = ranges.iter().position(|r| r.contains(&pc))
                {
                    to.extend(&lists[n]);
                }
                let branches = matches!(insn.code, 0x2b | 0x2c | 0x32..=0x3d);
                if branches {
                    to.push(pc + insn.units() as u32);
                }
                for t in to {
                    let mark = marks.get_mut(t as usize).ok_or(Refused::Damaged)?;
                    if *mark & 2 == 0 {
                        *mark |= 2;
                        work.push(t);
                    }
                }
                if branches || insn.ends_block() {
                    break;
                }
                pc += insn.units() as u32;
            }
        }
        let mut insns = Vec::with_capacity(count);
        let mut starts = Vec::new();
        for pc in (0..marks.len()).filter(|pc| marks[*pc] & 1 != 0) {
            if marks[pc] & 2 != 0 {
                starts.push((pc as u32, insns.len()));
            }
            let insn = Insn::decode(code.insns, pc).map_err(damaged)?;
            let catches =
                can_throw(insn.code).then(|| ranges.iter().position(|r| r.contains(&(pc as u32)))).flatten();
            insns.push(Step { pc: pc as u32, insn, catches });
        }
        // The entry must be the first block, wherever its code lies.
        let first = starts.iter().position(|s| s.0 == entry).ok_or(Refused::Damaged)?;
        let number = |n: usize| if n == first { 0 } else { n + usize::from(n < first) };
        let block_at = |pc: u32| {
            starts.binary_search_by_key(&pc, |s| s.0).map(number).map_err(|_| Refused::Damaged)
        };
        let mut blocks: Vec<Option<Block>> = (0..starts.len()).map(|_| None).collect();
        let mut back = vec![false; starts.len()];
        for (n, (_, from)) in starts.iter().enumerate() {
            let to = starts.get(n + 1).map_or(insns.len(), |s| s.1);
            let last = &insns[to - 1];
            let mut next = Vec::new();
            for t in targets(code, last.pc, &last.insn)? {
                next.push(block_at(t)?);
                back[block_at(t)?] |= t <= last.pc;
            }
            if !last.insn.ends_block() {
                next.push(block_at(last.pc + last.insn.units() as u32)?);
            }
            blocks[number(n)] = Some(Block { insns: *from..to, next, is_loop: false, is_cold: false, kind: Kind::Code });
        }
        let mut blocks: Vec<Block> = blocks.into_iter().flatten().collect();
        blocks.iter_mut().zip(back).for_each(|(b, is)| b.is_loop = is);
        mark_cold(&insns, &mut blocks);
        // Lists of ranges that no instruction uses can have handlers that were never decoded.
        let used = |n: usize| insns.iter().any(|s| s.catches == Some(n));
        let catches = lists.iter().enumerate().map(|(n, list)| {
            if used(n) { list.iter().map(|pc| block_at(*pc)).collect() } else { Ok(Vec::new()) }
        });
        let catches = catches.collect::<Result<_, _>>()?;
        Ok(Flow { insns, blocks, entry: 0, catches })
    }

    pub fn steps(&self, block: usize) -> &[Step] {
        &self.insns[self.blocks[block].insns.clone()]
    }

    /// The blocks to which a block can go, by exceptions too.
    pub fn followers(&self, block: usize) -> Vec<usize> {
        let handlers = self.steps(block).iter().filter_map(|s| s.catches);
        let mut to: Vec<usize> = handlers.flat_map(|c| self.catches[c].iter().copied()).collect();
        to.extend(self.blocks[block].next.iter().copied());
        to
    }

    /// The blocks in an order in which most come after all that lead to them.
    pub fn order(&self) -> Vec<usize> {
        let mut seen = vec![false; self.blocks.len()];
        let mut out = Vec::with_capacity(self.blocks.len());
        seen[self.entry] = true;
        let mut stack = vec![(self.entry, self.followers(self.entry))];
        while let Some((b, to)) = stack.last_mut() {
            match to.pop() {
                Some(t) if !seen[t] => {
                    seen[t] = true;
                    stack.push((t, self.followers(t)));
                }
                Some(_) => {}
                None => {
                    out.push(*b);
                    stack.pop();
                }
            }
        }
        out.reverse();
        out
    }
}
