//! Runs the code of a front end without a translation: blocks of expanded instructions, one after the other.

use std::collections::HashMap;
use std::hash::BuildHasherDefault;
use std::ops::Range;
use std::sync::atomic::{AtomicU32, Ordering};

use super::{Item, Items, Line, follow};
use crate::a64::decode::decode;
use crate::a64::interp::AddressHasher;
use crate::a64::interp::ops::{Builder, End, Row};
use crate::cpu::{Cpu, Stop};

/// Instructions of a block at most.
const LONGEST: usize = 64;

/// Makes a row from expanded code. Each item is one operation.
fn row(items: Items, base: u64, end: u64) -> Row {
    let mut row = Builder::default();
    for (item, pc) in items {
        match item {
            Item::Word(w) => row.inst(pc, &decode(w)),
            Item::Unless(cond, n) => row.unless(pc, cond, n as usize),
            Item::Goto(to) | Item::Call(to, _) => row.go(pc, to),
            Item::GotoIf(cond, to) => row.go_if(pc, cond, to),
            Item::GotoIfZero { rn, nonzero, to } => row.go_if_zero(pc, rn, nonzero, to),
            Item::GotoReg(r) | Item::CallReg(r, _) | Item::Return(r) => row.go_to_register(pc, r),
            Item::Service(next) => row.stop(pc, Stop::Service, next),
            Item::Undefined => row.stop(pc, Stop::Undefined, pc),
            Item::Breakpoint => row.stop(pc, Stop::Break(0), pc),
            Item::NewCode(next) => row.new_code(base + next as u32 as u64, next),
            Item::Rare(op) => row.rare(pc, op),
        }
    }
    row.finish(end)
}

/// What the blocks of a guest depend on.
#[derive(Clone, Copy)]
pub struct Guest<'a> {
    /// The start of its memory, or zero.
    pub base: u64,
    /// Counts changes of code that was there before.
    pub changes: &'a AtomicU32,
    /// Addresses of functions of the host, one for each 8 bytes.
    pub gates: &'a Range<u64>,
    /// See [`Line::expand`].
    pub loose: &'a dyn Fn(u64) -> bool,
}

/// The steps for the instructions from an address on, up to a jump or the end of the page.
///
/// # Safety
/// As for [`Line::read`].
unsafe fn block<L: Line>(g: &Guest<'_>, from: u64, most: usize) -> Box<Row> {
    let mut lines = Vec::with_capacity(16.min(most));
    let mut at = from;
    loop {
        // SAFETY: as the caller promises.
        let line = unsafe { L::read(g.base, at) };
        lines.push(line);
        let e = line.edges();
        at = line.next();
        if e.jump.is_some() || e.next.is_none() || lines.len() >= most || L::place(0, at) & 0xfff == 0 {
            break;
        }
    }
    // Nobody looks at the code behind the block, so all flags count.
    let taken: Vec<u8> = lines
        .iter()
        .map(|l| l.edges())
        .map(|e| {
            if e.jump.is_none() {
                0
            } else if e.call {
                e.unknown
            } else {
                L::FLAGS
            }
        })
        .collect();
    let end = lines.last().map_or(0, |l| if l.edges().next.is_some() { L::FLAGS } else { l.edges().unknown });
    let (live, _) = follow(&lines, &taken, end);
    Box::new(row(L::expand(&lines, &live, &taken, g.loose), g.base, at))
}

type Blocks = HashMap<u64, Box<Row>, BuildHasherDefault<AddressHasher>>;

#[derive(Default)]
pub struct Interpreter {
    blocks: Blocks,
    /// Blocks of one instruction, for the engine that translates.
    singles: Blocks,
    /// Blocks by the low bits of their address.
    recent: Vec<(u64, *const Row)>,
    generation: u32,
}

const RECENT: usize = 4096;

impl Interpreter {
    /// Forgets blocks whose code may have changed.
    fn refresh(&mut self, changes: &AtomicU32) {
        let now = changes.load(Ordering::Acquire);
        if now != self.generation || self.recent.is_empty() {
            self.generation = now;
            self.recent.clear();
            self.recent.resize(RECENT, (u64::MAX, std::ptr::null()));
            self.blocks.clear();
            self.singles.clear();
        }
    }

    /// Runs until something stops the processor, or `budget` blocks have run. A call of a function of the host stops with
    /// [`Stop::Budget`], and the caller sees it at the program counter.
    pub fn run<L: Line>(&mut self, cpu: &mut Cpu, g: &Guest<'_>, budget: u64) -> Stop {
        for _ in 0..budget {
            if cpu.attention != 0 {
                // SAFETY: the field is an aligned word. Another thread may write it at the same time.
                unsafe { AtomicU32::from_ptr(&raw mut cpu.attention) }.store(0, Ordering::Relaxed);
                return Stop::Attention;
            }
            self.refresh(g.changes);
            let pc = cpu.pc;
            if g.gates.contains(&L::place(g.base, pc)) {
                return Stop::Budget;
            }
            let slot = (pc >> 1) as usize % RECENT;
            if self.recent[slot].0 != pc {
                // SAFETY: the caller of this function guards against faults.
                let found = self.blocks.entry(pc).or_insert_with(|| unsafe { block::<L>(g, pc, LONGEST) });
                self.recent[slot] = (pc, &**found);
            }
            // SAFETY: blocks live in boxes that only `refresh` frees, and that empties `recent` too.
            let row = unsafe { &*self.recent[slot].1 };
            if row.run(cpu) == End::Stop {
                return cpu.stopped;
            }
        }
        Stop::Budget
    }

    /// Runs the instruction at the program counter alone. `None` when nothing stops the processor.
    pub fn step<L: Line>(&mut self, cpu: &mut Cpu, g: &Guest<'_>) -> Option<Stop> {
        self.refresh(g.changes);
        // SAFETY: the caller of this function guards against faults.
        let found = self.singles.entry(cpu.pc).or_insert_with(|| unsafe { block::<L>(g, cpu.pc, 1) });
        (found.run(cpu) == End::Stop).then_some(cpu.stopped)
    }
}
