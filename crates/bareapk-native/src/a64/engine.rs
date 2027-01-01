//! Runs guest code of one thread: interpreted at first, translated when it runs often.
//!
//! This is for guests of all types that do not run directly. The instructions of the others become some of arm64, see
//! [`front`](crate::front). What differs is how code is read, and how the program calls the host.

use std::cell::UnsafeCell;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
use std::sync::atomic::AtomicU8;
use std::sync::atomic::{AtomicU32, Ordering};

use bareapk_os::fault::{self, Fault};
use parking_lot::RwLock;

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
use super::code::{Code, Options, Target, Targets, host, reason};
use super::cpu::{Cpu, Stop};
use super::interp::Interpreter;
use super::interp::memory::MISALIGNED_ATOMIC;
use super::interp::{Flow, step};
use crate::a32::expand::reg;
use crate::a32::op::Line as Arm32;
use crate::abi::Abi;
use crate::front::interp::{Guest, Interpreter as Expanded};
use crate::functions::Shortcut;
use crate::process::gate;
use crate::user;
use crate::x86::decode::Inst as X86;

/// How code is translated. Only tests want another way than the best one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum How {
    #[default]
    Best,
    /// Keeps the registers of the guest in memory where the host allows both.
    NoRegisters,
    /// As for an x86-64 processor without AVX.
    Old,
}

/// Where the functions of the C library are that the host runs itself. The program looks for them when its C library runs often
/// for the first time, because only that can tell which of several forms it uses.
#[derive(Default)]
pub struct Hosted {
    /// The code of the C library.
    library: RwLock<Range<u64>>,
    /// 0 before the search, 1 when somebody must do it, 2 behind it.
    search: AtomicU32,
    all: RwLock<HashMap<u64, Shortcut>>,
}

impl Hosted {
    /// Notes where the C library is.
    pub fn watch(&self, library: Range<u64>) {
        *self.library.write() = library;
    }

    /// True once, for a place in the C library: the caller must stop, so that its thread can search.
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    fn wants(&self, pc: u64) -> bool {
        self.search.load(Ordering::Relaxed) == 0
            && self.library.read().contains(&pc)
            && self.search.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Relaxed).is_ok()
    }

    /// True for the thread that must search.
    pub fn takes_search(&self) -> bool {
        self.search.load(Ordering::Relaxed) == 1
            && self.search.compare_exchange(1, 2, Ordering::AcqRel, Ordering::Relaxed).is_ok()
    }

    pub fn put(&self, at: u64, f: Shortcut) {
        self.all.write().insert(at, f);
    }

    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    fn at(&self, pc: u64) -> Option<Shortcut> {
        self.all.read().get(&pc).copied()
    }
}

/// What all threads of a process share.
pub struct Shared {
    /// Counts changes of code that was there before.
    changes: AtomicU32,
    /// Addresses of functions of the host, one for each 8 bytes. Nobody needs to look at the code there.
    gates: Range<u64>,
    guest: Abi,
    pub functions: Hosted,
    /// Runs of a block before it is translated.
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    hot: AtomicU8,
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    code: [Code; host::KINDS],
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    loose: parking_lot::RwLock<std::collections::HashSet<u64>>,
}

impl Default for Shared {
    fn default() -> Shared {
        Shared::new(0..0, Abi::Arm64, How::Best)
    }
}

impl Shared {
    /// Calls of addresses in `gates` stop with [`Stop::Host`]. The program goes on behind the call.
    pub fn new(gates: Range<u64>, guest: Abi, how: How) -> Shared {
        let no_registers = how == How::NoRegisters;
        let _ = no_registers;
        Shared {
            changes: AtomicU32::new(0),
            gates,
            guest,
            functions: Hosted::default(),
            #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
            hot: AtomicU8::new(HOT),
            #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
            code: std::array::from_fn(|kind| {
                Code::new(Options { guest, no_registers, default_nan: kind != 0, is_old: how == How::Old })
            }),
            #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
            loose: Default::default(),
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

    /// The host does something else at an address from now on.
    pub fn replace(&self, pc: u64) {
        #[cfg(target_arch = "x86_64")]
        if super::code::is_kept(self.guest) {
            self.changes.fetch_add(1, Ordering::AcqRel);
            return self.code.iter().for_each(|code| code.replace(pc));
        }
        self.invalidate(pc..pc + 1);
    }

    /// Regions that were translated here.
    pub fn translations(&self) -> usize {
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        return self.code.iter().map(Code::translations).sum();
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        0
    }

    /// True when translations of libraries can be kept in files.
    pub fn keeps(&self) -> bool {
        #[cfg(target_arch = "x86_64")]
        return super::code::is_kept(self.guest) && self.translates();
        #[cfg(not(target_arch = "x86_64"))]
        false
    }

    /// The part that keeps translations of libraries in files.
    #[cfg(target_arch = "x86_64")]
    pub fn keeper(&self) -> &Code {
        &self.code[0]
    }

    /// The place in this program for an address of the guest.
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    fn place(&self, pc: u64) -> u64 {
        if self.guest == Abi::Arm32 { user::host((pc as u32 & !1) as u64) } else { pc }
    }

    /// What the interpreter of expanded code needs.
    fn expanded<'a>(&'a self, loose: &'a dyn Fn(u64) -> bool) -> Guest<'a> {
        let base = if self.guest == Abi::Arm32 { bareapk_os::window::base() } else { 0 };
        Guest { base, changes: &self.changes, gates: &self.gates, loose }
    }

    /// An access of the x86 guest at this address needs barriers in the place of its order. See [`Code::loosen`].
    fn is_loose(&self, pc: u64) -> bool {
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        return self.code[0].is_loose(pc);
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        self.loose.read().contains(&pc)
    }

    /// Notes such an access. False when it was known.
    fn loosen(&self, pc: u64) -> bool {
        if self.is_loose(pc) {
            return false;
        }
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        self.code.iter().for_each(|code| code.loosen(pc));
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        self.loose.write().insert(pc);
        self.changes.fetch_add(1, Ordering::AcqRel);
        true
    }

    /// Never translates from now on. For tests, and for the comparison of engines.
    pub fn interpret_only(&self) {
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        for code in &self.code {
            code.turn_off();
        }
    }

    /// Translates all calculations as if they often had no number as their result. For tests.
    pub fn expect_invalid(&self) {
        #[cfg(target_arch = "x86_64")]
        for code in &self.code {
            code.expect_invalid();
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
/// After so many translations, a thread drops the decoded code of its interpreter. Most of it has a translation now, and the
/// rest is decoded again when it runs.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
const FORGET: u32 = 64;

/// What a thread knows about translations. It gives the tables up while it waits for long.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[derive(Default)]
struct Known {
    targets: Option<Box<Targets>>,
    generation: u32,
    /// The table has translations of this kind.
    kind: usize,
    /// How often blocks have run, by their address.
    counters: Vec<u8>,
    /// Regions that this thread has translated.
    made: u32,
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
impl Known {
    fn forget(&mut self) {
        (self.targets, self.counters) = Default::default();
    }
}

/// What a thread can make again, which it gives up while it waits for long.
#[derive(Default)]
struct Spare {
    decoded: UnsafeCell<Parts>,
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    known: UnsafeCell<Known>,
}

#[derive(Default)]
struct Parts {
    interpreter: Interpreter,
    expanded: Expanded,
}

// SAFETY: only the thread of the engine uses the parts, and only at one place at a time. It gives them up inside of a call that
// waits, and no function that runs code of the guest makes such a call.
unsafe impl Send for Spare {}
// SAFETY: as above.
unsafe impl Sync for Spare {}

impl Parts {
    fn forget(&mut self) {
        self.interpreter.forget();
        self.expanded.forget();
    }
}

/// The part of the engine that belongs to one thread.
#[derive(Default)]
pub struct Engine {
    spare: Arc<Spare>,
    /// The vector unit of an x86 guest in the form that signals have, when somebody has asked for it.
    extended: Vec<u8>,
    #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
    mark: super::code::rest::Mark,
}

/// The number of the function of the host at which the program is, if there is one. It goes on behind the call.
fn pass_gate(cpu: &mut Cpu, shared: &Shared) -> Option<Stop> {
    let gates = &shared.gates;
    let at =
        if shared.guest == Abi::Arm32 { cpu.x[reg::BASE as usize] | cpu.pc as u32 as u64 } else { cpu.pc };
    if !gates.contains(&at) {
        return None;
    }
    let inside = at - gates.start;
    match shared.guest {
        // The second instruction of a gate goes back to the program. The interpreter comes to it when it has run the first.
        Abi::Arm64 if !inside.is_multiple_of(8) => return None,
        Abi::Arm64 => cpu.pc = cpu.x[30],
        Abi::Arm32 => cpu.pc = cpu.x[14],
        Abi::X86_64 => {
            let size = Abi::X86_64.stub_size();
            // Nobody has called the first two: a function returns to one, and the linker jumps to the other.
            let number = (inside / size) as u16;
            if !matches!(number, gate::RETURN | gate::START) {
                let sp = &mut cpu.x[crate::abi::x86::RSP];
                // Without a stack, the program faults at address zero.
                (cpu.pc, *sp) = (user::read(*sp).unwrap_or(0), *sp + 8);
            }
            return Some(Stop::Host(number));
        }
    }
    Some(Stop::Host((inside / 8) as u16))
}

/// x86 allows an access at any address, but an access of arm64 that keeps an order must not cross some borders. True when the
/// instruction can run again, without such an access.
fn loosened(cpu: &Cpu, shared: &Shared, stop: Stop) -> bool {
    shared.guest == Abi::X86_64 && stop == Stop::Break(MISALIGNED_ATOMIC) && shared.loosen(cpu.pc)
}

/// What expanded code of 32-bit Arm counts on.
fn prepare_small(cpu: &mut Cpu) {
    cpu.x[reg::BASE as usize] = bareapk_os::window::base();
    cpu.x[..15].iter_mut().for_each(|x| *x &= 0xffff_ffff);
}

/// Runs a part of the interpreter that may fault.
pub(crate) fn guarded<T>(f: impl FnMut() -> T, start: T) -> Result<T, Fault> {
    let (mut f, mut out) = (f, start);
    // SAFETY: the interpreter owns nothing across an access to guest memory.
    unsafe { fault::guard(|| out = f()) }?;
    Ok(out)
}

impl Engine {
    /// Frees what the thread can decode again. Only the thread itself may call it, and only while it waits.
    pub fn spare(&self) -> Box<dyn Fn() + Send> {
        let spare = self.spare.clone();
        Box::new(move || {
            // SAFETY: see `Spare`.
            unsafe { &mut *spare.decoded.get() }.forget();
            // SAFETY: as above.
            #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
            unsafe { &mut *spare.known.get() }.forget();
        })
    }

    /// Translates the code at `pc` at once, without waiting until it has run often. For tests.
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    pub fn heat(&mut self, shared: &Shared, cpu: &Cpu, pc: u64) {
        shared.code[host::kind(cpu)].translate(pc, cpu.tagging, None, |_| true);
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
        match shared.guest {
            Abi::Arm64 => {}
            Abi::Arm32 => prepare_small(cpu),
            Abi::X86_64 => {
                if !self.extended.is_empty() {
                    crate::x86::write_extended(cpu, &self.extended);
                    self.extended.clear();
                }
                crate::x86::enter(cpu);
                let result = self.run_guest(cpu, shared, budget, runnable);
                crate::x86::leave(cpu);
                return result;
            }
        }
        #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
        let was_inside = shared.code[0].users.enter(&mut self.mark);
        let result = self.run_guest(cpu, shared, budget, runnable);
        #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
        shared.code[0].users.leave(&self.mark, was_inside);
        result
    }

    /// Runs one instruction after the other, each for itself, until something stops the processor. This is the slowest way, and
    /// the one that is compared with a real processor. For tests.
    pub fn run_steps(&mut self, cpu: &mut Cpu, shared: &Shared, most: u64) -> Result<Stop, Fault> {
        if shared.guest == Abi::Arm32 {
            prepare_small(cpu);
        }
        for _ in 0..most {
            if let Some(stop) = self.step(cpu, shared)? {
                return Ok(stop);
            }
        }
        Ok(Stop::Budget)
    }

    /// The state of the vector unit of an x86 guest, as `XSAVE` stores it. Changes count when the guest goes on.
    pub fn extended(&mut self, cpu: &Cpu) -> &mut [u8] {
        self.extended = crate::x86::read_extended(cpu);
        &mut self.extended
    }

    fn run_guest(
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
        if let Some(stop) = pass_gate(cpu, shared) {
            return Ok(stop);
        }
        self.interpret(cpu, shared, budget)
    }

    /// Runs up to `budget` blocks without a translation.
    fn interpret(&mut self, cpu: &mut Cpu, shared: &Shared, budget: u64) -> Result<Stop, Fault> {
        // SAFETY: see `Spare`.
        let Parts { interpreter: all, expanded } = unsafe { &mut *self.spare.decoded.get() };
        let loose = |at| shared.is_loose(at);
        let g = shared.expanded(&loose);
        let run = || match shared.guest {
            Abi::Arm64 => all.run(cpu, &shared.changes, budget),
            Abi::Arm32 => expanded.run::<Arm32>(cpu, &g, budget),
            Abi::X86_64 => expanded.run::<X86>(cpu, &g, budget),
        };
        let stop = guarded(run, Stop::Budget)?;
        Ok(if loosened(cpu, shared, stop) { Stop::Budget } else { stop })
    }

    /// Runs the instruction that a translation has left to the interpreter.
    fn step(&mut self, cpu: &mut Cpu, shared: &Shared) -> Result<Option<Stop>, Fault> {
        // SAFETY: see `Spare`.
        let expanded = unsafe { &mut (*self.spare.decoded.get()).expanded };
        let loose = |at| shared.is_loose(at);
        let g = shared.expanded(&loose);
        let run = || match shared.guest {
            Abi::Arm64 => match step(cpu) {
                Flow::Stop(s) => Some(s),
                _ => None,
            },
            Abi::Arm32 => expanded.step::<Arm32>(cpu, &g),
            Abi::X86_64 => expanded.step::<X86>(cpu, &g),
        };
        let stop = guarded(run, None)?;
        Ok(stop.filter(|s| !loosened(cpu, shared, *s)))
    }

    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    fn run_translated(
        &mut self,
        cpu: &mut Cpu,
        shared: &Shared,
        budget: u64,
        runnable: &dyn Fn(u64) -> bool,
    ) -> Result<Stop, Fault> {
        // SAFETY: see `Spare`.
        let known = unsafe { &mut *self.spare.known.get() };
        let targets = known.targets.get_or_insert_with(Targets::new);
        known.counters.resize(COUNTERS, 0);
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
            let now = code.generation();
            if now != known.generation || kind != known.kind {
                (known.generation, known.kind) = (now, kind);
                targets.clear();
            }
            let pc = cpu.pc;
            let mut target = *targets.at(shared.guest, pc);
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
                        if shared.functions.wants(shared.place(pc)) {
                            return Ok(Stop::Attention);
                        }
                        let function = shared.functions.at(pc);
                        entry = guarded(|| code.translate(pc, tagging, function, readable), None)?;
                        known.made += 1;
                        if known.made.is_multiple_of(FORGET) {
                            // SAFETY: see `Spare`.
                            unsafe { &mut *self.spare.decoded.get() }.forget();
                        }
                    }
                }
                let Some(entry) = entry else {
                    match self.interpret(cpu, shared, 1)? {
                        Stop::Budget => continue,
                        other => return Ok(other),
                    }
                };
                target = Target { pc, entry };
                *targets.at(shared.guest, pc) = target;
            }
            let why = match guarded(|| code.enter(cpu, target.entry, targets), reason::LOOKUP) {
                Ok(why) => why,
                Err(f) => {
                    if !code.take_fault() {
                        return Err(f);
                    }
                    #[cfg(target_arch = "x86_64")]
                    if f.kind == fault::Kind::Arithmetic {
                        code.note_invalid(cpu.pc, shared.place(cpu.pc));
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
