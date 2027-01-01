//! Signals for a thread that is not in guest code: it runs Java code, or a function of the host that can wait.
//!
//! On a phone the handler interrupts whatever the thread does. The runtime and the host cannot be interrupted at any place, so
//! another thread of the host, the deputy, runs the handler with the stack, the thread register and the other registers that a
//! function keeps. The thread itself goes on meanwhile, and waits for its deputy before it uses any of them again. A collector
//! that stops all threads with signals gets its answer in this way, also from a thread that waits in Java for hours.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::time::Duration;

use bareapk_os::{Task, fault};
use parking_lot::{Condvar, Mutex};

use crate::cpu::Cpu;
use crate::process::{Process, gate};
use crate::signal::{self, AltStack};
use crate::syscall::threads::HOST_STACK;
use crate::thread::{Exit, Thread, ThreadLink};

/// A deputy without work ends after this long.
const PATIENCE: Duration = Duration::from_secs(10);

const INSIDE: u8 = 0;
/// The thread does not use its guest registers.
const OUTSIDE: u8 = 1;
/// A deputy uses them.
const LENT: u8 = 2;

/// Where a thread is, and what a deputy needs to know about it.
#[derive(Default)]
pub(crate) struct Place {
    state: AtomicU8,
    mask: AtomicU64,
    alt_stack: [AtomicU64; 2],
    /// A handler has run, so the mask can be another one.
    has_changed: AtomicBool,
    returned: (Mutex<()>, Condvar),
}

impl Place {
    /// `None` while a deputy works. Else true when the thread was outside until now.
    pub fn try_enter(&self) -> Option<bool> {
        // Only the thread itself sets this value.
        if self.state.load(Ordering::Relaxed) == INSIDE {
            return Some(false);
        }
        let result = self.state.compare_exchange(OUTSIDE, INSIDE, Ordering::SeqCst, Ordering::SeqCst);
        result.is_ok().then_some(true)
    }

    /// Waits until no deputy works.
    pub fn wait(&self) {
        let mut guard = self.returned.0.lock();
        while self.state.load(Ordering::SeqCst) == LENT {
            self.returned.1.wait(&mut guard);
        }
    }

    pub fn leave(&self, mask: u64, alt_stack: AltStack) {
        self.mask.store(mask, Ordering::Relaxed);
        self.alt_stack[0].store(alt_stack.start, Ordering::Relaxed);
        self.alt_stack[1].store(alt_stack.size, Ordering::Relaxed);
        // Either this thread sees a signal behind this, or the sender sees that it is outside.
        self.state.swap(OUTSIDE, Ordering::SeqCst);
    }

    pub fn alt_stack(&self) -> AltStack {
        let [start, size] = [0, 1].map(|i| self.alt_stack[i].load(Ordering::Relaxed));
        AltStack { start, size }
    }

    pub fn mask(&self) -> u64 {
        self.mask.load(Ordering::Relaxed)
    }

    /// The mask that a handler has left since the last call.
    fn new_mask(&self) -> Option<u64> {
        let has_changed = self.has_changed.load(Ordering::Relaxed);
        has_changed.then(|| {
            self.has_changed.store(false, Ordering::Relaxed);
            self.mask()
        })
    }

    fn lend(&self) -> bool {
        self.state.compare_exchange(OUTSIDE, LENT, Ordering::SeqCst, Ordering::SeqCst).is_ok()
    }

    fn give_back(&self) {
        let guard = self.returned.0.lock();
        self.state.store(OUTSIDE, Ordering::SeqCst);
        drop(guard);
        self.returned.1.notify_all();
    }
}

/// What a deputy has beside the state of a usual thread.
pub(crate) struct Deputy {
    /// The number is that of the thread, and the sleep is its own.
    pub task: Arc<Task>,
    /// The registers of the thread.
    pub owner: *mut Cpu,
}

#[derive(Default)]
struct Work {
    waiting: VecDeque<(Arc<Process>, Arc<ThreadLink>)>,
    idle: usize,
    is_over: bool,
}

#[derive(Default)]
struct Shared {
    work: Mutex<Work>,
    changed: Condvar,
}

/// The deputies of a process. They end with this.
#[derive(Default)]
pub(crate) struct Deputies(Arc<Shared>);

impl Drop for Deputies {
    fn drop(&mut self) {
        self.0.work.lock().is_over = true;
        self.0.changed.notify_all();
    }
}

impl Shared {
    fn run(&self) {
        let mut work = self.work.lock();
        while !work.is_over {
            if let Some((process, link)) = work.waiting.pop_front() {
                drop(work);
                serve(&process, &link);
                // The process can end here, and its end needs the lock.
                drop((process, link));
                work = self.work.lock();
                continue;
            }
            work.idle += 1;
            let is_late = self.changed.wait_for(&mut work, PATIENCE).timed_out();
            work.idle -= 1;
            if is_late && work.waiting.is_empty() {
                return;
            }
        }
    }
}

/// True when a signal waits for a thread that is outside, and would do something.
fn has_work(process: &Process, link: &ThreadLink) -> bool {
    let place = &link.place;
    place.state.load(Ordering::SeqCst) == OUTSIDE && signal::effect(process, link, place.mask()).is_some()
}

impl Process {
    /// Lets a deputy run the handlers of a thread when the thread cannot do it itself.
    pub(crate) fn help(self: &Arc<Process>, link: &Arc<ThreadLink>) {
        if !has_work(self, link) {
            return;
        }
        let shared = &self.deputies.0;
        let mut work = shared.work.lock();
        work.waiting.push_back((self.clone(), link.clone()));
        if work.idle >= work.waiting.len() {
            shared.changed.notify_one();
            return;
        }
        let own = shared.clone();
        let run = move || bareapk_mem::with_named_stack(|| own.run());
        let thread = std::thread::Builder::new().name("deputy".into()).stack_size(HOST_STACK);
        if let Err(e) = thread.spawn(run) {
            // The thread runs its handlers when it comes back to guest code.
            work.waiting.pop_back();
            drop(work);
            self.note_missing(format!("a thread for a signal ({e})"));
        }
    }
}

fn serve(process: &Arc<Process>, link: &Arc<ThreadLink>) {
    fault::install();
    let mut is_over = false;
    // A signal that comes at the end finds nobody outside, so there is another look after that.
    while !is_over && has_work(process, link) && link.place.lend() {
        let task = link.task.twin();
        process.os().adopt_thread(task.clone());
        task.begin_turn();
        is_over = true;
        if let Some(mut thread) = Thread::deputy(process, link, &task) {
            is_over = !thread.run_handlers();
            link.place.mask.store(thread.sigmask, Ordering::Relaxed);
            link.place.has_changed.store(true, Ordering::Relaxed);
        }
        task.end_turn();
        process.os().leave_thread();
        link.place.give_back();
    }
}

impl Thread {
    /// Guest code, or this thread for it, uses the registers from now on. True when it did not until now. Then
    /// [`leave`](Self::leave) has to follow.
    pub(crate) fn enter(&mut self) -> bool {
        loop {
            match self.try_enter() {
                Some(was_outside) => return was_outside,
                None => self.link.place.wait(),
            }
        }
    }

    /// The same without a wait. `None` while a deputy works.
    pub(crate) fn try_enter(&mut self) -> Option<bool> {
        if self.deputy.is_some() {
            return Some(false);
        }
        let was_outside = self.link.place.try_enter()?;
        if let Some(mask) = self.link.place.new_mask() {
            self.sigmask = mask;
        }
        Some(was_outside)
    }

    /// The registers stay as they are until [`enter`](Self::enter), except those for results. A handler can run meanwhile. A new
    /// thread is inside.
    pub(crate) fn leave(&mut self) {
        // A child of the app has the stack of its parent for a short time only.
        if self.deputy.is_some() || self.fork.is_some() {
            return;
        }
        self.link.place.leave(self.sigmask, self.alt_stack);
        if self.link.pending.load(Ordering::SeqCst) & !self.sigmask != 0 {
            self.process().help(&self.link);
        }
    }

    /// Runs a function of the host that can wait.
    pub(crate) fn outside<R>(&mut self, f: impl FnOnce(&mut Thread) -> R) -> R {
        self.leave();
        let result = f(self);
        self.enter();
        result
    }

    /// Runs handlers until no signal waits any more. The context is that of a deputy. False when one of them did not come back.
    fn run_handlers(&mut self) -> bool {
        while signal::waiting(self).is_some() {
            // When the handler returns, it comes to the gate.
            let back = self.process().gate_address(gate::RETURN);
            let abi = self.abi();
            let sp = (abi.sp(&self.cpu) - abi.red_zone()) & !15;
            let before = self.cpu.clone();
            abi.set_sp(&mut self.cpu, sp);
            if abi.start_call(&mut self.cpu, back, back).is_err() {
                self.process().note_missing("a stack for the handler of a signal");
                return false;
            }
            match self.run_code() {
                Exit::Gate(gate::RETURN) => {}
                Exit::Process(_) | Exit::Signal { .. } => return false,
                other => {
                    self.process().note_missing(format!("the end of a thread in a handler ({other:?})"));
                    return false;
                }
            }
            let attention = self.cpu.attention;
            *self.cpu = *before;
            self.cpu.attention = attention;
        }
        true
    }
}

/// The registers of a thread that is outside. It writes only the first two of them and the first vector register, for the results
/// of a function of the host, so these stay empty.
///
/// # Safety
/// `from` is there, and its thread is outside.
pub(crate) unsafe fn registers(from: *const Cpu) -> Cpu {
    let mut cpu = Cpu::default();
    // SAFETY: the caller promises it, and nobody writes what is read here.
    unsafe {
        for (i, x) in cpu.x.iter_mut().enumerate().skip(2) {
            *x = (&raw const (*from).x[i]).read();
        }
        for (i, v) in cpu.v.iter_mut().enumerate().skip(1) {
            *v = (&raw const (*from).v[i]).read();
        }
        (cpu.sp, cpu.tpidr) = ((*from).sp, (*from).tpidr);
        (cpu.fpcr, cpu.fpsr) = ((*from).fpcr, (*from).fpsr);
    }
    cpu
}
