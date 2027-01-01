//! Pieces of code of a front end for the translators: blocks of arm64 instructions that do the same.
//!
//! A run of instructions of the program can become more than one block here, because a condition of an instruction is a jump
//! around what the instruction does. Such inner blocks have addresses that no program can have.

use std::collections::BTreeMap;

use super::{Item, Items, Line, Rare, follow};
use crate::a64::decode::decode;
use crate::a64::inst::Inst;
use crate::a64::region::{Block, Flags, GOES_ON, INNER, MOST_BLOCKS, Region, is_quiet, raw_of_rare};
use crate::a64::uses::Uses;
use crate::abi::Abi;
use crate::functions::Function;

/// Instructions of the program in a region at most. Each becomes one or two on average.
const MOST: usize = 128;
/// How far the search for a reader of the flags goes.
const LOOK: usize = 16;
/// Jumps over more bytes begin another region.
const FAR: u64 = 1 << 20;
const PAGE: u64 = 0xfff;

/// The code of the guest, of which only pages that may run are read.
struct Source<F> {
    base: u64,
    runnable: F,
}

impl<F: Fn(u64) -> bool> Source<F> {
    /// The instruction at an address. `known` is true when its page was looked at before.
    fn line<L: Line>(&self, at: u64, known: bool) -> Option<L> {
        let place = L::place(self.base, at);
        let crosses = place & PAGE > PAGE + 1 - L::LONGEST;
        if !known && !(self.runnable)(place) {
            return None;
        }
        // An instruction near the end can need the next page. Without that page, the program faults when it comes there.
        if crosses && !(self.runnable)((place | PAGE) + 1) {
            return None;
        }
        // SAFETY: the pages were there a moment ago. A program that takes them away meanwhile gets the fault, and only
        // vectors are owned, which leak at worst.
        Some(unsafe { L::read(self.base, at) })
    }

    /// The flags that the code at an address reads before it writes them.
    fn flags_read_at<L: Line>(&self, from: u64) -> u8 {
        let (read, passed, _) = self.follow_flags::<L>(from);
        read | passed
    }

    /// What the code at an address does with the flags.
    fn flags_at<L: Line>(&self, from: u64) -> Flags {
        match self.follow_flags::<L>(from) {
            (0, 0, _) => Flags::Written,
            (0, _, true) => Flags::Returned,
            _ => Flags::Read,
        }
    }

    /// The flags that the code at an address reads, those that it lets pass, and whether these go where nobody knows.
    fn follow_flags<L: Line>(&self, from: u64) -> (u8, u8, bool) {
        let (mut at, mut open, mut read) = (from, L::FLAGS, 0);
        for _ in 0..LOOK {
            let Some(l) = self.line::<L>(at, false) else { break };
            let ((reads, writes), e) = (l.flags(), l.edges());
            read |= open & reads;
            open &= !writes;
            at = match (e.jump, e.call, e.next) {
                _ if open == 0 => return (read, 0, false),
                (Some(to), false, None) | (None, _, Some(to)) => to,
                // Two ways, or one that nobody knows.
                (_, _, None) => return (read, open & e.unknown, true),
                _ => break,
            };
        }
        (read, open, false)
    }
}

/// Instructions that follow each other, with one entry. Jumps with a condition can lead out of the middle.
struct Run<L> {
    lines: Vec<L>,
    /// The flags that are read behind each instruction, and at the target of its jump.
    live: Vec<u8>,
    taken: Vec<u8>,
}

/// The runs that can be reached from `entry` by direct jumps, in the order of their addresses.
/// `known` tells whether an address has a translation already, and `goes_on` whether the code behind calls takes part.
fn collect<L: Line, F: Fn(u64) -> bool>(
    source: &Source<F>,
    entry: u64,
    known: &dyn Fn(u64) -> bool,
    goes_on: bool,
) -> Vec<Run<L>> {
    // An address can have more parts than the place, which belong to the same instructions.
    let order = |at: u64| (L::place(0, at), at);
    let mut lines = BTreeMap::new();
    let mut starts = vec![entry];
    let mut next = 0;
    while next < starts.len() {
        let mut at = starts[next];
        let mut is_near = false;
        next += 1;
        while !lines.contains_key(&order(at)) && lines.len() < MOST && (at == entry || !known(at)) {
            let Some(l) = source.line::<L>(at, is_near && L::place(0, at) & PAGE != 0) else { break };
            lines.insert(order(at), l);
            let e = l.edges();
            if let Some(to) = e.jump.filter(|_| !e.call)
                && starts.len() < MOST_BLOCKS
                && !starts.contains(&to)
                && L::place(0, to).abs_diff(L::place(0, entry)) < FAR
            {
                starts.push(to);
            }
            if goes_on && e.call && starts.len() < MOST_BLOCKS && !starts.contains(&l.next()) {
                // The program comes back behind a call.
                starts.push(l.next());
            }
            let Some(on) = e.next else { break };
            (at, is_near) = (on, true);
        }
    }
    let mut runs: Vec<Run<L>> = vec![];
    for l in lines.into_values() {
        let last = runs.last().and_then(|r| r.lines.last());
        let goes_on = last.is_some_and(|p| p.edges().next == Some(l.at()) && !starts.contains(&l.at()));
        match runs.last_mut().filter(|_| goes_on) {
            Some(r) => r.lines.push(l),
            None => runs.push(Run { lines: vec![l], live: vec![], taken: vec![] }),
        }
    }
    runs
}

/// Finds out which flags matter behind each instruction.
fn follow_flags<L: Line, F: Fn(u64) -> bool>(source: &Source<F>, runs: &mut [Run<L>]) {
    let starts: BTreeMap<u64, usize> = runs.iter().enumerate().map(|(k, r)| (r.lines[0].at(), k)).collect();
    /// Where the readers of flags are: in a run, or outside with these flags.
    #[derive(Clone, Copy)]
    enum Reader {
        Run(usize),
        Outside(u8),
    }
    let reader = |to: u64| match starts.get(&to) {
        Some(k) => Reader::Run(*k),
        None => Reader::Outside(source.flags_read_at::<L>(to)),
    };
    let ways: Vec<(Vec<Reader>, Reader)> = runs
        .iter()
        .map(|r| {
            let taken = r.lines.iter().map(|l| match l.edges() {
                e if e.call => Reader::Outside(e.unknown),
                e => e.jump.map_or(Reader::Outside(0), reader),
            });
            let e = r.lines.last().map(|l| l.edges()).unwrap_or_default();
            (taken.collect(), e.next.map_or(Reader::Outside(e.unknown), reader))
        })
        .collect();
    let mut wanted = vec![0; runs.len()];
    let mut changed = true;
    while changed {
        changed = false;
        for k in (0..runs.len()).rev() {
            let value = |r: Reader| match r {
                Reader::Run(k) => wanted[k],
                Reader::Outside(flags) => flags,
            };
            let taken: Vec<u8> = ways[k].0.iter().map(|r| value(*r)).collect();
            let (live, now) = follow(&runs[k].lines, &taken, value(ways[k].1));
            changed |= wanted[k] != now;
            wanted[k] = now;
            (runs[k].live, runs[k].taken) = (live, taken);
        }
    }
}

/// Collects the region that begins at `entry`, an address as the program counter has it. `base` is the start of the memory of
/// the guest, and `runnable` tells for a place in this program whether it has code that may run. `known` tells whether an
/// address has a translation already.
pub fn build<L: Line>(
    entry: u64,
    base: u64,
    runnable: impl Fn(u64) -> bool,
    known: &dyn Fn(u64) -> bool,
    loose: &dyn Fn(u64) -> bool,
) -> Region {
    let source = Source { base, runnable };
    let whole = make::<L, _>(&source, entry, known, loose, GOES_ON);
    // As in `Region::build`.
    if GOES_ON && whole.is_crowded() { make::<L, _>(&source, entry, known, loose, false) } else { whole }
}

fn make<L: Line, F: Fn(u64) -> bool>(
    source: &Source<F>,
    entry: u64,
    known: &dyn Fn(u64) -> bool,
    loose: &dyn Fn(u64) -> bool,
    goes_on: bool,
) -> Region {
    let base = source.base;
    let mut runs = collect::<L, _>(source, entry, known, goes_on);
    follow_flags(source, &mut runs);
    let mut m = Maker { region: Region::expanded(entry, L::TEMPORARY), inner: 0, bytes: 0..0, open: false };
    for r in &runs {
        m.run(r, base, loose);
    }
    m.region.finish(|to| source.flags_at::<L>(to));
    m.region
}

/// The region for a function of the C library that the host runs itself, and the return from it.
pub fn of_function<L: Line>(entry: u64, base: u64, abi: Abi, f: Function) -> Region {
    let mut region = Region::expanded(entry, (0, 0));
    region.rare.push(Rare::Function(abi, f));
    region.push(Inst::Rare(0), raw_of_rare(0), entry);
    // It takes its arguments from memory and leaves its result there, so no register is loaded for it.
    region.uses[0] = Uses::default();
    let back = match abi {
        Abi::Arm64 => 30,
        Abi::Arm32 => 14,
        Abi::X86_64 => {
            let to = crate::x86::expand::reg::T[0];
            let raw = super::words::pop(to);
            region.push(decode(raw), raw, entry);
            to
        }
    };
    region.push(Inst::Ret { rn: back }, 0xd65f_0000 | (back as u32) << 5, entry);
    let len = region.code.len();
    let place = L::place(base, entry);
    region.blocks.push(Block { pc: entry, len, bytes: place..place + 4, ..Block::default() });
    region.finish(|_| Flags::Written);
    region
}

/// The region for a function whose code is given, instead of what stands at `entry`.
pub fn of_items<L: Line>(entry: u64, base: u64, items: &Items) -> Region {
    let place = L::place(base, entry);
    let region = Region::expanded(entry, L::TEMPORARY);
    let mut m = Maker { region, inner: 0, bytes: place..place + 4, open: false };
    m.items(items, entry, entry);
    m.region.finish(|_| Flags::Written);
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

/// `b.cond` without the distance.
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

    /// The last block ends with a call that comes back to an address.
    fn comes_back(&mut self, to: Option<u64>) {
        if let Some(b) = self.region.blocks.last_mut().filter(|_| self.open) {
            b.back = to;
        }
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

    fn run<L: Line>(&mut self, r: &Run<L>, base: u64, loose: &dyn Fn(u64) -> bool) {
        let (Some(first), Some(last)) = (r.lines.first(), r.lines.last()) else { return };
        self.bytes = L::place(base, first.at())..L::place(base, last.next());
        self.items(&L::expand(&r.lines, &r.live, &r.taken, loose), first.at(), last.next());
    }

    /// Blocks for the items of a run that begins at an address and ends before `next`.
    fn items(&mut self, items: &Items, first: u64, next: u64) {
        self.begin(first);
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
            // The last step only says where the program goes on.
            let is_last = |item: Item| matches!(item, Item::Goto(to) if to == next);
            match item {
                Item::Word(w) => {
                    let inst = decode(w);
                    changed |= Uses::of(&inst).writes_flags;
                    self.put((inst, w), pc);
                    if let Some(u) = self.region.uses.last_mut().filter(|_| part.is_some()) {
                        u.needs_flags = !is_quiet(&inst);
                    }
                }
                Item::Unless(cond, n) => {
                    let (body, after) = (self.label(), self.label());
                    self.put(jump_if(cond ^ 1), pc);
                    self.end(Some(after), false, Some(body));
                    self.begin(body);
                    (part, changed) = (Some((i + n as usize, cond, after)), false);
                }
                _ if i == items.len() && is_last(item) => self.end(None, false, Some(next)),
                Item::Goto(to) | Item::Call(to, _) => {
                    self.put((Inst::B { offset: 0 }, 0x1400_0000), pc);
                    let back = if let Item::Call(_, back) = item { Some(back) } else { None };
                    self.comes_back(back);
                    self.end(Some(to), back.is_some(), None);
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
                    if i + 1 == items.len() && is_last(items[i].0) {
                        self.end(Some(to), false, Some(next));
                        i += 1;
                    } else {
                        let next = self.label();
                        self.end(Some(to), false, Some(next));
                        self.begin(next);
                    }
                }
                Item::GotoReg(r) | Item::CallReg(r, _) => {
                    self.put((Inst::Br { rn: r }, 0xd61f_0000 | (r as u32) << 5), pc);
                    self.comes_back(if let Item::CallReg(_, back) = item { Some(back) } else { None });
                    self.end(None, false, None);
                }
                Item::Return(r) => {
                    self.put((Inst::Ret { rn: r }, 0xd65f_0000 | (r as u32) << 5), pc);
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
                    self.put((Inst::Rare(number), raw_of_rare(number)), pc);
                }
            }
        }
        if self.open {
            self.end(None, false, Some(next));
        }
    }
}
