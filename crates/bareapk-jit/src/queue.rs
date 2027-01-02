//! Threads that compile what the interpreter asks for.
//!
//! One thread does the work. More come only when a computation waits for its code, and all of them end when there is nothing
//! to do. They have the priority of the others: a thread that the system rarely runs can hold a lock of the memory, and then
//! the app waits for it.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

use bareapk_vm::compiled::ahead::Part;
use bareapk_vm::compiled::{CodeMemory, Compiler, Unit};
use bareapk_vm::{Env, Method, Vm};

use crate::compile::{Cells, Shared, lock};
use crate::recent::{MOMENT, Recent};
use crate::{Options, Refused, Report, profile};

/// Cranelift walks through large methods by recursion.
const STACK: usize = 16 << 20;
/// A thread without work ends after this time, and its memory goes back to the system.
const IDLE: Duration = Duration::from_millis(500);
/// A wish is urgent when the interpreter has noted its method this many times more often than it takes to be compiled. Then
/// it runs all the time, and nothing else is as useful as its code.
const URGENT: u32 = 4;
/// A method has much of the time if one of this many notes is about it, of all or of the current moment.
const MUCH: u32 = 10;
/// The work for quick code of a method is one. This is the work for the code of a method that runs often.
const BETTER: u32 = 6;
/// A maker of a file that saves less than this work for each session costs more to start.
const LEAST: u32 = 20;

impl Options {
    /// How often a method must be seen before it is compiled.
    fn threshold(&self, method: &Method, is_young: bool) -> u32 {
        /// Code that runs for this long is worth any work.
        const MOST: f32 = 10_000.0;
        let least = self.threshold as f32 + method.code_units() as f32 * self.per_unit;
        (least * if is_young { self.patience } else { 1.0 }).min(MOST) as u32
    }
}

pub fn install(vm: &Arc<Vm>, options: Options) -> Result<Keeper, Refused> {
    let shared = Shared::new(vm, Cells::Run(vm.code_memory().clone()), options.rounds, true)?;
    let work = Arc::new(Work {
        shared,
        options,
        state: Mutex::default(),
        changed: Condvar::new(),
        notes: AtomicU32::new(0),
        notes_before: AtomicU32::new(0),
        recent: Recent::new(),
        made: Mutex::default(),
        worked: AtomicU32::new(0),
    });
    if vm.set_compiler(Jit { work: work.clone() }) {
        Ok(Keeper { work })
    } else {
        Err(Refused::Failed("the runtime has a compiler already".into()))
    }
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
    /// How often the interpreter has noted a method, and that number when somebody last asked if it is quiet.
    notes: AtomicU32,
    notes_before: AtomicU32,
    recent: Recent,
    /// The methods that got code, by their numbers.
    made: Mutex<BTreeMap<u32, &'static Method>>,
    /// The work for code that a file for the app can have.
    worked: AtomicU32,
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
        if lock(&self.state).threads == 0 {
            CodeMemory::give_back();
        }
    }

    fn fulfil(&self, vm: &Vm, method: &'static Method, loop_at: Option<u32>) {
        let start = Instant::now();
        // Cranelift panics when it meets a case that it does not expect. The method then stays with the interpreter.
        let work = || self.shared.compile(vm, method, loop_at, self.options.explain);
        let (result, text) = std::panic::catch_unwind(AssertUnwindSafe(work))
            .unwrap_or_else(|_| (Err(Refused::Failed("the compiler panicked".into())), String::new()));
        if result.is_ok() {
            lock(&self.made).insert(method.number(), method);
            if vm.can_have_code_ahead(method) {
                let work = if self.shared.is_often(method.number()) { BETTER } else { 1 };
                self.worked.fetch_add(work, Relaxed);
            }
        }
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
        if state.threads > 0 && (state.threads >= self.options.threads || !state.wishes.iter().any(urgent)) {
            return true;
        }
        let work = self.clone();
        state.threads += 1;
        if bareapk_mem::spawn("compiler", STACK, move || work.run()).is_err() {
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

    fn is_enough(&self, unit: &Unit, times: u32) -> bool {
        times > unit.size() / self.work.options.bytes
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

    fn is_at_work(&self) -> bool {
        let state = lock(&self.work.state);
        !state.wishes.is_empty() || state.threads > state.idle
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
        let notes = self.work.notes.fetch_add(1, Relaxed) + 1;
        // A young program that spends its time in few methods does not start any more. It computes.
        let is_much = || {
            heat.saturating_mul(MUCH) >= notes || self.work.recent.note(method.number(), notes) >= MOMENT / MUCH
        };
        heat >= self.work.options.threshold(method, notes < self.work.options.young && !is_much())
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

/// Keeps what the compiler of a runtime has made, for the next start of the same app.
#[derive(Clone)]
pub struct Keeper {
    work: Arc<Work>,
}

impl Keeper {
    /// True if the interpreter had little to do since the last question. This needs nothing of the runtime, which can sleep.
    pub fn is_quiet(&self) -> bool {
        /// The interpreter notes a method about each 3 us, so this is a hundredth of a second.
        const FEW: u32 = 3000;
        let now = self.work.notes.load(Relaxed);
        now.wrapping_sub(self.work.notes_before.swap(now, Relaxed)) < FEW
    }

    /// True if the compiler has worked so much that the answer of [`has_news`](Keeper::has_news) can be yes. This needs nothing of
    /// the runtime, which can sleep.
    pub fn has_worked(&self) -> bool {
        self.work.worked.load(Relaxed) >= LEAST
    }

    /// True if a new file for the app pays, because it saves the sessions after this one more work than it costs.
    pub fn has_news(&self, env: &Env) -> bool {
        /// So many sessions pay for the file.
        const SESSIONS: usize = 20;
        let (vm, work) = (env.vm(), |is_often: bool| if is_often { BETTER as usize } else { 1 });
        let known: HashSet<u32> = vm.methods_ahead(Part::App).iter().map(|m| m.number()).collect();
        let often: HashSet<u32> = vm.seen_ahead(Part::App).into_iter().map(|(number, _)| number).collect();
        let saved = |(n, _): (&u32, _)| {
            let is_often = self.work.shared.is_often(*n);
            let is_there = known.contains(n) && (often.contains(n) || !is_often);
            if is_there { 0 } else { work(is_often) }
        };
        let saves: usize = self.worth_code(env).iter().filter(|(_, m)| vm.can_have_code_ahead(m)).map(saved).sum();
        let costs = saves + known.iter().map(|n| work(often.contains(n))).sum::<usize>();
        saves >= LEAST as usize && saves * SESSIONS >= costs
    }

    /// The methods that the compiler has worked for in this session and in those before it, with all that their code has seen,
    /// for [`make_kept`](crate::ahead::make_kept).
    pub fn notes(&self, env: &Env) -> String {
        self.write_notes(env, lock(&self.work.made).clone())
    }

    /// The same with the methods that the interpreter has noted several times. Most code of the start of an app ends before the
    /// compiler would pay, but costs nothing when a file has it.
    pub fn notes_of_start(&self, env: &Env) -> String {
        self.write_notes(env, self.worth_code(env))
    }

    /// The methods that have code from this session, those that the interpreter has noted several times, and in the first
    /// session of an app those that it has run several times. A method that runs rarely is slow in the interpreter too, because
    /// nothing of it is in the caches of the processor, and the way there from machine code is long.
    fn worth_code(&self, env: &Env) -> BTreeMap<u32, &'static Method> {
        /// The interpreter notes a method about each 3 us, so this one has run for some microseconds.
        const TIMES: u32 = 3;
        /// Methods that run only once or twice, such as class initializers, are many and large.
        const RUNS: u32 = 3;
        let mut methods = lock(&self.work.made).clone();
        let counted = env.vm().counted_methods(|c| c.noted >= TIMES || c.runs >= RUNS);
        methods.extend(counted.into_iter().map(|(m, _)| (m.number(), m)));
        env.safepoint();
        methods
    }

    fn write_notes(&self, env: &Env, mut methods: BTreeMap<u32, &'static Method>) -> String {
        let vm = env.vm();
        methods.extend(vm.methods_ahead(Part::App).into_iter().map(|m| (m.number(), m)));
        let mut seen = self.work.shared.all_seen();
        for (method, calls) in vm.seen_ahead(Part::App) {
            seen.entry(method).or_insert_with(|| Arc::new(calls.into_iter().collect()));
        }
        profile::write(env, &methods.into_values().collect::<Vec<_>>(), &seen)
    }
}
