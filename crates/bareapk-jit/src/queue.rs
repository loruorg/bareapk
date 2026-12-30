//! Threads that compile what the interpreter asks for.
//!
//! One thread does the work. More come only when a computation waits for its code, and all of them end when there is nothing
//! to do. They have the priority of the others: a thread that the system rarely runs can hold a lock of the memory, and then
//! the app waits for it.

use std::collections::VecDeque;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

use bareapk_vm::compiled::{Compiler, Unit};
use bareapk_vm::{Env, Method, Vm};

use crate::compile::{Cells, Shared, lock};
use crate::{Options, Refused, Report};

/// Cranelift walks through large methods by recursion.
const STACK: usize = 16 << 20;
/// A thread without work ends after this time, and its memory goes back to the system.
const IDLE: Duration = Duration::from_millis(500);
/// A wish is urgent when the interpreter has noted its method this many times more often than it takes to be compiled. Then
/// it runs all the time, and nothing else is as useful as its code.
const URGENT: u32 = 4;

impl Options {
    /// How often a method must be seen before it is compiled.
    fn threshold(&self, method: &Method, is_young: bool) -> u32 {
        /// Code that runs for this long is worth any work.
        const MOST: f32 = 10_000.0;
        let least = self.threshold as f32 + method.code_units() as f32 * self.per_unit;
        (least * if is_young { self.patience } else { 1.0 }).min(MOST) as u32
    }
}

pub fn install(vm: &Arc<Vm>, options: Options) -> Result<(), Refused> {
    let shared = Shared::new(Cells::Run(vm.code_memory().clone()), vm.object_class(), options.rounds)?;
    let jit = Jit { work: Arc::new(Work { shared, options, state: Mutex::default(), changed: Condvar::new(), notes: AtomicU32::new(0) }) };
    if vm.set_compiler(jit) { Ok(()) } else { Err(Refused::Failed("the runtime has a compiler already".into())) }
}

/// A method or loop that waits for a thread.
struct Wish {
    vm: *const Vm,
    method: &'static Method,
    loop_at: Option<u32>,
    /// The thread that asked waits for a message here.
    done: Option<mpsc::Sender<()>>,
}

// SAFETY: the runtime drops the compiler first, and that waits for the threads that use the pointer.
unsafe impl Send for Wish {}

#[derive(Default)]
struct State {
    wishes: VecDeque<Wish>,
    /// The runtime ends.
    stopped: bool,
    threads: usize,
    /// Threads that wait for a wish.
    idle: usize,
}

struct Work {
    shared: Shared,
    options: Options,
    state: Mutex<State>,
    changed: Condvar,
    /// How often the interpreter has noted a method.
    notes: AtomicU32,
}

struct Jit {
    work: Arc<Work>,
}

impl Work {
    /// The hottest wish, because others can wait. Of two equal ones, the first. None after some time without one.
    fn next(&self) -> Option<Wish> {
        let mut state = lock(&self.state);
        state.idle += 1;
        let empty = |s: &mut State| s.wishes.is_empty() && !s.stopped;
        let (mut state, _) =
            self.changed.wait_timeout_while(state, IDLE, empty).unwrap_or_else(|e| e.into_inner());
        state.idle -= 1;
        let hottest = (0..state.wishes.len()).rev().max_by_key(|i| state.wishes[*i].method.heat());
        let wish = hottest.filter(|_| !state.stopped).and_then(|i| state.wishes.remove(i));
        if wish.is_none() {
            // In the same step as the look at the list, so that who adds a wish knows if it needs a new thread.
            state.threads -= 1;
            self.changed.notify_all();
        }
        wish
    }

    fn run(&self) {
        while let Some(wish) = self.next() {
            // SAFETY: the runtime waits for this thread before it goes away.
            self.fulfil(unsafe { &*wish.vm }, wish.method, wish.loop_at);
            if let Some(done) = wish.done {
                // Nobody listens any more if the thread has ended meanwhile.
                let _ = done.send(());
            }
        }
    }

    fn fulfil(&self, vm: &Vm, method: &'static Method, loop_at: Option<u32>) {
        let start = Instant::now();
        // Cranelift panics when it meets a case that it does not expect. The method then stays with the interpreter.
        let work = || self.shared.compile(vm, method, loop_at, self.options.explain);
        let (result, text) = std::panic::catch_unwind(AssertUnwindSafe(work))
            .unwrap_or_else(|_| (Err(Refused::Failed("the compiler panicked".into())), String::new()));
        if let Some(report) = &self.options.report {
            report(Report { method: method.full_name(), loop_at, result, time: start.elapsed(), text });
        }
    }

    /// Starts a thread if the wishes need one. False if there is none at all.
    fn staff(self: &Arc<Self>) -> bool {
        let mut state = lock(&self.state);
        if state.idle > 0 || state.stopped {
            return state.threads > 0;
        }
        let urgent = |w: &Wish| {
            w.done.is_some() || w.method.times_noted() / URGENT >= self.options.threshold(w.method, false)
        };
        if state.threads > 0
            && (state.threads >= self.options.threads || !state.wishes.iter().any(urgent)) {
            return true;
        }
        let work = self.clone();
        state.threads += 1;
        let thread = std::thread::Builder::new().name("compiler".into()).stack_size(STACK);
        if thread.spawn(move || work.run()).is_err() {
            state.threads -= 1;
        }
        // Without a thread, the interpreter runs all code.
        state.threads > 0
    }
}

/// Numbers without a pattern out of those of methods.
fn scatter(n: u32) -> u32 {
    let n = (n >> 3).wrapping_mul(0x9e37_79b1);
    (n ^ n >> 15).wrapping_mul(0x85eb_ca77) >> 16
}

impl Compiler for Jit {
    fn request(&self, env: &Env, method: &'static Method, loop_at: Option<u32>) {
        let (sender, receiver) = mpsc::channel();
        let done = self.work.options.wait.then_some(sender);
        let wait = done.is_some();
        lock(&self.work.state).wishes.push_back(Wish { vm: Arc::as_ptr(env.vm()), method, loop_at, done });
        self.work.changed.notify_one();
        if self.work.staff() && wait {
            // An error means that the thread has ended. Then the interpreter goes on.
            let _ = env.blocking(|| receiver.recv());
        }
    }

    fn improve(&self, env: &Env, method: &'static Method, unit: &'static Unit, loop_at: Option<u32>) {
        if self.work.options.threads == 0 {
            return;
        }
        self.work.shared.learn(env.vm(), method, unit);
        // The activation that counted needs its loop first.
        loop_at.into_iter().for_each(|pc| self.request(env, method, Some(pc)));
        self.request(env, method, None);
    }

    fn remind(&self) {
        self.work.staff();
    }

    fn period(&self) -> i32 {
        self.work.options.period
    }

    fn is_worth(&self, method: &Method, heat: u32) -> bool {
        if self.work.options.threads == 0 {
            return false;
        }
        if self.work.options.seed != 0 && scatter(method.number() ^ self.work.options.seed) & 1 != 0 {
            return false;
        }
        let is_young = self.work.notes.fetch_add(1, Relaxed) < self.work.options.young;
        heat >= self.work.options.threshold(method, is_young)
    }
}

impl Drop for Jit {
    fn drop(&mut self) {
        let mut state = lock(&self.work.state);
        state.stopped = true;
        self.work.changed.notify_all();
        while state.threads > 0 {
            state = self.work.changed.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }
}
