//! Pieces of 32-bit Arm code for the translators: blocks of arm64 instructions that do the same.
//!
//! A block of the program can become more than one block here, because a condition of an instruction is a jump around what the
//! instruction does. Such inner blocks have addresses that no program can have.

use std::collections::BTreeMap;

use super::expand::{Item, expand, reg};
use super::interp::read;
use super::op::{Line, Op, flag, flags_of_condition};
use crate::a64::decode::decode;
use crate::a64::inst::Inst;
use crate::a64::region::{Block, INNER, MOST_BLOCKS, Region};
use crate::a64::uses::Uses;

/// Instructions of the program in a region at most. Each becomes one or two on average.
const MOST: usize = 256;
/// How far the search for a reader of the flags goes.
const LOOK: usize = 16;

/// Registers with values for one instruction only.
fn temporary() -> (u32, u32) {
    let general = reg::T.iter().fold(1 << reg::NEXT, |m, r| m | 1 << r);
    (general, u32::MAX << reg::V)
}

/// Where the program goes behind an instruction: the target of a jump, whether that is a call, and the next instruction if it
/// can go on there.
fn edges(l: &Line) -> (Option<u64>, bool, Option<u64>) {
    let on = Some(l.next_key());
    let otherwise = if l.cond < 14 { on } else { None };
    match l.op {
        Op::Branch { to, link } => (Some(to.into()), link.is_some(), otherwise),
        Op::BranchZero { to, .. } => (Some(to.into()), false, on),
        op if op.ends_block() => (None, false, otherwise),
        _ => (None, false, on),
    }
}

/// The code of the guest, of which only pages that may run are read.
struct Source<F> {
    base: u64,
    runnable: F,
}

impl<F: Fn(u64) -> bool> Source<F> {
    /// The instruction at an address. `known` is true when its page was looked at before.
    fn line(&self, at: u64, known: bool) -> Option<Line> {
        let place = self.base + (at as u32 & !1) as u64;
        // An instruction can lie in two pages.
        let crosses = at & 1 != 0 && place & 0xfff == 0xffe;
        if !known && !(self.runnable)(place) || crosses && !(self.runnable)(place + 2) {
            return None;
        }
        // SAFETY: the pages were there a moment ago. A program that takes them away meanwhile gets the fault, and only
        // vectors are owned, which leak at worst.
        Some(unsafe { read(self.base, at) })
    }

    /// The flags that the code at an address reads before it writes them.
    fn flags_read_at(&self, from: u64) -> u8 {
        let (mut at, mut open, mut read) = (from, flag::ALL, 0);
        for _ in 0..LOOK {
            let Some(l) = self.line(at, false) else { break };
            let (reads, writes) = l.op.flags();
            read |= open & reads;
            if l.cond < 14 {
                read |= open & flags_of_condition(l.cond);
            } else {
                open &= !writes;
            }
            if open == 0 {
                return read;
            }
            at = match edges(&l) {
                (Some(to), _, None) | (None, _, Some(to)) => to,
                _ => break,
            };
        }
        read | open
    }
}

/// A run of instructions with one entry.
struct Run {
    lines: Vec<Line>,
    /// The flags that somebody reads behind it.
    live: u8,
}

impl Run {
    /// The flags that somebody reads when they have a value at its start.
    fn wanted(&self) -> u8 {
        self.lines.iter().rev().fold(self.live, |now, l| {
            let (reads, writes) = l.op.flags();
            let kept = if l.cond < 14 { now | flags_of_condition(l.cond) } else { now & !writes };
            kept | reads
        })
    }
}

/// The runs that can be reached from `entry` by direct jumps, in the order of their addresses.
fn collect<F: Fn(u64) -> bool>(source: &Source<F>, entry: u64) -> Vec<Run> {
    // In the order of the program, whatever an `IT` has left.
    let place = |at: u64| (at as u32, (at >> 32) as u8);
    let mut lines = BTreeMap::new();
    let mut starts = vec![entry];
    let mut next = 0;
    while next < starts.len() {
        let mut at = starts[next];
        let mut known = false;
        next += 1;
        while !lines.contains_key(&place(at)) && lines.len() < MOST {
            let Some(l) = source.line(at, known && at & 0xffe != 0) else { break };
            lines.insert(place(at), l);
            let (jump, call, on) = edges(&l);
            let mut add = |to: Option<u64>| {
                if let Some(to) = to
                    && starts.len() < MOST_BLOCKS
                    && !starts.contains(&to)
                    && (to.abs_diff(entry) as u32) < 1 << 20
                {
                    starts.push(to);
                }
            };
            add(jump.filter(|_| !call));
            if l.op.ends_block() {
                add(on);
                break;
            }
            (at, known) = (l.next_key(), true);
        }
    }
    let mut runs: Vec<Run> = vec![];
    for l in lines.into_values() {
        let last = runs.last().and_then(|r| r.lines.last());
        let goes_on =
            last.is_some_and(|p| p.next_key() == l.key() && !p.op.ends_block() && !starts.contains(&l.key()));
        match runs.last_mut().filter(|_| goes_on) {
            Some(r) => r.lines.push(l),
            None => runs.push(Run { lines: vec![l], live: flag::ALL }),
        }
    }
    runs
}

/// Finds out which flags matter behind each run.
fn follow_flags<F: Fn(u64) -> bool>(source: &Source<F>, runs: &mut [Run]) {
    let starts: BTreeMap<u64, usize> = runs.iter().enumerate().map(|(k, r)| (r.lines[0].key(), k)).collect();
    // For each run: the runs behind it, and the flags that code outside reads.
    let ways: Vec<_> = runs
        .iter()
        .map(|r| {
            let Some(last) = r.lines.last() else { return ([None; 2], flag::ALL) };
            let (jump, call, on) = edges(last);
            let mut outside = if (jump, on) == (None, None) || jump.is_none() && last.op.ends_block() {
                // To an address that nobody knows. A function can leave its flags to the caller.
                flag::ALL
            } else {
                0
            };
            let mut inside = |to: Option<u64>| {
                let found = starts.get(&to?).copied().filter(|_| !call);
                if found.is_none() {
                    outside |= source.flags_read_at(to?);
                }
                found
            };
            ([inside(jump), inside(on)], outside)
        })
        .collect();
    let mut wanted = vec![0; runs.len()];
    let mut changed = true;
    while changed {
        changed = false;
        for k in (0..runs.len()).rev() {
            let (inside, outside) = ways[k];
            runs[k].live = inside.iter().flatten().fold(outside, |m, to| m | wanted[*to]);
            let now = runs[k].wanted();
            changed |= wanted[k] != now;
            wanted[k] = now;
        }
    }
}

/// Collects the region that begins at `entry`, an address as the program counter has it. `base` is the start of the window,
/// and `runnable` tells for a place in this program whether it has code that may run.
pub fn build(entry: u64, base: u64, runnable: impl Fn(u64) -> bool) -> Region {
    let source = Source { base, runnable };
    let mut runs = collect(&source, entry);
    follow_flags(&source, &mut runs);
    let region = Region::small(entry, temporary());
    let mut m = Maker { region, inner: 0, bytes: 0..0, open: false };
    for r in &runs {
        m.run(r, base);
    }
    m.region.finish(|to| source.flags_read_at(to) != 0);
    m.region
}

/// Makes blocks from expanded code.
struct Maker {
    region: Region,
    /// How many inner blocks there are.
    inner: u64,
    bytes: std::ops::Range<u64>,
    /// The last block has no end yet.
    open: bool,
}

/// `b.cond`, `b`, `cbz` and `br`, without the distance.
fn jump_if(cond: u8) -> (Inst, u32) {
    (Inst::BCond { cond, offset: 0 }, 0x5400_0000 | cond as u32)
}

impl Maker {
    fn begin(&mut self, pc: u64) {
        let first = self.region.code.len();
        self.region.blocks.push(Block { pc, first, bytes: self.bytes.clone(), ..Block::default() });
        self.open = true;
    }

    fn end(&mut self, jump: Option<u64>, call: bool, next: Option<u64>) {
        if let Some(b) = self.region.blocks.last_mut().filter(|_| self.open) {
            (b.jump, b.call, b.next) = (jump, call, next);
        }
        self.open = false;
    }

    fn put(&mut self, (i, raw): (Inst, u32), pc: u64) {
        self.region.push(i, raw, pc);
        if let Some(b) = self.region.blocks.last_mut() {
            b.len += 1;
        }
    }

    fn label(&mut self) -> u64 {
        self.inner += 1;
        INNER | self.inner
    }

    fn run(&mut self, r: &Run, base: u64) {
        let (Some(first), Some(last)) = (r.lines.first(), r.lines.last()) else { return };
        self.bytes = base + (first.pc & !1) as u64..base + (last.next() & !1) as u64;
        let items = expand(&r.lines, r.live).items;
        self.begin(first.key());
        // The end of the part with a condition, the condition, and the block behind it.
        let mut part: Option<(usize, u8, u64)> = None;
        // The part has changed the flags.
        let mut changed = false;
        let mut i = 0;
        while let Some(&(item, pc)) = items.get(i) {
            if let Some((end, cond, after)) = part.filter(|p| p.0 == i) {
                match item {
                    // The next instruction has the same condition, as is usual behind an `IT`.
                    Item::Unless(c, n) if c == cond && !changed && self.open => {
                        part = Some((end + 1 + n as usize, cond, after));
                        i += 1;
                        continue;
                    }
                    _ => {
                        self.end(None, false, Some(after));
                        self.begin(after);
                        part = None;
                    }
                }
            }
            i += 1;
            match item {
                Item::Word(w) => {
                    let inst = decode(w);
                    changed |= Uses::of(&inst).writes_flags;
                    self.put((inst, w), pc);
                }
                Item::Unless(cond, n) => {
                    let (body, after) = (self.label(), self.label());
                    self.put(jump_if(cond ^ 1), pc);
                    self.end(Some(after), false, Some(body));
                    self.begin(body);
                    (part, changed) = (Some((i + n as usize, cond, after)), false);
                }
                Item::Goto(to) if to == last.next_key() => self.end(None, false, Some(to)),
                Item::Goto(to) | Item::Call(to) => {
                    self.put((Inst::B { offset: 0 }, 0x1400_0000), pc);
                    self.end(Some(to), matches!(item, Item::Call(_)), None);
                }
                Item::GotoIf(..) | Item::GotoIfZero { .. } => {
                    let to = match item {
                        Item::GotoIf(cond, to) => {
                            self.put(jump_if(cond), pc);
                            to
                        }
                        Item::GotoIfZero { rn, nonzero, to } => {
                            let raw = 0x3400_0000 | (nonzero as u32) << 24 | rn as u32;
                            self.put((Inst::Cbz { sf: false, nonzero, rt: rn, offset: 0 }, raw), pc);
                            to
                        }
                        _ => continue,
                    };
                    // The next step only says where the program goes on otherwise.
                    self.end(Some(to), false, Some(last.next_key()));
                    i += 1;
                }
                Item::GotoReg(r) => {
                    self.put((Inst::Br { rn: r }, 0xd61f_0000 | (r as u32) << 5), pc);
                    self.end(None, false, None);
                }
                // The interpreter does these and says what comes next.
                Item::Service(_) | Item::NewCode(_) | Item::Undefined | Item::Breakpoint => {
                    self.put((Inst::Undefined, 0), pc);
                    self.end(None, false, None);
                }
                Item::Rare(op) => {
                    let number = self.region.rare.len() as u16;
                    self.region.rare.push(op);
                    changed = true;
                    self.put((Inst::Rare(number), 0), pc);
                }
            }
        }
        if self.open {
            self.end(None, false, Some(last.next_key()));
        }
    }
}
