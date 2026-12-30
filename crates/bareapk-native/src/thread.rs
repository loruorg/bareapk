//! Guest threads. Each one is a thread of the host that runs guest code.

use std::sync::Arc;
use std::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, Ordering};

use bareapk_os::abi::PROT_EXEC;
use bareapk_os::{Errno, Os, Task};
use parking_lot::Mutex;

use crate::a64::cpu::{Cpu, Stop};
use crate::a64::engine::Engine;
use crate::a64::interp::memory::MISALIGNED_ATOMIC;
use crate::elf::Symbol;
use crate::process::{HWCAP, NativeError, Process, gate};
use crate::signal::{self, AltStack, Info};
use crate::{syscall, user};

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
    /// The flag in the registers of the thread that makes it leave guest code. Null when the thread is gone.
    attention: AtomicPtr<u32>,
}

impl ThreadLink {
    /// Makes the thread look at its signals and at the end of the process.
    pub fn poke(&self) {
        self.look_up();
        self.task.interrupt();
    }

    /// Makes the thread leave guest code for a moment, and does not wake it when it waits.
    pub(crate) fn look_up(&self) {
        let p = self.attention.load(Ordering::Acquire);
        if !p.is_null() {
            // SAFETY: `Thread::drop` clears the pointer while it holds the list of threads, through which every caller goes.
            unsafe { AtomicU32::from_ptr(p) }.store(1, Ordering::Release);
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
            attention: AtomicPtr::new(&raw mut cpu.attention),
            task,
        });
        process.threads.lock().insert(link.task.tid(), link.clone());
        Thread {
            cpu,
            engine: Engine::default(),
            process,
            link,
            sigmask: 0,
            saved_mask: None,
            alt_stack: AltStack::default(),
            clear_tid: 0,
            robust_list: 0,
            adopt: None,
            jni: Default::default(),
        }
    }

    pub fn process(&self) -> &Arc<Process> {
        &self.process
    }

    pub fn os(&self) -> &Arc<Os> {
        self.process.os()
    }

    pub fn tid(&self) -> i32 {
        self.link.task.tid()
    }

    /// Runs guest code until it reaches a gate or ends.
    pub fn run(&mut self) -> Exit {
        loop {
            self.process.wait_for_thaw();
            if self.process.exit_code().is_some() {
                return Exit::Process(self.process.exit_code().unwrap_or(0));
            }
            if let Err(e) = signal::deliver(self) {
                return e;
            }
            let process = &*self.process;
            let runnable = |pc: u64| process.os().memory().any(pc as usize, 1, PROT_EXEC);
            let stop = match self.engine.run(&mut self.cpu, &process.engine, BUDGET, &runnable) {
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
                Stop::Changed(at) => self.process.engine.invalidate(at..at + 64),
                Stop::Service => {
                    if let Some(e) = syscall::enter(self) {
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
                Stop::Undefined => {
                    if let Err(e) = signal::illegal(self) {
                        return e;
                    }
                }
            }
        }
    }

    /// Calls a guest function with up to eight integer arguments, and returns `x0`. Everything else in the registers is as
    /// before when it comes back.
    pub fn call(&mut self, function: u64, arguments: &[u64]) -> Result<u64, Exit> {
        debug_assert!(arguments.len() <= 8);
        self.call_with(function, |cpu| cpu.x[..arguments.len()].copy_from_slice(arguments))
            .map(|cpu| cpu.x[0])
    }

    /// Calls a guest function whose arguments `setup` puts into the registers and onto the stack. Returns the registers at the
    /// return of the function.
    pub fn call_with(&mut self, function: u64, setup: impl FnOnce(&mut Cpu)) -> Result<Cpu, Exit> {
        let saved = self.cpu.clone();
        // Functions without a frame may use the 128 bytes below the stack pointer.
        self.cpu.sp = (self.cpu.sp - 128) & !15;
        setup(&mut self.cpu);
        self.cpu.x[30] = self.process.gate_address(gate::RETURN);
        self.cpu.x[29] = 0;
        self.cpu.pc = function;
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
                // The second argument has the size of itself and both words of the processor's abilities.
                let place = (self.cpu.sp - 512) & !15;
                user::write(place, [24, HWCAP, 0])?;
                self.call_with(resolver, |c| {
                    c.sp = place;
                    (c.x[0], c.x[1]) = (HWCAP | 1 << 62, place);
                })?
                .x[0]
            }
        };
        self.process.remember_symbol(library, name, address);
        Ok(address)
    }

    /// Lets the C library make a thread whose registers and stack a thread of the host then uses.
    pub(crate) fn make_thread(&mut self, task: Arc<Task>) -> Result<Thread, NativeError> {
        let create = self.system_symbol("libc.so", "pthread_create")?;
        let place = (self.cpu.sp - 512) & !15;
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
                let _ = self.os().futex_wake(at as usize, 1, u32::MAX);
            }
        }
    }
}

impl Drop for Thread {
    fn drop(&mut self) {
        let mut threads = self.process.threads.lock();
        self.link.attention.store(std::ptr::null_mut(), Ordering::Release);
        threads.remove(&self.link.task.tid());
    }
}
