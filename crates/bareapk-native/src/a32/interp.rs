//! Runs 32-bit Arm code without a translation: blocks of expanded instructions, one after the other.

use std::collections::HashMap;
use std::hash::BuildHasherDefault;
use std::ops::Range;
use std::sync::atomic::{AtomicU32, Ordering};

use super::expand::{Code, Item, expand, reg};
use super::op::{Line, Op, flag};
use super::thumb::Then;
use super::{arm, rare, thumb};
use crate::a64::decode::decode;
use crate::a64::inst::Inst;
use crate::a64::interp::{AddressHasher, Flow, execute};
use crate::cpu::{Cpu, Stop, condition};

/// Instructions of a block at most.
const LONGEST: usize = 64;

/// A step of a block.
enum Step {
    Inst(Inst),
    Unless(u8, u16),
    Goto(u64),
    GotoIf(u8, u64),
    GotoIfZero { rn: u8, nonzero: bool, to: u64 },
    GotoReg(u8),
    Service(u64),
    Undefined,
    Breakpoint,
    NewCode(u64),
    Rare(Op),
}

type Block = Box<[(Step, u64)]>;

fn steps(code: Code) -> Block {
    let one = |(item, pc): (Item, u64)| {
        let step = match item {
            Item::Word(w) => Step::Inst(decode(w)),
            Item::Unless(cond, n) => Step::Unless(cond, n),
            Item::Goto(to) | Item::Call(to) => Step::Goto(to),
            Item::GotoIf(cond, to) => Step::GotoIf(cond, to),
            Item::GotoIfZero { rn, nonzero, to } => Step::GotoIfZero { rn, nonzero, to },
            Item::GotoReg(r) => Step::GotoReg(r),
            Item::Service(next) => Step::Service(next),
            Item::Undefined => Step::Undefined,
            Item::Breakpoint => Step::Breakpoint,
            Item::NewCode(next) => Step::NewCode(next),
            Item::Rare(op) => Step::Rare(op),
        };
        (step, pc)
    };
    code.items.into_iter().map(one).collect()
}

/// Reads the instruction at an address, see [`key`](super::op::key). `base` is the start of the window.
///
/// # Safety
/// A fault here is one of the guest, which has jumped to nowhere. The caller guards against it.
pub unsafe fn read(base: u64, at: u64) -> Line {
    let pc = at as u32;
    let place = (base + (pc & !1) as u64) as usize as *const u16;
    if pc & 1 == 0 {
        // SAFETY: as the caller promises.
        return arm::decode(unsafe { place.cast::<u32>().read_unaligned() }, pc);
    }
    // SAFETY: as above.
    let first = unsafe { place.read_unaligned() };
    let second = if thumb::is_long(first) {
        // SAFETY: as above.
        unsafe { place.add(1).read_unaligned() }
    } else {
        0
    };
    thumb::decode(first, second, pc, &mut Then::new((at >> 32) as u8))
}

/// The steps for the instructions from an address on, up to a jump or the end of the page.
///
/// # Safety
/// As for [`read`].
unsafe fn block(base: u64, from: u64, most: usize) -> Block {
    let mut lines = Vec::with_capacity(16.min(most));
    let mut at = from;
    loop {
        // SAFETY: as the caller promises.
        let line = unsafe { read(base, at) };
        lines.push(line);
        at = line.next_key();
        if line.op.ends_block() || lines.len() >= most || at & 0xffe == 0 {
            return steps(expand(&lines, flag::ALL));
        }
    }
}

type Blocks = HashMap<u64, Block, BuildHasherDefault<AddressHasher>>;

#[derive(Default)]
pub struct Interpreter {
    blocks: Blocks,
    /// Blocks of one instruction, for the engine that translates.
    singles: Blocks,
    /// Blocks by the low bits of their address.
    recent: Vec<(u64, *const [(Step, u64)])>,
    generation: u32,
}

const RECENT: usize = 4096;
const NOWHERE: *const [(Step, u64)] = &[] as *const [(Step, u64)];

impl Interpreter {
    /// Runs until something stops the processor, or `budget` blocks have run. `gates` has the addresses of functions of the
    /// host, one for each 8 bytes. Those calls stop with their number, and the program goes on behind them.
    pub fn run(&mut self, cpu: &mut Cpu, changes: &AtomicU32, gates: &Range<u64>, budget: u64) -> Stop {
        if self.recent.is_empty() {
            self.recent = vec![(u64::MAX, NOWHERE); RECENT];
        }
        cpu.x[reg::BASE as usize] = bareapk_os::window::base();
        for _ in 0..budget {
            if cpu.attention != 0 {
                // SAFETY: the field is an aligned word. Another thread may write it at the same time.
                unsafe { AtomicU32::from_ptr(&raw mut cpu.attention) }.store(0, Ordering::Relaxed);
                return Stop::Attention;
            }
            let now = changes.load(Ordering::Acquire);
            if now != self.generation {
                self.generation = now;
                self.recent.fill((u64::MAX, NOWHERE));
                self.blocks.clear();
                self.singles.clear();
            }
            let pc = cpu.pc;
            let inside = (cpu.x[reg::BASE as usize] | pc as u32 as u64).wrapping_sub(gates.start);
            if inside < gates.end - gates.start {
                cpu.pc = cpu.x[14];
                return Stop::Host((inside / 8) as u16);
            }
            let slot = (pc >> 1) as usize % RECENT;
            if self.recent[slot].0 != pc {
                let base = cpu.x[reg::BASE as usize];
                // SAFETY: the caller of this function guards against faults.
                let found = self.blocks.entry(pc).or_insert_with(|| unsafe { block(base, pc, LONGEST) });
                self.recent[slot] = (pc, &**found);
            }
            // SAFETY: blocks live in boxes that only `clear` above frees, and that empties `recent` too.
            if let Some(stop) = run_block(cpu, unsafe { &*self.recent[slot].1 }) {
                return stop;
            }
        }
        Stop::Budget
    }

    /// Runs the instruction at the program counter alone. `None` when nothing stops the processor.
    pub fn step(&mut self, cpu: &mut Cpu, changes: &AtomicU32) -> Option<Stop> {
        let now = changes.load(Ordering::Acquire);
        if now != self.generation {
            self.generation = now;
            self.recent.fill((u64::MAX, NOWHERE));
            self.blocks.clear();
            self.singles.clear();
        }
        let base = cpu.x[reg::BASE as usize];
        // SAFETY: the caller of this function guards against faults.
        let found = self.singles.entry(cpu.pc).or_insert_with(|| unsafe { block(base, cpu.pc, 1) });
        run_block(cpu, found)
    }
}

/// Runs the steps of a block. `None` when the program goes on at the program counter.
fn run_block(cpu: &mut Cpu, block: &[(Step, u64)]) -> Option<Stop> {
    let mut i = 0;
    while let Some((step, pc)) = block.get(i) {
        cpu.pc = *pc;
        i += 1;
        match step {
            Step::Inst(inst) => {
                if let Flow::Stop(s) = execute(cpu, inst) {
                    return Some(s);
                }
            }
            Step::Unless(cond, n) => {
                if !condition(cpu.nzcv, *cond) {
                    i += *n as usize;
                }
            }
            Step::GotoIf(cond, to) => {
                if condition(cpu.nzcv, *cond) {
                    cpu.pc = *to;
                    return None;
                }
            }
            Step::GotoIfZero { rn, nonzero, to } => {
                if (cpu.x[*rn as usize] != 0) == *nonzero {
                    cpu.pc = *to;
                    return None;
                }
            }
            Step::Goto(to) => {
                cpu.pc = *to;
                return None;
            }
            Step::GotoReg(r) => {
                cpu.pc = cpu.x[*r as usize] as u32 as u64;
                return None;
            }
            Step::Service(next) => {
                cpu.pc = *next;
                return Some(Stop::Service);
            }
            Step::NewCode(next) => {
                cpu.pc = *next;
                return Some(Stop::Changed(cpu.x[reg::BASE as usize] | (*next as u32 & !63) as u64));
            }
            Step::Undefined => return Some(Stop::Undefined),
            Step::Breakpoint => return Some(Stop::Break(0)),
            Step::Rare(op) => {
                if !rare::run(cpu, op) {
                    return Some(Stop::Undefined);
                }
            }
        }
    }
    None
}
