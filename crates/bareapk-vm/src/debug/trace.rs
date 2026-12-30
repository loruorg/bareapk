//! Method traces of `android.os.Debug`, in the format that Android Studio reads.
//!
//! A trace has an event for the start and the end of each call. With samples, a thread looks at all stacks again and again,
//! and what is new or gone since the last look makes the events. That costs little, and short calls are not in it. Without
//! samples the interpreter tells each call of bytecode. Then all methods run in the interpreter while the trace goes on, and
//! the time of native methods belongs to their callers.

use std::collections::{BTreeMap, HashMap};
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::User;
use super::halt::lock;
use crate::class::Method;
use crate::{Env, Vm};

/// What `Debug.startMethodTracing` takes without a size.
const USUAL: usize = 8 << 20;
/// Bytes of an event: the thread, the method with the kind of the event, and the time.
const EVENT: usize = 10;
const ENTER: u32 = 0;
const LEAVE: u32 = 1;
/// The format with one clock, which is that of the wall here.
const VERSION: u16 = 2;
const HEAD: usize = 32;

/// How a trace gets its events.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Mode {
    Calls,
    Samples(Duration),
}

pub(crate) struct Trace {
    mode: Mode,
    start: Instant,
    events: Vec<u8>,
    most: usize,
    is_full: bool,
    methods: BTreeMap<u32, &'static Method>,
    threads: BTreeMap<u16, String>,
    /// The stacks at the last look, the oldest method first.
    stacks: HashMap<u32, Vec<&'static Method>>,
    /// The thread that takes samples ends when this is true.
    is_over: Arc<AtomicBool>,
}

/// The trace that goes on now.
#[derive(Default)]
pub(crate) struct Tracing(Mutex<Option<Trace>>);

impl Trace {
    fn new(mode: Mode, size: usize) -> Trace {
        let most = if size == 0 { USUAL } else { size };
        Trace {
            mode,
            start: Instant::now(),
            events: Vec::new(),
            most: most.saturating_sub(HEAD),
            is_full: false,
            methods: BTreeMap::new(),
            threads: BTreeMap::new(),
            stacks: HashMap::new(),
            is_over: Arc::default(),
        }
    }

    fn note(&mut self, thread: &Env, method: &'static Method, kind: u32) {
        if self.events.len() + EVENT > self.most {
            self.is_full = true;
            return;
        }
        let (id, time) = (thread.tid() as u16, self.start.elapsed().as_micros() as u32);
        self.threads.entry(id).or_insert_with(|| lock(&thread.shared.name).clone());
        self.methods.insert(method.id, method);
        self.events.extend(id.to_le_bytes());
        // Methods lie at multiples of eight, so the lowest bits are free.
        self.events.extend((method.id | kind).to_le_bytes());
        self.events.extend(time.to_le_bytes());
    }

    /// Notes what has changed on the stack of a stopped thread since the last look.
    fn look(&mut self, thread: &Env) {
        let mut now: Vec<&'static Method> = thread.frames().map(|f| f.0).collect();
        now.reverse();
        let before = self.stacks.remove(&thread.tid()).unwrap_or_default();
        let same = now.iter().zip(&before).take_while(|(a, b)| std::ptr::eq(**a, **b)).count();
        before[same..].iter().rev().for_each(|m| self.note(thread, m, LEAVE));
        now[same..].iter().for_each(|m| self.note(thread, m, ENTER));
        self.stacks.insert(thread.tid(), now);
    }

    /// The whole file: a text about the methods and threads, and then the events.
    fn write(&self, pid: i32, to: &mut impl Write) -> io::Result<()> {
        writeln!(to, "*version\n{VERSION}\ndata-file-overflow={}\nclock=wall", self.is_full)?;
        writeln!(to, "elapsed-time-usec={}", self.start.elapsed().as_micros())?;
        writeln!(to, "num-method-calls={}\nclock-call-overhead-nsec=0", self.events.len() / EVENT)?;
        writeln!(to, "vm=art\npid={pid}\n*threads")?;
        for (id, name) in &self.threads {
            writeln!(to, "{id}\t{name}")?;
        }
        writeln!(to, "*methods")?;
        for (id, m) in &self.methods {
            let file = m.class().source_file().unwrap_or_default();
            writeln!(to, "{id:#x}\t{}\t{}\t{}\t{file}", m.class().name(), m.name(), m.descriptor())?;
        }
        writeln!(to, "*end")?;
        let mut head = b"SLOW".to_vec();
        head.extend(VERSION.to_le_bytes());
        head.extend((HEAD as u16).to_le_bytes());
        // The events count from the start of the trace.
        head.extend(0u64.to_le_bytes());
        head.resize(HEAD, 0);
        to.write_all(&head)?;
        to.write_all(&self.events)?;
        to.flush()
    }
}

impl Env {
    /// Starts a trace with this many bytes at most, or as many as usual for zero. Nothing happens if one goes on already.
    pub(crate) fn start_trace(&self, mode: Mode, size: usize) -> io::Result<()> {
        let vm = self.vm();
        {
            let mut now = lock(&vm.debug.trace.0);
            if now.is_some() {
                return Ok(());
            }
            *now = Some(Trace::new(mode, size));
        }
        match mode {
            Mode::Calls => {
                self.use_interpreter(User::Trace);
                self.with_all_stopped(|all| all.iter().for_each(|t| t.fuel.set(0)));
                self.fuel.set(0);
                Ok(())
            }
            Mode::Samples(every) => {
                let over = lock(&vm.debug.trace.0).as_ref().map(|t| t.is_over.clone()).unwrap_or_default();
                let vm = vm.clone();
                let thread = std::thread::Builder::new().name("samples".into());
                let started = thread.spawn(move || {
                    while !over.load(Relaxed) {
                        vm.take_sample();
                        std::thread::sleep(every);
                    }
                });
                started.map(drop).inspect_err(|_| *lock(&self.vm().debug.trace.0) = None)
            }
        }
    }

    /// Ends the trace and gives the file. None if there is no trace.
    pub(crate) fn end_trace(&self) -> Option<Vec<u8>> {
        let vm = self.vm();
        let trace = lock(&vm.debug.trace.0).take()?;
        trace.is_over.store(true, Relaxed);
        if trace.mode == Mode::Calls {
            self.leave_interpreter(User::Trace);
        }
        let mut file = Vec::new();
        // Writing to memory cannot fail.
        let _ = trace.write(vm.os().getpid(), &mut file);
        Some(file)
    }

    /// 0 without a trace, 1 for one with all calls, and 2 for one with samples.
    pub(crate) fn trace_mode(&self) -> i32 {
        match lock(&self.vm().debug.trace.0).as_ref().map(|t| t.mode) {
            None => 0,
            Some(Mode::Calls) => 1,
            Some(Mode::Samples(_)) => 2,
        }
    }

    /// True if the trace wants to know each call.
    pub(super) fn traces_calls(&self) -> bool {
        lock(&self.vm().debug.trace.0).as_ref().is_some_and(|t| t.mode == Mode::Calls)
    }

    pub(super) fn trace_call(&self, method: &'static Method, starts: bool) {
        if let Some(trace) = lock(&self.vm().debug.trace.0).as_mut().filter(|t| t.mode == Mode::Calls) {
            trace.note(self, method, if starts { ENTER } else { LEAVE });
        }
    }
}

impl Vm {
    /// Works from any thread of the host.
    fn take_sample(&self) {
        let world = lock(&self.threads.world);
        let stopped = self.stop_world(None, world);
        if let Some(trace) = lock(&self.debug.trace.0).as_mut() {
            stopped.others.iter().filter(|t| !t.peer.get().is_null()).for_each(|t| trace.look(t));
        }
    }
}
