//! Threads that compile what the interpreter asks for.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::Instant;

use bareapk_vm::compiled::Compiler;
use bareapk_vm::{Env, Method, Vm};

use crate::compile::{Shared, lock};
use crate::{Options, Refused, Report};

/// Cranelift walks through large methods by recursion.
const STACK: usize = 16 << 20;

pub fn install(vm: &Arc<Vm>, options: Options) -> Result<(), Refused> {
    let shared = Arc::new(Shared::new(vm.code_memory().clone(), vm.object_class(), vm.starts())?);
    let jit = Jit { shared, queue: Arc::default(), threads: Mutex::default(), options };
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
struct Queue {
    /// The wishes, and true at the end.
    state: Mutex<(VecDeque<Wish>, bool)>,
    ready: Condvar,
}

struct Jit {
    shared: Arc<Shared>,
    queue: Arc<Queue>,
    threads: Mutex<Vec<std::thread::JoinHandle<()>>>,
    options: Options,
}

fn fulfil(shared: &Shared, options: &Options, vm: &Vm, method: &'static Method, loop_at: Option<u32>) {
    let start = Instant::now();
    let (result, text) = shared.compile(vm, method, loop_at, options.explain);
    if let Some(report) = &options.report {
        report(Report { method: method.full_name(), loop_at, result, time: start.elapsed(), text });
    }
}

impl Jit {
    fn work(shared: &Shared, options: &Options, queue: &Queue) {
        loop {
            let guard = lock(&queue.state);
            let waiting = queue.ready.wait_while(guard, |s| s.0.is_empty() && !s.1);
            let mut state = waiting.unwrap_or_else(|e| e.into_inner());
            if state.1 {
                return;
            }
            // The hottest one first, because others can wait. Of two equal ones, the first.
            let hottest = (0..state.0.len()).rev().max_by_key(|i| state.0[*i].method.heat());
            let Some(wish) = hottest.and_then(|i| state.0.remove(i)) else { continue };
            drop(state);
            // SAFETY: the runtime waits for this thread before it goes away.
            fulfil(shared, options, unsafe { &*wish.vm }, wish.method, wish.loop_at);
            if let Some(done) = wish.done {
                // Nobody listens any more if the thread has ended meanwhile.
                let _ = done.send(());
            }
        }
    }

    /// Starts the threads when there is work for them the first time. False if there is none.
    fn start(&self) -> bool {
        let mut threads = lock(&self.threads);
        while threads.len() < self.options.threads.max(1) {
            let (shared, queue, options) = (self.shared.clone(), self.queue.clone(), self.options.clone());
            let work = move || Jit::work(&shared, &options, &queue);
            match std::thread::Builder::new().name("compiler".into()).stack_size(STACK).spawn(work) {
                Ok(t) => threads.push(t),
                // Without a thread, the interpreter runs all code.
                Err(_) => break,
            }
        }
        !threads.is_empty()
    }
}

impl Compiler for Jit {
    fn request(&self, env: &Env, method: &'static Method, loop_at: Option<u32>) {
        let (sender, receiver) = mpsc::channel();
        let done = self.options.wait.then_some(sender);
        let wait = done.is_some();
        lock(&self.queue.state).0.push_back(Wish { vm: Arc::as_ptr(env.vm()), method, loop_at, done });
        self.queue.ready.notify_one();
        if self.start() && wait {
            // An error means that the thread has ended. Then the interpreter goes on.
            let _ = env.blocking(|| receiver.recv());
        }
    }

    fn period(&self) -> i32 {
        self.options.period
    }

    fn threshold(&self) -> u32 {
        self.options.threshold
    }
}

impl Drop for Jit {
    fn drop(&mut self) {
        lock(&self.queue.state).1 = true;
        self.queue.ready.notify_all();
        for t in lock(&self.threads).drain(..) {
            // A panic of the thread was printed where it happened, and the runtime works without it.
            drop(t.join());
        }
    }
}

