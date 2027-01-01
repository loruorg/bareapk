//! What a compiler of Java code needs from the runtime.
//!
//! The runtime counts where time goes and asks a [`Compiler`] for machine code. The compiler reads what the code means
//! through a [`Source`], builds on the offsets in [`layout`], and lets rare cases go to the functions in [`helper`]. It
//! hands the result to [`Vm::install`] or [`Vm::install_loop`].
//!
//! Rules for machine code:
//!
//! - A method is a function `(&Env, &Method, arguments...) -> result` with the convention of System V, on Windows too. It has
//!   one argument for each value: `f32` and `f64` for floating point numbers, `i64` for `long`, and `i32` for everything
//!   else. A loop is `(&Env, registers: *mut u32) -> u64` and finishes the activation with these registers.
//! - It has no addresses. All places are offsets from the start of the memory of the runtime, and functions of the runtime
//!   come from a table. So the same code works in each process.
//! - Each function keeps a frame pointer. The [`Unit`] tells which site a return address belongs to.
//! - After an exception a function returns to the landing place of its caller, which [`helper::LAND`] finds in the table of
//!   the call sites. So the way after a call without an exception needs no test. Only a native method that the code calls on
//!   its own returns to the normal place, and the exception is in the environment.
//! - The collector looks for references on the whole stack of machine code, so they may be anywhere there. An address
//!   inside of an object counts too.
//! - A store of a reference must not become visible before the stores to the object behind it.

pub mod ahead;
mod bridge;
pub(crate) mod evict;
pub mod feedback;
pub mod helper;
pub(crate) mod kept;
pub mod layout;
pub(crate) mod listing;
mod lookup;
mod memory;
mod signature;
mod walk;

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::*};

use evict::Links;
pub use feedback::{Path, Probe, Seen};
pub use lookup::{Counted, FieldPlace, Source, TypeFacts, facts, is_exact};
pub use memory::CodeMemory;

use crate::class::{Class, Kind, Method};
use crate::mem::space::{CODE_RUN, CODE_START, LEAVE};
use crate::mem::sys;
use crate::{Env, Vm};

/// Without a compiler, the interpreter looks after so many calls and rounds of loops if there is one.
pub(crate) const PERIOD: i32 = 1 << 12;

/// Turns methods into machine code. Dropping it must end its threads, because the runtime goes away then.
pub trait Compiler: Send + Sync + 'static {
    /// Makes code for a method, or for the rest of one from the loop at `loop_at` on. It can do so later, on a thread of
    /// its own. Each piece of code is asked for once.
    fn request(&self, env: &Env, method: &'static Method, loop_at: Option<u32>);

    /// After this many calls and rounds of loops on a thread, the method that runs is noted.
    fn period(&self) -> i32;

    /// Hears of each note of a method without code, and tells if the method is worth the work now. `heat` is how often it was
    /// noted.
    fn is_worth(&self, method: &Method, heat: u32) -> bool;

    /// Tells if the code of a unit has run long enough to be worth better code. `times` is how often its count was full.
    fn is_enough(&self, unit: &Unit, times: u32) -> bool {
        let _ = (unit, times);
        true
    }

    /// Makes better code for a method, and for the rest of it from the loop at `loop_at` on, out of what a unit has seen.
    fn improve(&self, env: &Env, method: &'static Method, unit: &'static Unit, loop_at: Option<u32>) {
        let _ = (env, method, unit, loop_at);
    }

    /// Methods that wait for their code still run in the interpreter, so more threads may be useful.
    fn remind(&self) {}

    /// True while a thread of the compiler has a wish to fulfil. Such a thread reads classes and methods, and the runtime does
    /// not know it.
    fn is_at_work(&self) -> bool {
        false
    }
}

/// A number of a site with this bit is an index into [`MachineCode::inlined`]. Without it, the number is the position in the
/// code of the method. Cranelift keeps 31 bits of a source position, which carries the site to the machine code.
pub const INLINED: u32 = 1 << 30;

/// A place in a method whose code became part of another one.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Inlined {
    /// [`Method::number`].
    pub method: u32,
    pub pc: u32,
    /// The site of the call.
    pub caller: u32,
}

/// A call in machine code.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CallSite {
    /// Where the code goes on after the call, as a distance from its start.
    pub back: u32,
    pub site: u32,
    /// Where it goes on after an exception, as such a distance. Zero if the function never throws.
    pub landing: u32,
}

/// A direct call of another method. Its place in the code gets the distance when both places are known.
#[derive(Clone, Copy)]
pub struct Link {
    /// Where the instruction is.
    pub at: u32,
    pub target: LinkTarget,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LinkTarget {
    /// The start of the same code.
    Own,
    /// Code at an offset.
    Code(u32),
    /// The code that a method gets in the same file, by [`Method::number`].
    Method(u32),
}

impl Link {
    /// Writes the distance to `target` into code that starts at `start`. Both are offsets.
    pub fn apply(&self, code: &mut [u8], start: u32, target: u32) {
        let at = self.at as usize;
        let from = i64::from(start) + i64::from(self.at);
        let distance = i64::from(target) - from;
        let word = |code: &[u8], at: usize| u32::from_le_bytes(std::array::from_fn(|i| code[at + i]));
        let mut put = |at: usize, word: u32| code[at..at + 4].copy_from_slice(&word.to_le_bytes());
        if cfg!(target_arch = "x86_64") {
            // The operand of `call`. The processor counts from its end.
            put(at, (distance - 4) as u32);
        } else if cfg!(target_arch = "aarch64") {
            debug_assert!((-(1 << 27)..1 << 27).contains(&distance));
            let call = word(code, at);
            code[at..at + 4]
                .copy_from_slice(&(call & !0x3ff_ffff | (distance >> 2) as u32 & 0x3ff_ffff).to_le_bytes());
        } else {
            // `auipc` with the upper 20 bits, then `jalr` with the lower 12, which have a sign.
            let (high, low) = ((distance + 0x800) as u32 & 0xffff_f000, distance as u32 & 0xfff);
            let (first, second) = (word(code, at), word(code, at + 4));
            code[at..at + 4].copy_from_slice(&(first & 0xfff | high).to_le_bytes());
            code[at + 4..at + 8].copy_from_slice(&(second & 0xf_ffff | low << 20).to_le_bytes());
        }
    }
}

/// A place in a unit.
pub(crate) struct Site {
    /// [`Unit::number`].
    pub unit: u32,
    pub site: u32,
}

/// What the runtime knows about the machine code of a method or a loop. All places are offsets in the memory of the runtime,
/// so the same words are right in each process that has the code at the same offset.
#[repr(C)]
pub struct Unit {
    /// [`Method::number`].
    method: u32,
    /// Where the code starts. Zero until it is installed, like the next ones up to `counter`.
    entry: AtomicU32,
    size: AtomicU32,
    /// Tables of [`Inlined`] and of [`CallSite`], the second one sorted.
    inlined: AtomicU32,
    inlined_count: AtomicU32,
    calls: AtomicU32,
    calls_count: AtomicU32,
    /// The table of [`Probe`]s.
    probes: AtomicU32,
    probes_count: AtomicU32,
    /// The word in which the code counts, or zero. See [`feedback`].
    counter: AtomicU32,
    /// [`MachineCode::has_loop`] as a number.
    has_loop: AtomicU32,
    /// In the file of an app, the numbers of the app's classes that the code names, see [`kept`].
    names: AtomicU32,
    names_count: AtomicU32,
    /// The unit of the platform's or the app's file that the method had before, or zero.
    before: u32,
    /// How often the method had code before.
    version: u32,
    /// How often the code had to look for something that was not known when it was made.
    misses: AtomicU32,
}

/// The result of a compilation.
pub struct MachineCode<'a> {
    pub bytes: &'a [u8],
    pub inlined: &'a [Inlined],
    /// Sorted by [`CallSite::back`].
    pub calls: &'a [CallSite],
    pub links: &'a [Link],
    pub probes: &'a [Probe],
    /// Where the code counts, or zero.
    pub counter: u32,
    /// The code has a loop, so it can stay on the stack for as long as the app runs.
    pub has_loop: bool,
    /// [`Vm::code_epoch`] from before the direct calls were chosen.
    pub epoch: u32,
}

/// A method and a position in it.
type Place = (&'static Method, u32);

/// Code that looks up things this often is made again.
const MANY_MISSES: u32 = 2000;

/// A method is not made more often than this, because some things stay unknown.
const MANY_VERSIONS: u32 = 4;

/// `heat` of a method that has been asked for. Counting goes on from here, so the compiler can tell what is urgent.
const ASKED: u32 = 1 << 28;

/// One bit for each of the first runs of the method in the interpreter, the highest first. See [`Vm::marks_runs`].
const RUNS: u32 = 7 << 29;

/// After this many more notes of a method that waits, the compiler hears of it again.
const REMIND: u32 = 64;

impl Unit {
    /// Bytes of machine code.
    pub fn size(&self) -> u32 {
        self.size.load(Relaxed)
    }

    /// Its offset in the memory of the runtime.
    pub fn number(&self, vm: &Vm) -> u32 {
        vm.space().offset_of(self)
    }

    /// The method and position of a site, and the site that called it if the method is a part of another one.
    pub(crate) fn place(&self, base: *mut u8, site: u32) -> (Place, Option<u32>) {
        // SAFETY: a unit has the numbers of methods, and its table lies behind its code as long as the code is there.
        unsafe {
            let method = |number: u32| &*base.add(number as usize).cast::<Method>();
            let index = site & !INLINED;
            if site & INLINED == 0 || index >= self.inlined_count.load(Relaxed) {
                return ((method(self.method), site), None);
            }
            let table = base.add(self.inlined.load(Relaxed) as usize).cast::<Inlined>();
            let i = table.add(index as usize).read();
            ((method(i.method), i.pc), Some(i.caller))
        }
    }

    fn calls(&self, base: *mut u8) -> &'static [CallSite] {
        // SAFETY: the table lies behind the code as long as the code is there.
        unsafe {
            let table = base.add(self.calls.load(Relaxed) as usize).cast::<CallSite>();
            std::slice::from_raw_parts(table, self.calls_count.load(Relaxed) as usize)
        }
    }
}

impl Vm {
    /// Sets what makes machine code. Without it, or on a processor that it does not know, the interpreter runs all.
    /// Only the first one counts.
    pub fn set_compiler(&self, compiler: impl Compiler) -> bool {
        self.compiler.set(Box::new(compiler)).is_ok()
    }

    /// The memory for machine code that this process makes.
    pub fn code_memory(&self) -> &Arc<CodeMemory> {
        &self.code_memory
    }

    pub(crate) fn unit_at(&self, number: u32) -> Option<&'static Unit> {
        // SAFETY: the callers pass zero or the number of a unit, and units live as long as the runtime.
        (number != 0).then(|| unsafe { &*self.space().at(number).cast::<Unit>() })
    }

    /// A description of code that will exist soon. The code itself has its number, see [`layout::FRAME_SITE`].
    pub fn new_unit(&self, method: &'static Method) -> &'static Unit {
        let old = self.unit_at(method.unit.load(Acquire));
        let version = old.map_or(0, |u| u.version + 1);
        let is_from_file = |u: &&Unit| u.entry.load(Relaxed) < CODE_RUN;
        let before = old.map_or(0, |u| if is_from_file(&u) { u.number(self) } else { u.before });
        let zero = || AtomicU32::new(0);
        let unit = Unit {
            method: method.id,
            entry: zero(),
            size: zero(),
            inlined: zero(),
            inlined_count: zero(),
            calls: zero(),
            calls_count: zero(),
            probes: zero(),
            probes_count: zero(),
            counter: zero(),
            has_loop: zero(),
            names: zero(),
            names_count: zero(),
            before,
            version,
            misses: zero(),
        };
        &self.keep_all(vec![unit])[0]
    }

    fn place_code(&self, unit: &Unit, code: &MachineCode, known: &mut Links) -> std::io::Result<()> {
        let mut bytes = code.bytes.to_vec();
        bytes.resize(bytes.len().next_multiple_of(align_of::<Inlined>()), 0);
        let inlined = bytes.len() as u32;
        for i in code.inlined {
            [i.method, i.pc, i.caller].iter().for_each(|w| bytes.extend(w.to_ne_bytes()));
        }
        let calls = bytes.len() as u32;
        for c in code.calls {
            [c.back, c.site, c.landing].iter().for_each(|w| bytes.extend(w.to_ne_bytes()));
        }
        let probes = bytes.len() as u32;
        for p in code.probes {
            [p.site, p.cells].iter().for_each(|w| bytes.extend(w.to_ne_bytes()));
        }
        let len = bytes.len();
        let place = |entry: u32| {
            for link in code.links {
                let target = match link.target {
                    LinkTarget::Own => entry,
                    LinkTarget::Code(at) => at,
                    LinkTarget::Method(number) => self.method_at(number).compiled.load(Acquire),
                };
                link.apply(&mut bytes, entry, target);
                if target > LEAVE && target != entry {
                    known.entry(target).or_default().push(entry + link.at);
                }
            }
            bytes
        };
        let entry = self.code_memory.add_with(len, place)?;
        for (field, value) in [
            (&unit.size, code.bytes.len() as u32),
            (&unit.inlined, entry + inlined),
            (&unit.inlined_count, code.inlined.len() as u32),
            (&unit.calls, entry + calls),
            (&unit.calls_count, code.calls.len() as u32),
            (&unit.probes, entry + probes),
            (&unit.probes_count, code.probes.len() as u32),
            (&unit.counter, code.counter),
            (&unit.has_loop, code.has_loop.into()),
            (&unit.entry, entry),
        ] {
            field.store(value, Relaxed);
        }
        self.units.write().unwrap_or_else(|e| e.into_inner()).insert(entry, unit.number(self));
        self.check_code_limit();
        Ok(())
    }

    /// Lets all threads use the machine code of a method from their next call on.
    pub fn install(&self, unit: &'static Unit, code: &MachineCode) -> std::io::Result<()> {
        let mut links = self.links_for(code)?;
        self.place_code(unit, code, &mut links)?;
        self.list_code(unit, "");
        let method = self.method_at(unit.method);
        let old = self.unit_at(method.unit.load(Acquire));
        self.enter(method, unit);
        old.into_iter().for_each(|u| self.pass_on(u));
        Ok(())
    }

    pub(crate) fn enter(&self, method: &Method, unit: &Unit) {
        method.unit.store(unit.number(self), Release);
        if self.debug.is_on() {
            // The method uses it when the debugger is gone.
            return;
        }
        method.has_loop.store(unit.has_loop.load(Relaxed) != 0, Relaxed);
        method.compiled.store(unit.entry.load(Relaxed), Release);
        method.kind.store(Kind::Compiled as u8, Release);
    }

    /// Lets activations that are in the loop at `pc` go on in machine code.
    pub fn install_loop(&self, pc: u32, unit: &'static Unit, code: &MachineCode) -> std::io::Result<()> {
        let mut links = self.links_for(code)?;
        self.place_code(unit, code, &mut links)?;
        self.list_code(unit, " (loop)");
        self.loops.lock().unwrap_or_else(|e| e.into_inner()).insert((unit.method, pc), Some(unit));
        Ok(())
    }

    pub(crate) fn method_at(&self, number: u32) -> &'static Method {
        // SAFETY: the callers pass the number of a method, and methods live as long as the runtime.
        unsafe { &*self.space().at(number).cast::<Method>() }
    }

    /// The method of `StringFactory` that does the work of a constructor of `String`, if it can be called.
    pub fn string_factory(&self, init: &Method) -> Option<&'static Method> {
        self.known().string_factory.is_initialized().then(|| self.factory_of(init)).flatten()
    }

    /// Where a `java.lang.ref.Reference` has its object, in bytes from its start.
    pub fn referent_offset(&self) -> u32 {
        self.known().referent
    }

    /// Where a `java.lang.AbstractStringBuilder` has its array of bytes, the kind of its characters, and their number.
    pub fn builder_offsets(&self) -> [u32; 3] {
        let known = self.known();
        [known.builder_value, known.builder_coder, known.builder_count]
    }

    /// Where a `java.lang.Class` has the field `methods`, whose memory has nothing. `Unsafe.getLong` knows its value.
    pub fn class_methods_offset(&self) -> u32 {
        self.known().class_methods
    }

    /// The number of `java.lang.Object`.
    pub fn object_class(&self) -> u32 {
        self.known().object.id
    }
}

impl Env {
    /// Machine code of a method, called with the arguments in memory.
    #[inline(always)]
    pub(crate) fn run_compiled(&self, m: &'static Method, words: *const u32) -> u64 {
        // The code has places on the stack that it does not write on each path. Earlier code has left references there, and the
        // collector would keep what they point to. That only matters for a call that stays.
        if m.has_loop.load(Relaxed) {
            sys::clear_for_code();
        }
        // SAFETY: the kind of the method says that it has machine code. The words are the arguments that it takes.
        unsafe { bridge::call(self, m, words, self.at(m.compiled.load(Acquire))) }
    }

    /// Goes on in machine code with an activation of the interpreter. When it comes back, the activation is over. Its frame is
    /// the youngest of the interpreter, but no longer in the list of records.
    pub(crate) fn run_loop(&self, frame: *mut crate::interp::frame::Frame, code: &'static Unit) -> u64 {
        // The machine code stands for the activation from now on. Its registers are read before anything else happens.
        // SAFETY: the compiler made the code for this method and position, and the registers follow the frame.
        unsafe {
            self.frame.set((*frame).prev);
            let entry = self.at(code.entry.load(Relaxed));
            // As in `run_compiled`.
            sys::clear_dead_stack();
            bridge::enter_loop(self, crate::interp::frame::Frame::regs(frame), entry)
        }
    }

    fn compiler(&self) -> Option<&dyn Compiler> {
        let compiler = self.vm().compiler.get().map(|c| &**c);
        self.fuel.set(compiler.map_or(PERIOD, |c| c.period()));
        compiler
    }

    /// Notes a method that is about to run. The interpreter calls this now and then.
    #[cold]
    #[inline(never)]
    pub(crate) fn note_call(&self, m: &'static Method) {
        if self.vm().debug.is_on() {
            return self.note_call_for_debugger(m);
        }
        let Some(compiler) = self.compiler() else { return };
        if self.vm().has_too_much_code() {
            self.collect_new_garbage();
        }
        let heat = m.counter().fetch_add(1, Relaxed) & !RUNS;
        // Only one thread sees the number that starts the work.
        if heat < ASKED {
            // Threads can count at the same time, so only one of them sees the mark that it sets itself.
            if compiler.is_worth(m, heat + 1) && m.counter().fetch_or(ASKED, Relaxed) & !RUNS < ASKED {
                compiler.request(self, m, None);
            }
        } else if heat.is_multiple_of(REMIND) {
            compiler.remind();
        }
    }

    /// Notes a method that goes back to `pc`. If there is machine code for the rest of it, the result says so.
    #[cold]
    #[inline(never)]
    pub(crate) fn note_loop(&self, m: &'static Method, pc: u32) -> Option<&'static Unit> {
        if self.vm().debug.is_on() {
            self.fuel.set(1);
            return None;
        }
        self.note_call(m);
        let compiler = self.vm().compiler.get()?;
        let find = || self.vm().loops.lock().unwrap_or_else(|e| e.into_inner()).get(&(m.id, pc)).copied();
        if let Some(known) = find() {
            return known;
        }
        // The code of the whole method comes first. Who is still in the loop after that needs a way in.
        if m.kind() != Kind::Compiled as u8 {
            return None;
        }
        let first =
            self.vm().loops.lock().unwrap_or_else(|e| e.into_inner()).insert((m.id, pc), None).is_none();
        if first {
            compiler.request(self, m, Some(pc));
        }
        find().flatten()
    }

    /// How often a unit had to look for something before now.
    fn count_miss(&self, unit: &Unit) -> u32 {
        let number = unit.number(self.vm());
        if !(CODE_START..CODE_RUN).contains(&number) {
            return unit.misses.fetch_add(1, Relaxed);
        }
        // The file is the same for all sessions, so each one counts at a place of its own.
        let mut all = self.vm().ahead_misses.lock().unwrap_or_else(|e| e.into_inner());
        let count = all.entry(number).or_insert(0);
        *count += 1;
        *count - 1
    }

    /// Machine code had to look for something that it does not know. Often enough, and it is made again.
    pub(crate) fn note_miss(&self) {
        if let Some((unit, _)) = self.calling_unit()
            && self.count_miss(unit) == MANY_MISSES
            && unit.version < MANY_VERSIONS
            && let Some(compiler) = self.vm().compiler.get()
        {
            compiler.request(self, self.vm().method_at(unit.method), None);
        }
    }

    /// The class that starts at an offset in the memory of the runtime.
    pub(crate) fn class_by_id(&self, id: u32) -> &'static Class {
        // SAFETY: the callers pass the number of a class, which is where it lies.
        unsafe { &*self.at(id).cast::<Class>() }
    }
}
