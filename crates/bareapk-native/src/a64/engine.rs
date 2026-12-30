//! Runs guest code of one thread: interpreted at first, translated when it runs often.

use std::sync::atomic::{AtomicU32, Ordering};

use bareapk_os::fault::{self, Fault};

#[cfg(target_arch = "x86_64")]
use super::cpu::FPCR_DN;
use super::cpu::{Cpu, Stop};
use super::interp::Interpreter;
#[cfg(target_arch = "x86_64")]
use super::interp::{Flow, step};

/// What all threads of a process share.
pub struct Shared {
    /// Counts changes of code that was there before.
    changes: AtomicU32,
    #[cfg(target_arch = "x86_64")]
    pub code: super::x64::run::Code,
    /// For threads that want the default NaN as the only result.
    #[cfg(target_arch = "x86_64")]
    default_nan: super::x64::run::Code,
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
            #[cfg(target_arch = "x86_64")]
            code: super::x64::run::Code::new(false, no_registers),
            #[cfg(target_arch = "x86_64")]
            default_nan: super::x64::run::Code::new(true, no_registers),
        }
    }
}

impl Shared {
    /// Guest code in a range has changed or is gone.
    pub fn invalidate(&self, range: std::ops::Range<u64>) {
        self.changes.fetch_add(1, Ordering::AcqRel);
        #[cfg(target_arch = "x86_64")]
        {
            self.default_nan.invalidate(range.clone());
            self.code.invalidate(range);
        }
        #[cfg(not(target_arch = "x86_64"))]
        let _ = range;
    }

    /// Never translates from now on. For tests, and for the comparison of engines.
    pub fn interpret_only(&self) {
        #[cfg(target_arch = "x86_64")]
        {
            self.default_nan.turn_off();
            self.code.turn_off();
        }
    }
}

/// Runs of a block before it is translated.
#[cfg(target_arch = "x86_64")]
const HOT: u8 = 20;
#[cfg(target_arch = "x86_64")]
const COUNTERS: usize = 1 << 13;

/// The part of the engine that belongs to one thread.
pub struct Engine {
    interpreter: Interpreter,
    #[cfg(target_arch = "x86_64")]
    targets: super::x64::run::Targets,
    #[cfg(target_arch = "x86_64")]
    generation: u32,
    /// The table has translations for the default NaN.
    #[cfg(target_arch = "x86_64")]
    default_nan: bool,
    /// How often blocks have run, by their address.
    #[cfg(target_arch = "x86_64")]
    counters: Vec<u8>,
}

impl Default for Engine {
    fn default() -> Engine {
        Engine {
            interpreter: Interpreter::default(),
            #[cfg(target_arch = "x86_64")]
            targets: super::x64::run::new_targets(),
            #[cfg(target_arch = "x86_64")]
            generation: 0,
            #[cfg(target_arch = "x86_64")]
            default_nan: false,
            #[cfg(target_arch = "x86_64")]
            counters: vec![0; COUNTERS],
        }
    }
}

/// Runs a part of the interpreter that may fault.
fn guarded<T>(f: impl FnMut() -> T, start: T) -> Result<T, Fault> {
    let (mut f, mut out) = (f, start);
    // SAFETY: the interpreter owns nothing across an access to guest memory.
    unsafe { fault::guard(|| out = f()) }?;
    Ok(out)
}

impl Engine {
    /// Translates the code at `pc` at once, without waiting until it has run often. For tests.
    #[cfg(target_arch = "x86_64")]
    pub fn heat(&mut self, shared: &Shared, cpu: &Cpu, pc: u64) {
        let code = if cpu.fpcr & FPCR_DN != 0 { &shared.default_nan } else { &shared.code };
        code.translate(pc, cpu.tagging, |_| true);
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
        #[cfg(target_arch = "x86_64")]
        if shared.code.is_on() {
            return self.run_translated(cpu, shared, budget, runnable);
        }
        let _ = runnable;
        let interpreter = &mut self.interpreter;
        guarded(|| interpreter.run(cpu, &shared.changes, budget), Stop::Budget)
    }

    #[cfg(target_arch = "x86_64")]
    fn run_translated(
        &mut self,
        cpu: &mut Cpu,
        shared: &Shared,
        budget: u64,
        runnable: &dyn Fn(u64) -> bool,
    ) -> Result<Stop, Fault> {
        use super::x64::reason;
        use super::x64::run::{EMPTY, Target, slot};
        let mut left = budget;
        while left > 0 {
            left -= 1;
            // SAFETY: the field is an aligned word that other threads set.
            let attention = unsafe { AtomicU32::from_ptr(&raw mut cpu.attention) };
            if attention.load(Ordering::Relaxed) != 0 {
                attention.store(0, Ordering::Relaxed);
                return Ok(Stop::Attention);
            }
            // Only the interpreter changes FPCR, so the kind of code cannot change inside of a translation.
            let default_nan = cpu.fpcr & FPCR_DN != 0;
            let code = if default_nan { &shared.default_nan } else { &shared.code };
            let now = code.generation();
            if now != self.generation || default_nan != self.default_nan {
                (self.generation, self.default_nan) = (now, default_nan);
                self.targets.fill(EMPTY);
            }
            let pc = cpu.pc;
            let t = &mut self.targets[slot(pc)];
            if t.pc != pc {
                let mut entry = code.find(pc);
                if entry.is_none() {
                    let c = &mut self.counters[(pc >> 2) as usize % COUNTERS];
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
                *t = Target { pc, entry };
            }
            let (entry, targets) = (t.entry, &self.targets);
            let why = match guarded(|| code.enter(cpu, entry, targets), reason::LOOKUP) {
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
            match why {
                reason::INTERPRET => {
                    if let Flow::Stop(s) = guarded(|| step(cpu), Flow::Next)? {
                        return Ok(s);
                    }
                }
                reason::ATTENTION => {}
                // The jump gets its connection when the target is translated.
                _ => {}
            }
        }
        Ok(Stop::Budget)
    }
}
