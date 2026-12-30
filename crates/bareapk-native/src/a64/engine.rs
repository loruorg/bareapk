//! Runs guest code of one thread: interpreted at first, translated when it runs often.
//!
//! This is for arm64 guests and for those of 32-bit Arm, whose instructions become some of arm64. What differs is how code is
//! read, and that addresses of the latter are distances in the window.

use std::ops::Range;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
use std::sync::atomic::AtomicU8;
use std::sync::atomic::{AtomicU32, Ordering};

use bareapk_os::fault::{self, Fault};

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
use super::code::{Code, Options, Target, Targets, host, reason};
use super::cpu::{Cpu, Stop};
use super::interp::Interpreter;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
use super::interp::{Flow, step};
use crate::a32::expand::reg;
use crate::a32::interp::Interpreter as Small;

/// What all threads of a process share.
pub struct Shared {
    /// Counts changes of code that was there before.
    changes: AtomicU32,
    /// Addresses of functions of the host, one for each 8 bytes. Nobody needs to look at the code there.
    gates: Range<u64>,
    /// The guest is one of 32-bit Arm.
    is_small: bool,
    /// Runs of a block before it is translated.
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    hot: AtomicU8,
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    code: [Code; host::KINDS],
}

impl Default for Shared {
    fn default() -> Shared {
        Shared::new(0..0, false, false)
    }
}

impl Shared {
    /// Calls of addresses in `gates` stop with [`Stop::Host`]. The program goes on behind the call. `is_small` is for guests of
    /// 32-bit Arm. `no_registers` keeps the registers of the guest in memory in translated code, for tests.
    pub fn new(gates: Range<u64>, is_small: bool, no_registers: bool) -> Shared {
        let _ = no_registers;
        Shared {
            changes: AtomicU32::new(0),
            gates,
            is_small,
            #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
            hot: AtomicU8::new(HOT),
            #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
            code: std::array::from_fn(|kind| {
                Code::new(Options { is_small, no_registers, default_nan: kind != 0 })
            }),
        }
    }

    /// Guest code in a range has changed or is gone.
    pub fn invalidate(&self, range: Range<u64>) {
        self.changes.fetch_add(1, Ordering::AcqRel);
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        for code in &self.code {
            code.invalidate(range.clone());
        }
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        let _ = range;
    }

    /// Never translates from now on. For tests, and for the comparison of engines.
    pub fn interpret_only(&self) {
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        for code in &self.code {
            code.turn_off();
        }
    }

    /// Translates everything before it runs. For tests.
    pub fn translate_all(&self) {
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        self.hot.store(1, Ordering::Relaxed);
    }

    /// True when code that runs often is translated.
    pub fn translates(&self) -> bool {
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        return self.code[0].is_on();
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        false
    }
}

/// Runs of a block before it is translated.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
const HOT: u8 = 20;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
const COUNTERS: usize = 1 << 13;

/// What a thread knows about translations.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
struct Known {
    targets: Box<Targets>,
    generation: u32,
    /// The table has translations of this kind.
    kind: usize,
    /// How often blocks have run, by their address.
    counters: Vec<u8>,
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
impl Default for Known {
    fn default() -> Known {
        Known { targets: Targets::new(), generation: 0, kind: 0, counters: vec![0; COUNTERS] }
    }
}

/// The part of the engine that belongs to one thread.
#[derive(Default)]
pub struct Engine {
    interpreter: Interpreter,
    small: Small,
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    known: Known,
}

/// A call of a function of the host, if the program is at one. It goes on behind the call.
fn pass_gate(cpu: &mut Cpu, shared: &Shared) -> Option<Stop> {
    let gates = &shared.gates;
    if shared.is_small {
        let at = cpu.x[reg::BASE as usize] | cpu.pc as u32 as u64;
        let number = gates.contains(&at).then(|| (at - gates.start) / 8)?;
        cpu.pc = cpu.x[14];
        return Some(Stop::Host(number as u16));
    }
    let inside = cpu.pc.wrapping_sub(gates.start);
    // The second instruction of a gate goes back to the program. The interpreter comes to it when it has run the first.
    if !gates.contains(&cpu.pc) || !inside.is_multiple_of(8) {
        return None;
    }
    cpu.pc = cpu.x[30];
    Some(Stop::Host((inside / 8) as u16))
}

/// Runs a part of the interpreter that may fault.
pub(crate) fn guarded<T>(f: impl FnMut() -> T, start: T) -> Result<T, Fault> {
    let (mut f, mut out) = (f, start);
    // SAFETY: the interpreter owns nothing across an access to guest memory.
    unsafe { fault::guard(|| out = f()) }?;
    Ok(out)
}

impl Engine {
    /// Translates the code at `pc` at once, without waiting until it has run often. For tests.
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    pub fn heat(&mut self, shared: &Shared, cpu: &Cpu, pc: u64) {
        shared.code[host::kind(cpu)].translate(pc, cpu.tagging, |_| true);
    }

    /// Runs until something stops the processor, or until about `budget` blocks were interpreted. `runnable` tells whether an
    /// address lies in memory with code.
    pub fn run(
        &mut self,
        cpu: &mut Cpu,
        shared: &Shared,
        budget: u64,
        runnable: &dyn Fn(u64) -> bool,
    ) -> Result<Stop, Fault> {
        if shared.is_small {
            cpu.x[reg::BASE as usize] = bareapk_os::window::base();
            // Expanded code counts on this.
            cpu.x[..15].iter_mut().for_each(|x| *x &= 0xffff_ffff);
        }
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        if shared.translates() {
            return self.run_translated(cpu, shared, budget, runnable);
        }
        let _ = runnable;
        if let Some(stop) = pass_gate(cpu, shared) {
            return Ok(stop);
        }
        self.interpret(cpu, shared, budget)
    }

    /// Runs up to `budget` blocks without a translation.
    fn interpret(&mut self, cpu: &mut Cpu, shared: &Shared, budget: u64) -> Result<Stop, Fault> {
        let (all, small) = (&mut self.interpreter, &mut self.small);
        let run = || match shared.is_small {
            true => small.run(cpu, &shared.changes, &shared.gates, budget),
            false => all.run(cpu, &shared.changes, budget),
        };
        guarded(run, Stop::Budget)
    }

    /// Runs the instruction that a translation has left to the interpreter.
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    fn step(&mut self, cpu: &mut Cpu, shared: &Shared) -> Result<Option<Stop>, Fault> {
        let small = &mut self.small;
        let run = || match shared.is_small {
            true => small.step(cpu, &shared.changes),
            false => match step(cpu) {
                Flow::Stop(s) => Some(s),
                _ => None,
            },
        };
        guarded(run, None)
    }

    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    fn run_translated(
        &mut self,
        cpu: &mut Cpu,
        shared: &Shared,
        budget: u64,
        runnable: &dyn Fn(u64) -> bool,
    ) -> Result<Stop, Fault> {
        let mut left = budget;
        while left > 0 {
            left -= 1;
            // SAFETY: the field is an aligned word that other threads set.
            let attention = unsafe { AtomicU32::from_ptr(&raw mut cpu.attention) };
            if attention.load(Ordering::Relaxed) != 0 {
                attention.store(0, Ordering::Relaxed);
                return Ok(Stop::Attention);
            }
            if let Some(stop) = pass_gate(cpu, shared) {
                return Ok(stop);
            }
            let kind = host::kind(cpu);
            let code = &shared.code[kind];
            let known = &mut self.known;
            let now = code.generation();
            if now != known.generation || kind != known.kind {
                (known.generation, known.kind) = (now, kind);
                known.targets.clear();
            }
            let pc = cpu.pc;
            let mut target = *known.targets.at(pc);
            if target.pc != pc {
                let mut entry = code.find(pc);
                if entry.is_none() {
                    let c = &mut known.counters[(pc >> 2) as usize % COUNTERS];
                    *c = c.saturating_add(1);
                    if *c >= shared.hot.load(Ordering::Relaxed) {
                        *c = 0;
                        // A fault while the code is read is one of the guest: it has jumped to nowhere.
                        let tagging = cpu.tagging;
                        let readable = |at: u64| !shared.gates.contains(&at) && runnable(at);
                        entry = guarded(|| code.translate(pc, tagging, readable), None)?;
                    }
                }
                let Some(entry) = entry else {
                    match self.interpret(cpu, shared, 1)? {
                        Stop::Budget => continue,
                        other => return Ok(other),
                    }
                };
                target = Target { pc, entry };
                *known.targets.at(pc) = target;
            }
            let why = match guarded(|| code.enter(cpu, target.entry, &known.targets), reason::LOOKUP) {
                Ok(why) => why,
                Err(f) => {
                    if !code.take_fault() {
                        return Err(f);
                    }
                    // The state is that before the instruction. The interpreter does it with all its rules, or faults in the
                    // right way.
                    reason::INTERPRET
                }
            };
            if why == reason::INTERPRET
                && let Some(s) = self.step(cpu, shared)?
            {
                return Ok(s);
            }
        }
        Ok(Stop::Budget)
    }
}
