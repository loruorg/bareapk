//! JNI: Java code calls guest libraries, and guest code uses the runtime.
//!
//! Guest code gets tables of function addresses, as on a phone. Each address is a gate to a function of the host. While
//! guest code runs, its thread is outside of managed code, so collections do not wait for it.

mod call;
mod data;
mod library;
mod members;
mod names;
mod refs;
mod table;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use bareapk_os::{Errno, Os};
use bareapk_vm::{Attached, Class, Env, Method, NativeCode, NativeLinker, Ref, Thrown, Vm};
use parking_lot::Mutex;

use crate::abi::{Abi, Argument};
use crate::cpu::Cpu;
use crate::hostlib::HostLibrary;
use crate::loan::Loan;
use crate::process::{NativeError, Process, Start, gate};
use crate::program::Program;
use crate::signal::{self, Info, SIGKILL};
use crate::thread::{Exit, Thread};
use crate::user;
use call::Writer;

pub const VERSION: u32 = 0x0001_0006;
const DETACHED: i64 = -2;
const BAD_VERSION: i64 = -3;
const ERROR: i64 = -1;

/// What all functions of JNI share.
pub(crate) struct Runtime {
    vm: Weak<Vm>,
    refs: refs::Table,
    /// Copies of texts that guest code has until it gives them back.
    copies: Mutex<HashMap<u64, Loan>>,
    /// The `JNIEnv *` of all threads, and the `JavaVM *`.
    env: OnceLock<u64>,
    java_vm: OnceLock<u64>,
    /// Tests each reference and the state of exceptions at every call.
    checked: AtomicBool,
}

/// What JNI knows about a guest thread.
#[derive(Default)]
pub(crate) struct ThreadState {
    /// Null while the thread has nothing to do with the runtime.
    env: Option<*const Env>,
    /// Set when guest code has attached the thread itself.
    attached: Option<Attached>,
    /// Numbers of local references at each `PushLocalFrame`.
    frames: Vec<usize>,
    /// Number of local references before the call. Those belong to somebody else.
    floor: usize,
    /// Classes are looked up in this loader while a library starts.
    loader: Option<Arc<bareapk_vm::Global>>,
}

/// Why a function of JNI has no result.
pub(crate) enum Trouble {
    /// An exception is pending.
    Thrown,
    /// The app has broken a rule. The process ends, as on a phone.
    Fatal(String),
}

impl From<Thrown> for Trouble {
    fn from(_: Thrown) -> Trouble {
        Trouble::Thrown
    }
}

impl From<call::Bad> for Trouble {
    fn from(b: call::Bad) -> Trouble {
        Trouble::Fatal(match b {
            call::Bad::Reference(h) => format!("use of invalid jobject {h:#x}"),
            call::Bad::Memory(at) => format!("arguments at the invalid address {at:#x}"),
        })
    }
}

type Answer = Result<u64, Trouble>;

/// One call of a JNI function.
pub(crate) struct Call<'a> {
    rt: &'a Arc<Runtime>,
    env: &'a Env,
    /// Java code that this call runs can come back to the same guest thread, so there is no reference here.
    thread: *mut Thread,
}

impl<'a> Call<'a> {
    fn t(&mut self) -> &mut Thread {
        // SAFETY: the thread waits in this call, and whoever used the pointer in between has returned.
        unsafe { &mut *self.thread }
    }

    fn t_ref(&self) -> &Thread {
        // SAFETY: as above.
        unsafe { &*self.thread }
    }

    fn cpu(&self) -> &Cpu {
        // SAFETY: as above.
        unsafe { &(*self.thread).cpu }
    }

    fn abi(&self) -> Abi {
        // SAFETY: as above.
        unsafe { (*self.thread).abi() }
    }

    fn arg(&self, i: usize) -> u64 {
        // SAFETY: as above.
        unsafe { (*self.thread).argument(i) }
    }

    /// A number of 64 bits behind `first` arguments that are addresses.
    fn long(&self, first: usize) -> Result<u64, Trouble> {
        let v = crate::abi::Reader::direct(self.abi(), self.cpu(), first).long();
        v.map_err(|at| call::Bad::Memory(at).into())
    }

    /// The value of the kind that `letter` names, behind three arguments that are addresses.
    fn value(&self, letter: u8) -> Result<u64, Trouble> {
        let mut from = crate::abi::Reader::direct(self.abi(), self.cpu(), 3);
        let v = match letter {
            b'F' => from.float(),
            b'D' => from.double(),
            b'J' => from.long(),
            _ => from.integer(),
        };
        v.map_err(|at| call::Bad::Memory(at).into())
    }

    fn int(&self, i: usize) -> i32 {
        self.arg(i) as i32
    }

    fn get(&self, handle: u64) -> Result<Ref, Trouble> {
        let r = self.rt.refs.get(self.env, handle).ok_or(call::Bad::Reference(handle))?;
        if !r.is_null() && self.rt.checked.load(Relaxed) && self.rt.refs.kind(self.env, handle) == 0 {
            return Err(Trouble::Fatal(format!("use of deleted reference {handle:#x}")));
        }
        Ok(r)
    }

    /// The object of an argument that must not be null.
    fn object(&self, i: usize) -> Result<Ref, Trouble> {
        let r = self.get(self.arg(i))?;
        if r.is_null() { Err(Trouble::Fatal(format!("argument {i} is null"))) } else { Ok(r) }
    }

    fn class(&self, i: usize) -> Result<&'a Class, Trouble> {
        let r = self.object(i)?;
        self.env.class_in(r).ok_or_else(|| {
            Trouble::Fatal(format!("argument {i} is a {}, not a class", self.env.class_of(r).name()))
        })
    }

    fn local(&self, r: Ref) -> u64 {
        refs::local(self.env, r)
    }

    /// A text of the guest that ends in zero.
    fn text(&self, at: u64) -> Result<Vec<u8>, Trouble> {
        bareapk_os::fault::copy_text(user::host(at) as usize, 1 << 30)
            .map_err(|_| Trouble::Fatal(format!("text at the invalid address {at:#x}")))
    }

    fn name(&self, i: usize) -> Result<String, Trouble> {
        self.text(self.arg(i)).map(|t| String::from_utf8_lossy(&t).into_owned())
    }

    fn write<T: user::Plain>(&self, at: u64, v: T) -> Result<(), Trouble> {
        user::write(at, v).map_err(|_| Trouble::Fatal(format!("result at the invalid address {at:#x}")))
    }

    /// Gives a result of the kind that `letter` names.
    fn give(&mut self, letter: u8, raw: u64) -> Answer {
        Ok(match letter {
            b'L' => self.local(Ref::from_offset(raw as u32)),
            b'F' | b'D' if self.abi().is_wide() => {
                self.t().cpu.v[0] = raw as u128;
                0
            }
            b'J' | b'D' if !self.abi().is_wide() => {
                self.t().cpu.x[1] = raw >> 32;
                raw
            }
            _ => raw,
        })
    }
}

thread_local! {
    /// The guest thread that this host thread uses now, and its process.
    static CURRENT: Cell<(*const Process, *mut Thread)> = const { Cell::new((std::ptr::null(), std::ptr::null_mut())) };
    static OWNED: RefCell<Owned> = const { RefCell::new(Owned(vec![])) };
}

/// Guest contexts of this host thread, one for each session that it has worked for.
struct Owned(Vec<*mut Thread>);

impl Drop for Owned {
    fn drop(&mut self) {
        for t in self.0.drain(..) {
            // SAFETY: the pointer came from a box, and no call is active when the thread ends.
            let t = unsafe { Box::from_raw(t) };
            // The main thread has nobody to return to. A process ends with it.
            if t.tid() != t.os().getpid() {
                crate::engine::at_thread_end(|| t.detach());
            }
        }
    }
}

/// The calling thread gives its context in a process back.
fn disown(process: &Arc<Process>) {
    let me = Arc::as_ptr(process);
    if CURRENT.get().0 == me {
        CURRENT.set((std::ptr::null(), std::ptr::null_mut()));
    }
    // SAFETY: the pointers are valid until the thread ends.
    let is_mine = |t: &mut *mut Thread| Arc::as_ptr(unsafe { (**t).process() }) == me;
    let gone = OWNED.with_borrow_mut(|all| Owned(all.0.extract_if(.., is_mine).collect()));
    drop(gone);
}

fn own(process: &Arc<Process>, mut t: Thread) -> *mut Thread {
    // It waits until Java code calls guest code.
    t.leave();
    let p = Box::into_raw(Box::new(t));
    OWNED.with_borrow_mut(|all| all.0.push(p));
    CURRENT.set((Arc::as_ptr(process), p));
    p
}

/// The guest context of the calling thread. The first call makes one.
fn guest_thread(process: &Arc<Process>) -> Result<*mut Thread, NativeError> {
    let me = Arc::as_ptr(process);
    let (owner, t) = CURRENT.get();
    if owner == me {
        return Ok(t);
    }
    // The data of a thread goes in the reverse order of its first use. The end of a context runs code of the app, which needs the
    // kernel, so that of the kernel must be there first.
    process.os().gettid();
    // SAFETY: the pointers are valid until the thread ends.
    let is_mine = |t: *mut Thread| Arc::as_ptr(unsafe { (*t).process() }) == me;
    let known = OWNED.with_borrow(|all| all.0.iter().copied().find(|t| is_mine(*t)));
    if let Some(t) = known {
        CURRENT.set((me, t));
        return Ok(t);
    }
    process.attach().map(|t| own(process, t))
}

/// How the guest side starts when the first library of the app is loaded.
pub struct Setup {
    pub start: Start,
    /// Makes the libraries of the host, beside those that only report what is missing.
    pub libraries: Box<dyn FnOnce() -> Vec<HostLibrary> + Send>,
}

impl Default for Setup {
    fn default() -> Setup {
        Setup { start: Start::default(), libraries: Box::new(Vec::new) }
    }
}

/// The guest side of a runtime: finds native methods in the libraries of the app and runs them.
///
/// The guest process starts with the first library, so an app without machine code needs no memory for it.
pub struct Jni {
    rt: Arc<Runtime>,
    os: Arc<Os>,
    /// For programs that the app starts.
    start: Start,
    setup: Mutex<Option<Setup>>,
    process: OnceLock<Result<Arc<Process>, String>>,
    libraries: library::Libraries,
    /// The signal that has ended a process without machine code.
    died_of: OnceLock<i32>,
}

impl Jni {
    /// The result goes to `Vm::set_native_linker`.
    pub fn new(vm: &Arc<Vm>, setup: Setup) -> Jni {
        let rt = Arc::new(Runtime {
            vm: Arc::downgrade(vm),
            refs: refs::Table::default(),
            copies: Mutex::default(),
            env: OnceLock::new(),
            java_vm: OnceLock::new(),
            checked: AtomicBool::new(false),
        });
        Jni {
            rt,
            os: vm.os().clone(),
            start: setup.start.clone(),
            setup: Mutex::new(Some(setup)),
            process: OnceLock::new(),
            libraries: library::Libraries::default(),
            died_of: OnceLock::new(),
        }
    }

    /// Starts a program as a process of its own and gives its number, also when the app has no machine code itself.
    pub fn start_program(&self, program: Program) -> Result<i32, Errno> {
        crate::program::start(&self.os, &self.start, program)
    }

    /// The guest process, if a library of the app was loaded.
    pub fn process(&self) -> Option<&Arc<Process>> {
        self.process.get()?.as_ref().ok()
    }

    /// Starts the guest process if that has not happened yet. The error is the same each time.
    fn started(&self) -> Result<&Arc<Process>, String> {
        let make = || {
            let setup = {
                let mut waiting = self.setup.lock();
                let mut setup = waiting.take().unwrap_or_default();
                if setup.start.environment.is_none() {
                    setup.start.environment = self.rt.vm.upgrade().map(|vm| vm.variables());
                }
                setup
            };
            let process = Process::start(self.os.clone(), &setup.start)?;
            process.add_libraries((setup.libraries)())?;
            table::install(&self.rt, &process)?;
            let _ = process.jni.set(self.rt.clone());
            let vm = self.rt.vm.clone();
            process.set_on_exit(Box::new(move |code| {
                if let Some(vm) = vm.upgrade() {
                    vm.exit(code);
                }
            }));
            Ok(process)
        };
        let made = self.process.get_or_init(|| make().map_err(|e: NativeError| e.to_string()));
        made.as_ref().map_err(String::clone)
    }

    /// A signal from another process. A handler of a library can take it. Else it ends this process, unless it is one that does
    /// nothing by default.
    pub fn signal(&self, signal: i32) {
        match self.process() {
            Some(process) if signal == SIGKILL => process.kill(signal),
            Some(process) => process.signal(Info { signal, ..Info::default() }),
            None if signal::ignored_by_default(signal) => {}
            None => {
                let _ = self.died_of.set(signal);
                if let Some(vm) = self.rt.vm.upgrade() {
                    vm.exit(128 + signal);
                }
            }
        }
    }

    /// The signal that has ended the process: a crash of machine code, or one from outside.
    pub fn died_of(&self) -> Option<i32> {
        self.died_of.get().or_else(|| self.process()?.died_of.get()).copied()
    }

    /// The names of the threads that run machine code, or can.
    pub fn threads(&self) -> Vec<String> {
        self.process().map(|process| process.context_names()).unwrap_or_default()
    }

    /// The calling thread goes on without machine code. Until it says so, [`end`](Self::end) waits for it.
    pub fn leave_thread(&self) {
        if let Some(process) = self.process() {
            disown(process);
        }
    }

    /// Ends the machine code when the runtime has [ended its threads](Vm::end_threads), and waits for theirs. False when a thread
    /// hangs in the host. It can still use the memory of the process, which has to stay then, see [`Os::keep_memory`]. `end_helpers`
    /// ends the threads of the host that call machine code, which still own a part of it.
    pub fn end(&self, limit: Duration, end_helpers: impl FnOnce()) -> bool {
        let Some(process) = self.process() else {
            end_helpers();
            return true;
        };
        // The runtime knows it already.
        process.set_on_exit(Box::new(|_| ()));
        process.end();
        disown(process);
        end_helpers();
        process.wait_for_contexts(limit)
    }

    /// Calls a guest function on the calling thread, for example a callback that a library has left. `arguments` can have
    /// references from `java`.
    pub fn call<A: Into<Argument>>(
        &self,
        env: &Env,
        function: u64,
        arguments: impl FnOnce(Java<'_>) -> Vec<A>,
    ) -> Result<u64, Thrown> {
        let Some(process) = self.process() else {
            return Err(env.throw("java/lang/IllegalStateException", "no machine code runs"));
        };
        let before = env.locals().len();
        let arguments = arguments(Java { env, rt: &self.rt });
        let setup = |w: &mut Writer<'_>| arguments.into_iter().for_each(|a| w.put(a.into()));
        let result = run(process, env, function, setup, None);
        env.locals().truncate(before);
        result.map(|r| r.first)
    }

    /// The address of a function in a library of the app, which is loaded for the classes of a loader if it is not there yet.
    /// `JNI_OnLoad` does not run. Zero when the library has no such function.
    pub fn symbol(&self, env: &Env, path: &str, loader: Ref, function: &str) -> Result<u64, String> {
        let process = env.blocking(|| self.started())?;
        self.libraries.symbol(process, env, path, loader, function)
    }

    /// Lets another class loader load libraries again. `is_gone` picks them by their paths.
    pub fn forget_libraries(&self, is_gone: impl Fn(&str) -> bool) {
        self.libraries.forget(is_gone);
    }

    /// A global reference for guest code.
    pub fn global(&self, env: &Env, r: Ref) -> u64 {
        self.rt.refs.add_global(env, r)
    }

    /// Ends a reference from [`global`](Self::global).
    pub fn drop_global(&self, handle: u64) {
        self.rt.refs.drop_global(handle);
    }

    /// Frees memory that guest code has got from `malloc` and given away.
    pub fn free(&self, env: &Env, address: u64) -> Result<(), Thrown> {
        let Some(process) = self.process() else { return Ok(()) };
        let done = library::platform(process, env, "libc.so", "free", &[address]);
        done.map(|_| ()).map_err(|text| env.throw("java/lang/InternalError", &text))
    }

    /// The `JNIEnv *` and the `JavaVM *` that guest code gets.
    pub fn interfaces(&self) -> (u64, u64) {
        let get = |v: &OnceLock<u64>| v.get().copied().unwrap_or(0);
        (get(&self.rt.env), get(&self.rt.java_vm))
    }

    /// Turns on the tests that developers have on a phone: a reference that was deleted, or a call while an exception waits,
    /// ends the process with a text. Without it, such a call does what it can.
    pub fn check_calls(&self, on: bool) {
        self.rt.checked.store(on, Relaxed);
    }
}

/// The code of a native method whose guest function is known.
fn code(process: Arc<Process>, rt: Arc<Runtime>, method: &Method, function: u64) -> NativeCode {
    let shorty = method.shorty().to_vec();
    let is_static = method.is_static();
    let is_critical = method.is_critical_native();
    let wide = process.abi().is_wide();
    NativeCode::raw(move |env, method, words| {
        let before = env.locals().len();
        let setup = |w: &mut Writer<'_>| {
            let (this, words) = if is_static {
                (method.class().object(), words)
            } else {
                (Ref::from_offset(words[0]), &words[1..])
            };
            if !is_critical {
                w.integer(rt.env.get().copied().unwrap_or(0));
                w.integer(refs::local(env, this));
            }
            call::pass(env, w, &shorty[1..], words);
        };
        let r = run(&process, env, function, setup, None);
        let result = r.map(|r| match shorty[0] {
            b'L' => rt.refs.get(env, r.first).map(|o| o.offset() as u64).ok_or(r.first),
            b'F' if wide => Ok(r.vector as u32 as u64),
            b'D' if wide => Ok(r.vector),
            // With 32 bits, a long result has two registers.
            b'J' | b'D' if !wide => Ok(r.first | r.second << 32),
            letter => Ok(call::normalize(letter, r.first)),
        });
        env.locals().truncate(before);
        match result {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(x)) => {
                let text = format!("{} returned the invalid jobject {x:#x}", method.full_name());
                Err(env.throw("java/lang/InternalError", &text))
            }
            Err(e) => Err(e),
        }
    })
}

/// The registers in which a function leaves its result.
struct Returned {
    first: u64,
    second: u64,
    vector: u64,
}

fn run(
    process: &Arc<Process>,
    env: &Env,
    function: u64,
    setup: impl FnOnce(&mut Writer<'_>),
    loader: Option<Arc<bareapk_vm::Global>>,
) -> Result<Returned, Thrown> {
    let floor = env.locals().len();
    let p = match guest_thread(process) {
        Ok(p) => p,
        Err(e) => return Err(env.throw("java/lang/OutOfMemoryError", &format!("no guest thread: {e}"))),
    };
    // SAFETY: the pointer is that of the innermost user, who waits for this call.
    let t = unsafe { &mut *p };
    let was_outside = loop {
        match t.try_enter() {
            Some(was_outside) => break was_outside,
            // The handler can run for long, and the runtime must not wait for this thread meanwhile.
            None => env.blocking(|| t.link.place.wait()),
        }
    };
    let result = run_inside(process, env, t, function, setup, (loader, floor));
    if was_outside {
        t.leave();
    }
    result
}

fn run_inside(
    process: &Arc<Process>,
    env: &Env,
    t: &mut Thread,
    function: u64,
    setup: impl FnOnce(&mut Writer<'_>),
    (loader, floor): (Option<Arc<bareapk_vm::Global>>, usize),
) -> Result<Returned, Thrown> {
    let (abi, cpu) = (t.abi(), &mut t.cpu);
    let (pc, sp, saved) = (cpu.pc, abi.sp(cpu), abi.around_call().map(|r| cpu.x[r]));
    abi.set_sp(cpu, sp & !15);
    let mut w = Writer::new(abi, cpu);
    setup(&mut w);
    let back = process.gate_address(gate::RETURN);
    if w.finish().and_then(|()| abi.start_call(&mut t.cpu, function, back)).is_err() {
        abi.set_sp(&mut t.cpu, sp);
        return Err(env.throw("java/lang/StackOverflowError", "the native stack is full"));
    }
    let outer = std::mem::replace(
        &mut t.jni,
        ThreadState { env: Some(std::ptr::from_ref(env)), attached: None, frames: vec![], floor, loader },
    );
    let exit = env.blocking(|| t.run());
    let inner = std::mem::replace(&mut t.jni, outer);
    drop(inner);
    let result = Returned { first: t.cpu.x[0], second: t.cpu.x[1], vector: t.cpu.v[0] as u64 };
    t.cpu.pc = pc;
    abi.set_sp(&mut t.cpu, sp);
    abi.around_call().into_iter().zip(saved).for_each(|(r, v)| t.cpu.x[r] = v);
    if matches!(exit, Exit::Process(_) | Exit::Signal { .. }) {
        env.stay();
    }
    if let Some(e) = env.pending_exception() {
        return Err(e);
    }
    match exit {
        Exit::Gate(gate::RETURN) => Ok(result),
        _ => Err(env.throw("java/lang/InternalError", "the process has ended")),
    }
}

/// The Java side as a function of the host sees it.
#[derive(Clone, Copy)]
pub struct Java<'a> {
    pub env: &'a Env,
    rt: &'a Runtime,
}

impl Java<'_> {
    /// The object of a `jobject`. `None` when it is not a valid one.
    pub fn object(&self, handle: u64) -> Option<Ref> {
        self.rt.refs.get(self.env, handle)
    }

    /// A local reference for guest code.
    pub fn local(&self, r: Ref) -> u64 {
        refs::local(self.env, r)
    }
}

impl Thread {
    /// Runs code of the host that works with Java objects, from a function of the host. `None` when the thread is not attached
    /// to the runtime. An exception that `f` leaves pending is there when the guest looks for one.
    pub fn java<R>(&mut self, f: impl FnOnce(Java<'_>) -> R) -> Option<R> {
        let env = self.jni.env?;
        let rt = self.process().jni.get()?.clone();
        let owner = Arc::as_ptr(self.process());
        let before = CURRENT.replace((owner, self));
        // SAFETY: the environment belongs to this thread and lives as long as the state that has it.
        let env = unsafe { &*env };
        let result = env.managed(|| f(Java { env, rt: &rt }));
        CURRENT.set(before);
        Some(result)
    }
}

/// Runs a function of the table for guest code.
fn enter(rt: &Arc<Runtime>, t: &mut Thread, index: usize, f: &table::Function) -> Result<(), Exit> {
    let Some(env) = t.jni.env else {
        return fatal(t, "a function of JNIEnv on a thread that is not attached");
    };
    let owner = Arc::as_ptr(t.process());
    let p: *mut Thread = t;
    let before = CURRENT.replace((owner, p));
    // SAFETY: the environment belongs to this thread and lives as long as the state that has it.
    let env = unsafe { &*env };
    let can_wait = table::can_wait(index);
    if can_wait {
        t.leave();
    }
    let result = env.managed(|| {
        if rt.checked.load(Relaxed) && !env.exception().is_null() && !table::is_allowed_with_exception(index)
        {
            return Err(Trouble::Fatal("a function that needs the exception to be handled first".into()));
        }
        f(&mut Call { rt, env, thread: p })
    });
    CURRENT.set(before);
    if can_wait {
        t.enter();
    }
    match result {
        Ok(v) if !t.abi().is_wide() => t.cpu.x[0] = v & 0xffff_ffff,
        Ok(v) => t.cpu.x[0] = v,
        Err(Trouble::Thrown) => t.cpu.x[0] = 0,
        Err(Trouble::Fatal(text)) => {
            let caller = crate::signal::caller(t);
            let mut text = format!("{text}\n    in call to {}\n    from pc {caller}", names::name(index));
            let pending = env.managed(|| (!env.exception().is_null()).then(|| env.describe(env.exception())));
            if let Some(pending) = pending {
                text += &format!("\n    with the pending exception {pending}");
            }
            return fatal(t, &text);
        }
    }
    Ok(())
}

/// The app has broken a rule of JNI. The C library ends the process, and the crash handler of the app sees it.
fn fatal(t: &mut Thread, text: &str) -> Result<(), Exit> {
    let text = format!("JNI DETECTED ERROR IN APPLICATION: {text}");
    t.process().set_abort_message(&text);
    match t.system_symbol("libc.so", "abort") {
        Ok(abort) => {
            t.cpu.pc = abort;
            Ok(())
        }
        Err(_) => Err(Exit::Signal { number: 6, report: text.into() }),
    }
}

impl NativeLinker for Jni {
    fn find(&self, env: &Env, method: &Method) -> Option<NativeCode> {
        let process = self.process()?;
        let function = self.libraries.find(process, env, method)?;
        Some(code(process.clone(), self.rt.clone(), method, function))
    }

    fn load(&self, env: &Env, path: &str, loader: Ref, _caller: Option<&Class>) -> Result<(), String> {
        // Other threads can wait here for the one that starts the guest side.
        let process = env.blocking(|| self.started())?;
        self.libraries.load(self, process, env, path, loader)
    }

    fn variable_changed(&self, env: &Env, name: &str, value: Option<&str>) {
        // A process that starts later reads the list of the runtime.
        if self.setup.lock().is_some() {
            return;
        }
        let result = env
            .blocking(|| self.started())
            .and_then(|process| library::set_variable(process, env, name, value));
        if let Err(e) = result {
            self.os.log_line(5, "linker", &format!("setenv {name}: {e}"));
        }
    }

    fn free_with(&self, env: &Env, function: u64, object: u64) -> Option<Result<(), Thrown>> {
        self.process()?;
        Some(self.call(env, function, |_| vec![object]).map(|_| ()))
    }
}

/// `GetEnv`, `AttachCurrentThread` and the other functions of `JavaVM`.
fn invocation(rt: &Runtime, t: &mut Thread, index: usize) -> Result<(), Exit> {
    let a = [t.argument(0), t.argument(1), t.argument(2)];
    let env = rt.env.get().copied().unwrap_or(0);
    let result = match index {
        4 | 7 => attach(rt, t, a[2], index == 7).and_then(|()| t.write_address(a[1], env).map_err(|_| ERROR)),
        5 => {
            // A thread of Java code cannot leave its own call.
            let own = t.jni.attached.is_some();
            if own {
                t.jni = ThreadState::default();
            }
            if own || t.jni.env.is_none() { Ok(()) } else { Err(ERROR) }
        }
        6 => {
            let version = a[2] as u32;
            let known = matches!(version, 0x0001_0001 | 0x0001_0002 | 0x0001_0004 | 0x0001_0006);
            let (value, result) = match (known, t.jni.env) {
                (false, _) => (0, Err(BAD_VERSION)),
                (_, None) => (0, Err(DETACHED)),
                _ => (env, Ok(())),
            };
            t.write_address(a[1], value).map_err(|_| ERROR).and(result)
        }
        // A process has one runtime, which ends with it.
        _ => Err(ERROR),
    };
    t.give(result.map_or_else(|e| e as u64, |()| 0));
    Ok(())
}

fn attach(rt: &Runtime, t: &mut Thread, arguments: u64, daemon: bool) -> Result<(), i64> {
    if t.jni.env.is_some() {
        return Ok(());
    }
    let vm = rt.vm.upgrade().ok_or(ERROR)?;
    let mut name = None;
    if arguments != 0 {
        // The version, the name and the group of the thread.
        let text = t.read_address(arguments + t.abi().word()).map_err(|_| ERROR)?;
        if text != 0 {
            name = user::text(text).ok().map(|n| String::from_utf8_lossy(&n).into_owned());
        }
    }
    let name = name.unwrap_or_else(|| format!("Thread-{}", t.tid()));
    let attached = vm.attach_java(&name, daemon).map_err(|_| ERROR)?;
    attached.rest();
    t.jni.env = Some(&raw const *attached);
    t.jni.attached = Some(attached);
    Ok(())
}
