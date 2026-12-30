//! What a compiler of Java code needs from the runtime.
//!
//! The runtime counts where time goes and asks a [`Compiler`] for machine code. The compiler reads what the code means
//! through a [`Source`], builds on the offsets in [`layout`], and lets rare cases go to the functions in [`helper`]. It
//! hands the result to [`Vm::install`] or [`Vm::install_loop`].
//!
//! Rules for machine code:
//!
//! - A method is `extern "C" fn(&Env, &Method, arguments...) -> result`, with one argument for each value: `f32` and `f64`
//!   for floating point numbers, `i64` for `long`, and `i32` for everything else. A loop is
//!   `extern "C" fn(&Env, *mut Frame) -> u64` and finishes the activation whose registers it finds behind the frame.
//! - It links a frame into the list of the thread before it calls anything, and takes it out before it returns.
//! - After each call it looks for an exception in the environment. With one, the result means nothing.
//! - The collector looks for references on the whole stack of machine code, so they may be anywhere there. An address
//!   inside of an object counts too.
//! - A store of a reference must not become visible before the stores to the object behind it.

pub mod helper;
pub mod layout;
mod lookup;
mod memory;

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::*};

pub use lookup::{FieldPlace, Source, TypeFacts, facts, is_exact};
pub use memory::CodeMemory;

use crate::class::{Class, Kind, Method};
use crate::{Env, Vm};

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

    /// Methods that wait for their code still run in the interpreter, so more threads may be useful.
    fn remind(&self) {}
}

/// A number of a site with this bit is an index into [`MachineCode::inlined`]. Without it, the number is the position in the
/// code of the method.
pub const INLINED: u32 = 1 << 31;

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

/// What the runtime knows about the machine code of a method or a loop. All places are offsets in the memory of the runtime,
/// so the same words are right in each process that has the code at the same offset.
#[repr(C)]
pub struct Unit {
    /// [`Method::number`].
    method: u32,
    /// Where the code starts. Zero until it is installed, like the next three.
    entry: AtomicU32,
    /// The way into the code of a method with the arguments in memory:
    /// `extern "C" fn(&Env, &Method, words: *const u32, entry: usize) -> u64`. Loops have none.
    enter: AtomicU32,
    inlined: AtomicU32,
    inlined_count: AtomicU32,
    /// How often the method had code before.
    version: u32,
    /// How often the code had to look for something that was not known when it was made.
    misses: AtomicU32,
}

/// The result of a compilation.
pub struct MachineCode<'a> {
    pub bytes: &'a [u8],
    /// The offset of the way in, see [`Unit`]. Zero for loops.
    pub enter: u32,
    pub inlined: &'a [Inlined],
}

/// A method and a position in it.
type Place = (&'static Method, u32);

/// Code that looks up things this often is made again.
const MANY_MISSES: u32 = 2000;

/// A method is not made more often than this, because some things stay unknown.
const MANY_VERSIONS: u32 = 4;

/// `heat` of a method that has been asked for. Counting goes on from here, so the compiler can tell what is urgent.
const ASKED: u32 = 1 << 30;

/// After this many more notes of a method that waits, the compiler hears of it again.
const REMIND: u32 = 64;

type Enter = extern "C" fn(&Env, &Method, *const u32, usize) -> u64;
type EnterLoop = extern "C" fn(&Env, *mut crate::interp::frame::Frame) -> u64;

impl Unit {
    /// The number for [`layout::FRAME_CODE`].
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

    fn unit_at(&self, number: u32) -> Option<&'static Unit> {
        // SAFETY: the callers pass zero or the number of a unit, and units live as long as the runtime.
        (number != 0).then(|| unsafe { &*self.space().at(number).cast::<Unit>() })
    }

    /// A description of code that will exist soon. The code itself has its number, see [`layout::FRAME_CODE`].
    pub fn new_unit(&self, method: &'static Method) -> &'static Unit {
        let version = self.unit_at(method.unit.load(Acquire)).map_or(0, |u| u.version + 1);
        let zero = || AtomicU32::new(0);
        let unit = Unit {
            method: method.id,
            entry: zero(),
            enter: zero(),
            inlined: zero(),
            inlined_count: zero(),
            version,
            misses: zero(),
        };
        &self.keep_all(vec![unit])[0]
    }

    fn place_code(&self, unit: &Unit, code: &MachineCode) -> std::io::Result<u32> {
        let mut bytes = code.bytes.to_vec();
        bytes.resize(bytes.len().next_multiple_of(align_of::<Inlined>()), 0);
        let table = bytes.len() as u32;
        for i in code.inlined {
            [i.method, i.pc, i.caller].iter().for_each(|w| bytes.extend(w.to_ne_bytes()));
        }
        let entry = self.code_memory.add(&bytes)?;
        unit.enter.store(code.enter, Relaxed);
        unit.inlined.store(entry + table, Relaxed);
        unit.inlined_count.store(code.inlined.len() as u32, Relaxed);
        unit.entry.store(entry, Relaxed);
        Ok(entry)
    }

    /// Lets all threads use the machine code of a method from their next call on.
    pub fn install(&self, unit: &'static Unit, code: &MachineCode) -> std::io::Result<()> {
        let entry = self.place_code(unit, code)?;
        let method = self.method_at(unit.method);
        method.unit.store(unit.number(self), Release);
        method.compiled.store(entry, Release);
        method.kind.store(Kind::Compiled as u8, Release);
        Ok(())
    }

    /// Lets activations that are in the loop at `pc` go on in machine code.
    pub fn install_loop(&self, pc: u32, unit: &'static Unit, code: &MachineCode) -> std::io::Result<()> {
        self.place_code(unit, code)?;
        self.loops.lock().unwrap_or_else(|e| e.into_inner()).insert((unit.method, pc), Some(unit));
        Ok(())
    }

    fn method_at(&self, number: u32) -> &'static Method {
        // SAFETY: the callers pass the number of a method, and methods live as long as the runtime.
        unsafe { &*self.space().at(number).cast::<Method>() }
    }

    /// The method of `StringFactory` that does the work of a constructor of `String`, if it can be called.
    pub fn string_factory(&self, init: &Method) -> Option<&'static Method> {
        self.known().string_factory.is_initialized().then(|| self.factory_of(init)).flatten()
    }

    /// The number of `java.lang.Object`.
    pub fn object_class(&self) -> u32 {
        self.known().object.id
    }

    /// The address of the table that has a bit for the start of each object.
    pub fn starts(&self) -> usize {
        self.heap().starts.address()
    }
}

impl Env {
    /// Machine code of a method, called with the arguments in memory.
    #[inline(always)]
    pub(crate) fn run_compiled(&self, m: &'static Method, words: *const u32) -> u64 {
        // SAFETY: the kind of the method says that both pointers are set. The words are the arguments that it takes.
        unsafe {
            let unit = &*self.at(m.unit.load(Acquire)).cast::<Unit>();
            let enter = self.at(unit.enter.load(Relaxed));
            let enter: Enter = std::mem::transmute::<*mut u8, Enter>(enter);
            enter(self, m, words, self.at(unit.entry.load(Relaxed)) as usize)
        }
    }

    /// Goes on in machine code with an activation of the interpreter. When it comes back, the activation is over, but still
    /// linked.
    pub(crate) fn run_loop(&self, frame: *mut crate::interp::frame::Frame, code: &'static Unit) -> u64 {
        // SAFETY: the compiler made the code for this method and position, and the registers follow the frame.
        unsafe {
            let enter: EnterLoop =
                std::mem::transmute::<*mut u8, EnterLoop>(self.at(code.entry.load(Relaxed)));
            enter(self, frame)
        }
    }

    fn compiler(&self) -> Option<&dyn Compiler> {
        let compiler = self.vm().compiler.get().map(|c| &**c);
        // Without a compiler, look now and then if there is one.
        self.fuel.set(compiler.map_or(1 << 12, |c| c.period()));
        compiler
    }

    /// Notes a method that is about to run. The interpreter calls this now and then.
    #[cold]
    #[inline(never)]
    pub(crate) fn note_call(&self, m: &'static Method) {
        let Some(compiler) = self.compiler() else { return };
        let heat = m.heat.fetch_add(1, Relaxed);
        // Only one thread sees the number that starts the work.
        if heat < ASKED {
            // Threads can count at the same time, so only one of them sees the mark that it sets itself.
            if compiler.is_worth(m, heat + 1) && m.heat.fetch_or(ASKED, Relaxed) < ASKED {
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

    /// Machine code had to look for something that it does not know. Often enough, and it is made again.
    pub(crate) fn note_miss(&self) {
        // SAFETY: the callers run inside of an activation.
        let frame = unsafe { &*self.frame.get() };
        if let Some((unit, _)) = frame.compiled(self.base)
            && unit.misses.fetch_add(1, Relaxed) == MANY_MISSES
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
