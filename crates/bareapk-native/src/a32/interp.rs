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
    Goto(u32),
    GotoIf(u8, u32),
    GotoIfZero { rn: u8, nonzero: bool, to: u32 },
    GotoReg(u8),
    Service(u32),
    Undefined,
    Breakpoint,
    NewCode(u32),
    Rare(Op),
}

type Block = Box<[(Step, u32)]>;

fn steps(code: Code) -> Block {
    let one = |(item, pc): (Item, u32)| {
        let step = match item {
            Item::Word(w) => Step::Inst(decode(w)),
            Item::Unless(cond, n) => Step::Unless(cond, n),
            Item::Goto(to) => Step::Goto(to),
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

/// Reads the instructions from `pc` on, up to a jump or the end of the page. `base` is the start of the window.
///
/// # Safety
/// The caller guards against a fault. Only `out` is owned meanwhile.
pub unsafe fn read(base: u64, pc: u32, most: usize, out: &mut Vec<Line>) {
    let mut at = pc;
    let mut then = Then::default();
    loop {
        let line = if at & 1 != 0 {
            let place = (base + (at & !1) as u64) as usize as *const u16;
            // SAFETY: a fault here is one of the guest, which has jumped to nowhere.
            let first = unsafe { place.read_unaligned() };
            let second = if thumb::is_long(first) {
                // SAFETY: as above.
                unsafe { place.add(1).read_unaligned() }
            } else {
                0
            };
            thumb::decode(first, second, at, &mut then)
        } else {
            // SAFETY: as above.
            arm::decode(unsafe { ((base + at as u64) as usize as *const u32).read_unaligned() }, at)
        };
        out.push(line);
        at = line.next();
        let over = then.is_over() && (line.op.ends_block() || out.len() >= most || at & 0xffe == 0);
        // A jump under an `IT` is always the last one there.
        if over || line.op.ends_block() {
            return;
        }
    }
}

#[derive(Default)]
pub struct Interpreter {
    blocks: HashMap<u32, Block, BuildHasherDefault<AddressHasher>>,
    /// Blocks by the low bits of their address.
    recent: Vec<(u32, *const [(Step, u32)])>,
    generation: u32,
}

const RECENT: usize = 4096;
const NOWHERE: *const [(Step, u32)] = &[] as *const [(Step, u32)];

impl Interpreter {
    /// Runs until something stops the processor, or `budget` blocks have run. `gates` has the addresses of functions of the
    /// host, one for each 8 bytes. Those calls stop with their number, and the program goes on behind them.
    pub fn run(&mut self, cpu: &mut Cpu, changes: &AtomicU32, gates: &Range<u64>, budget: u64) -> Stop {
        if self.recent.is_empty() {
            self.recent = vec![(u32::MAX, NOWHERE); RECENT];
        }
        cpu.x[reg::BASE as usize] = bareapk_os::window::base();
        'blocks: for _ in 0..budget {
            if cpu.attention != 0 {
                // SAFETY: the field is an aligned word. Another thread may write it at the same time.
                unsafe { AtomicU32::from_ptr(&raw mut cpu.attention) }.store(0, Ordering::Relaxed);
                return Stop::Attention;
            }
            let now = changes.load(Ordering::Acquire);
            if now != self.generation {
                self.generation = now;
                self.recent.fill((u32::MAX, NOWHERE));
                self.blocks.clear();
            }
            let pc = cpu.pc as u32;
            let inside = (cpu.x[reg::BASE as usize] | pc as u64).wrapping_sub(gates.start);
            if inside < gates.end - gates.start {
                cpu.pc = cpu.x[14];
                return Stop::Host((inside / 8) as u16);
            }
            let slot = (pc >> 1) as usize % RECENT;
            if self.recent[slot].0 != pc {
                let base = cpu.x[reg::BASE as usize];
                let block = self.blocks.entry(pc).or_insert_with(|| {
                    let mut lines = Vec::with_capacity(16);
                    // SAFETY: the caller of this function guards against faults.
                    unsafe { read(base, pc, LONGEST, &mut lines) };
                    steps(expand(&lines, flag::ALL))
                });
                self.recent[slot] = (pc, &**block);
            }
            // SAFETY: blocks live in boxes that only `clear` above frees, and that empties `recent` too.
            let block = unsafe { &*self.recent[slot].1 };
            let mut i = 0;
            while let Some((step, pc)) = block.get(i) {
                cpu.pc = *pc as u64;
                i += 1;
                match step {
                    Step::Inst(inst) => {
                        if let Flow::Stop(s) = execute(cpu, inst) {
                            return s;
                        }
                    }
                    Step::Unless(cond, n) => {
                        if !condition(cpu.nzcv, *cond) {
                            i += *n as usize;
                        }
                    }
                    Step::GotoIf(cond, to) => {
                        if condition(cpu.nzcv, *cond) {
                            cpu.pc = *to as u64;
                            continue 'blocks;
                        }
                    }
                    Step::GotoIfZero { rn, nonzero, to } => {
                        if (cpu.x[*rn as usize] != 0) == *nonzero {
                            cpu.pc = *to as u64;
                            continue 'blocks;
                        }
                    }
                    Step::Goto(to) => {
                        cpu.pc = *to as u64;
                        continue 'blocks;
                    }
                    Step::GotoReg(r) => {
                        cpu.pc = cpu.x[*r as usize] as u32 as u64;
                        continue 'blocks;
                    }
                    Step::Service(next) => {
                        cpu.pc = *next as u64;
                        return Stop::Service;
                    }
                    Step::NewCode(next) => {
                        cpu.pc = *next as u64;
                        return Stop::Changed(cpu.x[reg::BASE as usize] | (*next & !63) as u64);
                    }
                    Step::Undefined => return Stop::Undefined,
                    Step::Breakpoint => return Stop::Break(0),
                    Step::Rare(op) => {
                        if !rare::run(cpu, op) {
                            return Stop::Undefined;
                        }
                    }
                }
            }
        }
        Stop::Budget
    }
}
