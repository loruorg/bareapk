//! Guest threads. Each one is a thread of the host that runs guest code.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bareapk_os::abi::PROT_EXEC;
use bareapk_os::{Errno, Os, Task};
use parking_lot::Mutex;

use crate::a64::interp::memory::MISALIGNED_ATOMIC;
use crate::abi::{Abi, Argument, Writer};
use crate::cpu::{Cpu, Stop};
use crate::deputy::{self, Deputy, Place};
use crate::elf::Symbol;
use crate::engine::Engine;
use crate::fork::Fork;
use crate::functions::Shortcut;
use crate::process::{NativeError, Process, gate, hwcap};
use crate::signal::{self, AltStack, Info};
use crate::{stop, syscall, user};

/// Why a thread stopped to run guest code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Exit {
    /// One of the numbers in [`gate`].
    Gate(u16),
    /// The thread has ended with this code.
    Thread(i32),
    /// The process has ended with this code.
    Process(i32),
    /// A signal without a handler ends the process.
    Signal { number: i32, report: Box<str> },
}

/// What other threads know of a thread.
pub struct ThreadLink {
    pub task: Arc<Task>,
    /// Signals for this thread that were not delivered yet, bit `n - 1` for signal `n`.
    pub(crate) pending: AtomicU64,
    pub(crate) queued: Mutex<Vec<Info>>,
    /// The registers of the thread, which have a flag that makes it leave guest code. Null when the thread is gone.
    cpu: Mutex<Registers>,
    pub(crate) place: Place,
    /// The task of the child that the thread is for now, after a `fork`.
    pub(crate) forked: Mutex<Option<Arc<Task>>>,
    /// The thread of the host, while it runs guest code that does not look at the flag by itself.
    runner: crate::engine::Runner,
}

struct Registers(*mut Cpu);

// SAFETY: others use the pointer only for the flag, and only while they have the lock that the end of the thread needs too.
unsafe impl Send for Registers {}

impl ThreadLink {
    /// Makes the thread look at its signals and at the end of the process.
    pub fn poke(&self) {
        self.look_up();
        self.task.interrupt();
        if let Some(task) = &*self.forked.lock() {
            task.interrupt();
        }
    }

    /// Makes the thread leave guest code for a moment, and does not wake it when it waits.
    pub(crate) fn look_up(&self) {
        let registers = self.cpu.lock();
        if !registers.0.is_null() {
            // SAFETY: `Thread::drop` clears the pointer under the same lock.
            unsafe { crate::cpu::call_back(registers.0) };
            self.runner.stop();
        }
    }
}

/// The guest context of a thread of the host.
pub struct Thread {
    pub cpu: Box<Cpu>,
    engine: Engine,
    process: Arc<Process>,
    pub(crate) link: Arc<ThreadLink>,
    pub(crate) sigmask: u64,
    /// The mask to put back after `sigsuspend` and `ppoll`.
    pub(crate) saved_mask: Option<u64>,
    pub(crate) alt_stack: AltStack,
    /// Address that becomes zero, with a wake-up, when the thread ends.
    pub(crate) clear_tid: u64,
    pub(crate) robust_list: u64,
    /// The next `clone` of this thread is for a thread that the host has already.
    pub(crate) adopt: Option<Adoption>,
    /// Set while the thread is its own child, see [`fork`](crate::fork).
    pub(crate) fork: Option<Box<Fork>>,
    /// Guest code runs, or a function of the host that it has called.
    is_running: bool,
    /// Set when it runs the handlers of another thread.
    pub(crate) deputy: Option<Deputy>,
    pub(crate) jni: crate::jni::ThreadState,
}

/// A thread of the host that waits for its guest context.
pub(crate) struct Adoption {
    pub task: Arc<Task>,
    pub made: Option<Box<Thread>>,
}

// SAFETY: the raw pointers in the engine lead to its own boxes, which move with it. One thread at a time has the value.
unsafe impl Send for Thread {}

/// Blocks between two looks at the end of the process.
const BUDGET: u64 = 1 << 20;

impl Thread {
    pub(crate) fn new(process: Arc<Process>, task: Arc<Task>, cpu: Cpu) -> Thread {
        let mut cpu = Box::new(Cpu { tagging: process.tagging(), ..cpu });
        let link = Arc::new(ThreadLink {
            pending: AtomicU64::new(0),
            queued: Mutex::default(),
            cpu: Mutex::new(Registers(&raw mut *cpu)),
            place: Place::default(),
            forked: Mutex::default(),
            runner: Default::default(),
            task,
        });
        process.threads.lock().insert(link.task.tid(), link.clone());
        let engine = Engine::new(&process.code.engine);
        link.task.set_spare(engine.spare());
        Thread {
            cpu,
            engine,
            process,
            link,
            sigmask: 0,
            saved_mask: None,
            alt_stack: AltStack::default(),
            clear_tid: 0,
            robust_list: 0,
            adopt: None,
            fork: None,
            is_running: false,
            deputy: None,
            jni: Default::default(),
        }
    }

    /// The context of a deputy for a thread that has lent its registers. `None` when that thread has ended.
    pub(crate) fn deputy(process: &Arc<Process>, link: &Arc<ThreadLink>, task: &Arc<Task>) -> Option<Thread> {
        let mut registers = link.cpu.lock();
        let owner = registers.0;
        if owner.is_null() {
            return None;
        }
        // SAFETY: the thread is there until it has its registers back, and it is outside.
        let cpu = unsafe { deputy::registers(owner) };
        let mut cpu = Box::new(Cpu { tagging: process.tagging(), ..cpu });
        registers.0 = &raw mut *cpu;
        drop(registers);
        *link.forked.lock() = Some(task.clone());
        Some(Thread {
            cpu,
            engine: Engine::new(&process.code.engine),
            process: process.clone(),
            link: link.clone(),
            sigmask: link.place.mask(),
            saved_mask: None,
            alt_stack: link.place.alt_stack(),
            clear_tid: 0,
            robust_list: 0,
            adopt: None,
            fork: None,
            is_running: true,
            deputy: Some(Deputy { task: task.clone(), owner }),
            jni: Default::default(),
        })
    }

    pub fn process(&self) -> &Arc<Process> {
        &self.process
    }

    /// The kernel for the calls of this thread. After a `fork` it is that of the child, which has files and a number of its
    /// own. The memory stays that of the process.
    pub fn os(&self) -> &Arc<Os> {
        self.fork.as_ref().map_or(self.process.os(), |f| &f.os)
    }

    /// The thread as the kernel of its calls sees it.
    pub(crate) fn task(&self) -> &Arc<Task> {
        let own = self.deputy.as_ref().map_or(&self.link.task, |d| &d.task);
        self.fork.as_ref().map_or(own, |f| &f.task)
    }

    /// Reads a row of `long`, the type with the size of an address in which the kernel has most of its values. Numbers of a
    /// guest with 32 bits come with their sign.
    pub(crate) fn longs<const N: usize>(&self, at: u64) -> bareapk_os::Result<[i64; N]> {
        if self.abi().is_wide() {
            return user::read(at);
        }
        Ok(user::read::<[i32; N]>(at)?.map(i64::from))
    }

    /// Writes a row of `long`. Of a number that is too large for the guest, only the lower half arrives, as from a kernel
    /// with 32 bits.
    pub(crate) fn put_longs<const N: usize>(&self, at: u64, v: [i64; N]) -> bareapk_os::Result<()> {
        if self.abi().is_wide() { user::write(at, v) } else { user::write(at, v.map(|n| n as i32)) }
    }

    /// The place of a guest address in this program. Null stays null.
    pub(crate) fn host(&self, at: u64) -> u64 {
        if self.abi().is_wide() || at == 0 { at } else { user::host(at) }
    }

    /// The state of the vector units of an x86 guest as `XSAVE` stores it. Changes count when the guest goes on.
    pub(crate) fn extended(&mut self) -> Option<&mut [u8]> {
        if self.abi() == Abi::X86_64 { Some(self.engine.extended(&self.cpu)) } else { None }
    }

    pub fn abi(&self) -> Abi {
        self.process.abi()
    }

    /// The address of the instruction that comes next. The program counter of 32-bit Arm has more than that.
    pub(crate) fn code_address(&self) -> u64 {
        self.abi().address(self.cpu.pc)
    }

    pub fn tid(&self) -> i32 {
        self.task().tid()
    }

    /// Runs guest code until it reaches a gate or ends.
    pub fn run(&mut self) -> Exit {
        let was_outside = self.enter();
        let is_first = !std::mem::replace(&mut self.is_running, true);
        if is_first {
            self.link.task.begin_turn();
        }
        let exit = loop {
            let exit = self.run_code();
            if let Some(exit) = self.end_fork(exit) {
                break exit;
            }
        };
        if is_first {
            self.is_running = false;
            if self.process.is_program.load(Ordering::Relaxed) {
                self.end_turn();
            }
        }
        if was_outside {
            self.leave();
        }
        exit
    }

    /// Gives the memory to a copy of the process that waits for it.
    fn end_turn(&self) {
        if self.process.exit_code().is_some() && self.process.threads.lock().len() == 1 {
            // So nobody has to keep it.
            self.process.os().give_up_memory();
        }
        self.link.task.end_turn();
    }

    /// The same, and the end of a child that the thread is for now counts too.
    pub(crate) fn run_code(&mut self) -> Exit {
        loop {
            stop::stop(self);
            stop::wait(self);
            self.task().give_way();
            if self.process.exit_code().is_some() {
                return Exit::Process(self.process.exit_code().unwrap_or(0));
            }
            if self.is_late() {
                return Exit::Process(0);
            }
            if let Err(e) = signal::deliver(self) {
                return e;
            }
            if self.process.code.engine.takes_search() {
                self.find_functions();
            }
            let process = &*self.process;
            let runnable = |pc: u64| process.os().memory().any(pc as usize, 1, PROT_EXEC);
            let stop = match self.engine.run(
                &mut self.cpu,
                &process.code.engine,
                &self.link.runner,
                BUDGET,
                &runnable,
            ) {
                Ok(s) => s,
                Err(f) => {
                    if let Err(e) = signal::fault(self, &f) {
                        return e;
                    }
                    continue;
                }
            };
            match stop {
                Stop::Budget | Stop::Attention => {}
                Stop::Changed(at) => self.process.code.engine.invalidate(at..at + 64),
                Stop::Service => {
                    if let Some(e) = syscall::enter(self) {
                        return e;
                    }
                }
                Stop::Host(gate::CALL) => {
                    if let Some(e) = syscall::enter_from_library(self) {
                        return e;
                    }
                }
                Stop::Host(n) if n < gate::FIRST => return Exit::Gate(n),
                Stop::Host(n) => {
                    let process = self.process.clone();
                    let result = match process.function(n) {
                        Some(f) => f(self),
                        None => signal::illegal(self),
                    };
                    if let Err(e) = result {
                        return e;
                    }
                }
                Stop::Break(MISALIGNED_ATOMIC) => {
                    if let Err(e) = signal::misaligned(self) {
                        return e;
                    }
                }
                Stop::Break(_) => {
                    if let Err(e) = signal::trap(self) {
                        return e;
                    }
                }
                Stop::Arithmetic => {
                    if let Err(e) = signal::arithmetic(self) {
                        return e;
                    }
                }
                Stop::Undefined => {
                    if let Err(e) = signal::illegal(self) {
                        return e;
                    }
                }
            }
        }
    }

    /// Calls a guest function with integer arguments, and returns its result. Everything else in the registers is as before
    /// when it comes back.
    pub fn call<A: Copy + Into<Argument>>(&mut self, function: u64, arguments: &[A]) -> Result<u64, Exit> {
        self.call_with(function, |w| arguments.iter().for_each(|a| w.put((*a).into()))).map(|cpu| cpu.x[0])
    }

    /// Calls a guest function whose arguments `setup` gives. Returns the registers at the return of the function.
    pub fn call_with(&mut self, function: u64, setup: impl FnOnce(&mut Writer<'_>)) -> Result<Cpu, Exit> {
        let sp = self.abi().sp(&self.cpu) - self.abi().red_zone();
        self.call_from(sp, function, setup)
    }

    /// The same with a stack that ends at `sp`.
    fn call_from(
        &mut self,
        sp: u64,
        function: u64,
        setup: impl FnOnce(&mut Writer<'_>),
    ) -> Result<Cpu, Exit> {
        let was_outside = self.enter();
        let result = self.call_inside(sp, function, setup);
        if was_outside {
            self.leave();
        }
        result
    }

    fn call_inside(
        &mut self,
        sp: u64,
        function: u64,
        setup: impl FnOnce(&mut Writer<'_>),
    ) -> Result<Cpu, Exit> {
        let abi = self.abi();
        let saved = self.cpu.clone();
        abi.set_sp(&mut self.cpu, sp & !15);
        let mut w = Writer::new(abi, &mut self.cpu);
        setup(&mut w);
        let back = self.process.gate_address(gate::RETURN);
        if w.finish().and_then(|()| abi.start_call(&mut self.cpu, function, back)).is_err() {
            *self.cpu = *saved;
            let report = signal::report(self, &Info { signal: signal::SIGSEGV, ..Info::default() });
            return Err(Exit::Signal { number: signal::SIGSEGV, report: report.into() });
        }
        match self.run() {
            Exit::Gate(gate::RETURN) => {
                let done = std::mem::replace(&mut *self.cpu, *saved);
                self.cpu.attention = done.attention;
                Ok(done)
            }
            other => Err(other),
        }
    }

    /// The address of a function of the platform, in a library that is loaded from the start.
    pub fn system_symbol(&mut self, library: &str, name: &str) -> Result<u64, NativeError> {
        let address = match self.process.find_symbol(library, name)? {
            Symbol::At(a) => a,
            Symbol::Indirect(resolver) => {
                // On arm64 the second argument has the size of itself and both words of the processor's abilities.
                let place = (self.abi().sp(&self.cpu) - 512) & !15;
                let able = hwcap(self.os(), self.abi());
                user::write(place, [24, able, 0])?;
                self.call_from(place, resolver, |w| {
                    w.integer(able | 1 << 62);
                    w.integer(place);
                })?
                .x[0]
            }
        };
        self.process.remember_symbol(library, name, address);
        Ok(address)
    }

    /// Looks for the functions of the C library that the host runs itself. Those that this library lacks stay as they are.
    fn find_functions(&mut self) {
        // Other hosts have no short way from translated code to these, and run those of the guest well.
        let names = if cfg!(target_arch = "x86_64") { &crate::functions::NAMES[..] } else { &[] };
        for &(name, f) in names {
            if let Ok(at) = self.system_symbol("libc.so", name) {
                let at = if self.abi().is_wide() { at } else { at as u32 as u64 };
                self.process.code.engine.host(at, Shortcut::Function(f));
            }
        }
        if self.abi() == Abi::Arm32 {
            for (name, d) in crate::functions::DIVISIONS {
                if let Ok(at) = self.system_symbol("libc.so", name) {
                    self.process.code.engine.host(at as u32 as u64, Shortcut::Division(d));
                }
            }
        }
    }

    /// Lets the C library make a thread whose registers and stack a thread of the host then uses.
    pub(crate) fn make_thread(&mut self, task: Arc<Task>) -> Result<Thread, NativeError> {
        let create = self.system_symbol("libc.so", "pthread_create")?;
        let place = (self.abi().sp(&self.cpu) - 512) & !15;
        let before = self.sigmask;
        self.adopt = Some(Adoption { task, made: None });
        let park = self.process.gate_address(gate::PARK);
        let result = self.call(create, &[place, 0, park, 0]);
        self.sigmask = before;
        let made = self.adopt.take().and_then(|a| a.made);
        match (result?, made) {
            (0, Some(mut t)) => match t.run() {
                Exit::Gate(gate::PARK) => Ok(*t),
                other => Err(NativeError::Ended(other)),
            },
            (0, None) => Err(NativeError::Os(Errno::EAGAIN)),
            (e, _) => Err(NativeError::Os(Errno::from_raw(e as i32))),
        }
    }

    /// Ends a context from [`Process::attach`] as the C library does it, with the destructors of thread-local data.
    pub fn detach(mut self) -> Exit {
        self.cpu.x[0] = 0;
        // The function that waits at the gate returns, and the C library ends the thread.
        self.run()
    }

    /// The end of the thread, as the kernel does it.
    pub(crate) fn finish(&mut self) {
        syscall::threads::leave_robust_list(self);
        if self.clear_tid != 0 {
            let at = self.clear_tid;
            self.clear_tid = 0;
            if user::write(at, 0u32).is_ok() {
                let _ = self.process.os().futex_wake(self.host(at) as usize, 1, u32::MAX);
            }
        }
    }
}

impl Drop for Thread {
    fn drop(&mut self) {
        if let Some(deputy) = &self.deputy {
            self.link.cpu.lock().0 = deputy.owner;
            *self.link.forked.lock() = None;
            return;
        }
        // A deputy can still have the registers. No other one comes, because this thread stays inside.
        self.enter();
        let mut threads = self.process.threads.lock();
        self.link.cpu.lock().0 = std::ptr::null_mut();
        threads.remove(&self.link.task.tid());
        self.link.task.set_spare(None);
    }
}
