//! Runs guest code of one thread: interpreted at first, translated when it runs often.

use std::ops::Range;
use std::sync::atomic::{AtomicU32, Ordering};

use bareapk_os::fault::{self, Fault};

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
use super::code::{Code, Options, Target, Targets, host, reason};
use super::cpu::{Cpu, Stop};
use super::interp::Interpreter;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
use super::interp::{Flow, step};

/// What all threads of a process share.
pub struct Shared {
    /// Counts changes of code that was there before.
    changes: AtomicU32,
    /// Addresses of functions of the host, one for each 8 bytes. Nobody needs to look at the code there.
    gates: Range<u64>,
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    code: [Code; host::KINDS],
}

impl Default for Shared {
    fn default() -> Shared {
        Shared::new(false)
    }
}

impl Shared {
    /// `no_registers` keeps the registers of the guest in memory in translated code, for tests.
    pub fn new(no_registers: bool) -> Shared {
        let _ = no_registers;
        Shared {
            changes: AtomicU32::new(0),
            gates: 0..0,
            #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
            code: std::array::from_fn(|kind| Code::new(Options { no_registers, default_nan: kind != 0 })),
        }
    }

    /// Calls of addresses in this range stop with [`Stop::Host`]. The program goes on behind the call.
    pub fn with_gates(gates: Range<u64>) -> Shared {
        Shared { gates, ..Shared::default() }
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
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    known: Known,
}

/// A call of a function of the host, if the program is at one. It goes on behind the call.
fn pass_gate(cpu: &mut Cpu, gates: &Range<u64>) -> Option<Stop> {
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
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        if shared.translates() {
            return self.run_translated(cpu, shared, budget, runnable);
        }
        let _ = runnable;
        let gates = &shared.gates;
        let interpreter = &mut self.interpreter;
        if let Some(stop) = pass_gate(cpu, gates) {
            return Ok(stop);
        }
        guarded(|| interpreter.run(cpu, &shared.changes, budget), Stop::Budget)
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
            if let Some(stop) = pass_gate(cpu, &shared.gates) {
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
                    if *c >= HOT {
                        *c = 0;
                        // A fault while the code is read is one of the guest: it has jumped to nowhere.
                        let tagging = cpu.tagging;
                        entry = guarded(|| code.translate(pc, tagging, runnable), None)?;
                    }
                }
                let Some(entry) = entry else {
                    let interpreter = &mut self.interpreter;
                    match guarded(|| interpreter.run(cpu, &shared.changes, 1), Stop::Budget)? {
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
                && let Flow::Stop(s) = guarded(|| step(cpu), Flow::Next)?
            {
                return Ok(s);
            }
        }
        Ok(Stop::Budget)
    }
}
