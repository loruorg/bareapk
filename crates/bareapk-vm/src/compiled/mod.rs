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

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering::*};

pub use lookup::{FieldPlace, Source, TypeFacts, facts, is_exact};

use crate::class::{Class, Kind, Method};
use crate::{Env, Vm};

/// Turns methods into machine code. Dropping it must end its threads, because the runtime goes away then.
pub trait Compiler: Send + Sync + 'static {
    /// Makes code for a method, or for the rest of one from the loop at `loop_at` on. It can do so later, on a thread of
    /// its own. Each piece of code is asked for once.
    fn request(&self, env: &Env, method: &'static Method, loop_at: Option<u32>);

    /// After this many calls and rounds of loops on a thread, the method that runs is noted.
    fn period(&self) -> i32;

    /// A method that was noted this often is worth the work.
    fn threshold(&self) -> u32;
}

/// A number of a site with this bit is an index into [`CompiledCode::inlined`]. Without it, the number is the position in
/// the code of the method.
pub const INLINED: u32 = 1 << 31;

/// A place in a method whose code became part of another one.
pub struct Inlined {
    pub method: &'static Method,
    pub pc: u32,
    /// The site of the call.
    pub caller: u32,
}

/// Machine code of a method or a loop.
pub struct CompiledCode {
    method: &'static Method,
    /// How often the method had code before.
    version: u32,
    made: OnceLock<Made>,
    /// How often the code had to look for something that was not known when it was made.
    misses: AtomicU32,
}

/// The result of a compilation.
pub struct Made {
    /// The address of the code.
    pub entry: usize,
    /// The way into the code of a method with the arguments in memory:
    /// `extern "C" fn(&Env, &Method, words: *const u32, entry: usize) -> u64`. Loops have none.
    pub enter: usize,
    pub inlined: Vec<Inlined>,
}

/// A method and a position in it.
type Place = (&'static Method, u32);

/// Code that looks up things this often is made again.
const MANY_MISSES: u32 = 2000;

/// A method is not made more often than this, because some things stay unknown.
const MANY_VERSIONS: u32 = 4;

/// `heat` of a method that has been asked for. Counting goes on from here, so the compiler can tell what is urgent.
const ASKED: u32 = 1 << 30;

type Enter = extern "C" fn(&Env, &Method, *const u32, usize) -> u64;
type EnterLoop = extern "C" fn(&Env, *mut crate::interp::frame::Frame) -> u64;

impl CompiledCode {
    fn made(&self) -> &Made {
        self.made.get().expect("code runs after it was installed")
    }

    /// The method and position of a site, and the site that called it if the method is a part of another one.
    pub(crate) fn place(&self, site: u32) -> (Place, Option<u32>) {
        match self.made().inlined.get((site & !INLINED) as usize).filter(|_| site & INLINED != 0) {
            Some(i) => ((i.method, i.pc), Some(i.caller)),
            None => ((self.method, site), None),
        }
    }
}

impl Vm {
    /// Sets what makes machine code. Without it, or on a processor that it does not know, the interpreter runs all.
    /// Only the first one counts.
    pub fn set_compiler(&self, compiler: impl Compiler) -> bool {
        self.compiler.set(Box::new(compiler)).is_ok()
    }

    /// A description of code that will exist soon. The code itself names its address, see [`layout::FRAME_CODE`].
    pub fn new_code(&self, method: &'static Method) -> &'static CompiledCode {
        // SAFETY: only code that lives as long as the runtime is stored.
        let version = unsafe { method.code.load(Acquire).as_ref() }.map_or(0, |c| c.version + 1);
        self.keep(CompiledCode { method, version, made: OnceLock::new(), misses: AtomicU32::new(0) })
    }

    /// Lets all threads use the machine code of a method from their next call on.
    pub fn install(&self, code: &'static CompiledCode, made: Made) {
        let method = code.method;
        let entry = code.made.get_or_init(|| made).entry;
        method.code.store(std::ptr::from_ref(code).cast_mut(), Release);
        method.compiled.store(entry as u64, Release);
        method.kind.store(Kind::Compiled as u8, Release);
    }

    /// Lets activations that are in the loop at `pc` go on in machine code.
    pub fn install_loop(&self, pc: u32, code: &'static CompiledCode, made: Made) {
        code.made.get_or_init(|| made);
        self.loops.lock().unwrap_or_else(|e| e.into_inner()).insert((code.method.id, pc), Some(code));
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
            let code = (*m.code.load(Acquire)).made();
            let enter: Enter = std::mem::transmute::<usize, Enter>(code.enter);
            enter(self, m, words, code.entry)
        }
    }

    /// Goes on in machine code with an activation of the interpreter. When it comes back, the activation is over, but still
    /// linked.
    pub(crate) fn run_loop(
        &self,
        frame: *mut crate::interp::frame::Frame,
        code: &'static CompiledCode,
    ) -> u64 {
        // SAFETY: the compiler made the code for this method and position, and the registers follow the frame.
        unsafe {
            let enter: EnterLoop = std::mem::transmute::<usize, EnterLoop>(code.made().entry);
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
        if heat + 1 == compiler.threshold() {
            m.heat.fetch_add(ASKED, Relaxed);
            compiler.request(self, m, None);
        }
    }

    /// Notes a method that goes back to `pc`. If there is machine code for the rest of it, the result says so.
    #[cold]
    #[inline(never)]
    pub(crate) fn note_loop(&self, m: &'static Method, pc: u32) -> Option<&'static CompiledCode> {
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
        if let Some((code, _)) = frame.compiled()
            && code.misses.fetch_add(1, Relaxed) == MANY_MISSES
            && code.version < MANY_VERSIONS
            && let Some(compiler) = self.vm().compiler.get()
        {
            compiler.request(self, code.method, None);
        }
    }

    /// The class that starts at an offset in the memory of the runtime.
    pub(crate) fn class_by_id(&self, id: u32) -> &'static Class {
        // SAFETY: the callers pass the number of a class, which is where it lies.
        unsafe { &*self.at(id).cast::<Class>() }
    }
}
