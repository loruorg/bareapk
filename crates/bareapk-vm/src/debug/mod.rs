//! A debugger over the Java Debug Wire Protocol, as `jdb` and development environments speak it.
//!
//! [`Vm::serve_debugger`] answers one of them on the thread that calls it. A session without a debugger pays nothing, and a
//! program that only watches (it sends the packets of the platform's `ddmc` package) changes nothing either. With the first
//! request that can stop code, all methods go back to the interpreter, which has their values in registers that others can
//! read. Machine code that is active then goes on until it returns.
//!
//! - [`patch`] marks places in methods, and [`step`] goes through them.
//! - [`halt`] holds threads, and [`invoke`] lets a held one run a method.
//! - [`events`] has the requests and what threads tell.
//! - [`trace`] writes which methods run when, for `android.os.Debug`.
//! - The commands are in `machine`, `types`, `objects` and `threads`.
//!
//! What the protocol has as optional and this runtime cannot do is false in the list of capabilities: watching fields,
//! exchanging classes, leaving a method early, and lists of monitors.

mod events;
mod halt;
mod ids;
mod invoke;
mod machine;
mod objects;
mod patch;
mod step;
mod threads;
pub(crate) mod trace;
mod types;
mod wire;

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, RwLock};

use crate::class::{Class, Kind, Method};
use crate::interp::frame::{Frame, WATCHED};
use crate::interp::unwind::handler_without_code;
use crate::mem::space::LEAVE;
use crate::object::Ref;
use crate::thread::POLL_MOVED;
use crate::{Env, Vm};
pub(crate) use halt::Held;
use halt::lock;
use ids::Ids;
pub(crate) use patch::BREAK;
use wire::{Fault, HANDSHAKE, In, Out, Result};

/// Who wants all bytecode to run in the interpreter.
#[derive(Clone, Copy)]
enum User {
    Debugger = 1,
    Trace = 2,
}

/// What a runtime has for its debugger.
#[derive(Default)]
pub(crate) struct Debug {
    /// The bits of the [`User`]s.
    users: AtomicU32,
    trace: trace::Tracing,
    session: RwLock<Option<Arc<Session>>>,
    /// The number of the thread that answers the debugger.
    own: AtomicU32,
    patches: patch::Patches,
    /// How often all threads were stopped.
    all: AtomicU32,
    /// When the debugger last said something, in milliseconds of the runtime's clock.
    asked: AtomicI64,
    /// Whoever tells the debugger something has it.
    turn: Mutex<()>,
    gate: Mutex<()>,
    changed: Condvar,
}

impl Debug {
    #[inline(always)]
    pub fn is_on(&self) -> bool {
        self.users.load(Relaxed) != 0
    }

    fn is_own(&self, thread: u32) -> bool {
        self.own.load(Relaxed) == thread
    }

    fn session(&self) -> Option<Arc<Session>> {
        self.session.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// A connection with a debugger.
pub(crate) struct Session {
    to: Mutex<Box<dyn Write + Send>>,
    /// The number of the last packet that the runtime sent on its own.
    sent: AtomicU32,
    ids: Mutex<Ids>,
    requests: Mutex<Vec<events::Request>>,
    last_request: AtomicU32,
}

impl Session {
    fn ids(&self) -> MutexGuard<'_, Ids> {
        lock(&self.ids)
    }

    fn reply(&self, env: &Env, packet: u32, result: &Result<Out>) {
        // When the other side is gone, the thread that reads finds the end of the stream.
        let _ = env.blocking(|| wire::write_reply(&mut *lock(&self.to), packet, result));
    }

    fn send_command(&self, env: &Env, set: u8, number: u8, data: &Out) {
        let id = self.sent.fetch_add(1, Relaxed);
        // As above.
        let _ = env.blocking(|| wire::write_command(&mut *lock(&self.to), id, set, number, data));
    }
}

/// What a command leads to.
enum Answer {
    Now(Out),
    /// Another thread answers when it is done.
    Later,
    /// The answer goes out, and then the connection ends.
    Last(Out),
}

impl Vm {
    /// Answers a debugger until the connection ends. The error says that there is one already, or why the connection broke.
    pub fn serve_debugger(
        self: &Arc<Self>,
        mut from: impl Read,
        mut to: impl Write + Send + 'static,
    ) -> io::Result<()> {
        let mut hello = [0; HANDSHAKE.len()];
        from.read_exact(&mut hello)?;
        if &hello != HANDSHAKE {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "this is no debugger"));
        }
        let env = self.attach_java("ADB-JDWP Connection Control Thread", true)?;
        let session = Arc::new(Session {
            to: Mutex::new(Box::new(io::sink())),
            sent: AtomicU32::new(1),
            ids: Mutex::default(),
            requests: Mutex::default(),
            last_request: AtomicU32::new(0),
        });
        {
            let mut now = self.debug.session.write().unwrap_or_else(|e| e.into_inner());
            if now.is_some() {
                return Err(io::Error::new(io::ErrorKind::AddrInUse, "there is a debugger already"));
            }
            self.debug.own.store(env.tid(), Relaxed);
            *now = Some(session.clone());
        }
        let result = env.blocking(|| to.write_all(HANDSHAKE)).and_then(|()| {
            *lock(&session.to) = Box::new(to);
            session.run(&env, &mut from)
        });
        env.end_debugger(&session);
        result
    }

    /// True while a debugger is connected.
    pub fn has_debugger(&self) -> bool {
        self.debug.session().is_some()
    }

    /// Milliseconds since the debugger last said something. Below zero without one.
    pub(crate) fn debugger_rests(&self) -> i64 {
        let now = self.nano_time() / 1_000_000;
        if self.has_debugger() { now - self.debug.asked.load(Relaxed) } else { -1 }
    }
}

impl Session {
    fn run(self: &Arc<Self>, env: &Env, from: &mut impl Read) -> io::Result<()> {
        self.tell_life(env, true, env.main_thread());
        while let Some(command) = env.blocking(|| wire::read_command(from))? {
            env.vm().debug.asked.store(env.vm().nano_time() / 1_000_000, Relaxed);
            let _scope = env.fresh.begin(true);
            let mut data = In(&command.data);
            let result = self.answer(env, command.set, command.number, command.id, &mut data);
            // Nothing that a command does leaves an exception.
            env.exception.set(Ref::NULL);
            match result {
                Ok(Answer::Now(out)) => self.reply(env, command.id, &Ok(out)),
                Ok(Answer::Later) => {}
                Ok(Answer::Last(out)) => {
                    self.reply(env, command.id, &Ok(out));
                    return Ok(());
                }
                Err(fault) => self.reply(env, command.id, &Err(fault)),
            }
        }
        Ok(())
    }

    fn answer(
        self: &Arc<Self>,
        env: &Env,
        set: u8,
        number: u8,
        packet: u32,
        data: &mut In,
    ) -> Result<Answer> {
        match set {
            1 => self.machine(env, number, data),
            2..=6 => self.types(env, set, number, packet, data),
            9 | 10 | 13 | 14 | 17 => self.objects(env, set, number, packet, data),
            11 | 12 | 16 => self.threads(env, set, number, data).map(Answer::Now),
            15 => self.requests(env, number, data).map(Answer::Now),
            199 if number == 1 => self.chunk(env, data).map(Answer::Now),
            _ => Err(Fault::NotImplemented),
        }
    }
}

// --- What the interpreter and the linker ask ---

impl Env {
    /// Lets all methods run in the interpreter from their next call on.
    fn use_interpreter(&self, user: User) {
        let vm = self.vm();
        if vm.debug.users.fetch_or(user as u32, SeqCst) != 0 {
            return;
        }
        self.with_all_stopped(|_| {
            let classes = vm.classes();
            for m in classes.iter().flat_map(|c| c.methods()).filter(|m| m.kind() == Kind::Compiled as u8) {
                m.compiled.store(LEAVE, Release);
                m.kind.store(Kind::Bytecode as u8, Release);
            }
        });
    }

    /// Methods use their machine code again when nobody wants the interpreter any more.
    fn leave_interpreter(&self, user: User) {
        let vm = self.vm();
        if vm.debug.users.load(SeqCst) != user as u32 {
            vm.debug.users.fetch_and(!(user as u32), SeqCst);
            return;
        }
        self.with_all_stopped(|_| {
            vm.debug.users.fetch_and(!(user as u32), SeqCst);
            let classes = vm.classes();
            for m in classes.iter().flat_map(|c| c.methods()).filter(|m| m.kind() == Kind::Bytecode as u8) {
                if let Some(unit) = vm.unit_at(m.unit.load(Relaxed)) {
                    vm.enter(m, unit);
                }
            }
        });
    }

    /// Forgets the debugger: all threads go on.
    fn end_debugger(&self, session: &Session) {
        let vm = self.vm();
        for request in std::mem::take(&mut *lock(&session.requests)) {
            session.undo(self, &request);
        }
        for thread in vm.threads.all() {
            self.end_step(&thread.held, None);
        }
        self.release_for_good();
        self.leave_interpreter(User::Debugger);
        *vm.debug.session.write().unwrap_or_else(|e| e.into_inner()) = None;
        vm.debug.own.store(0, Relaxed);
    }

    /// The interpreter is at an instruction of a copy that stands for another one. Gives the unit of that one.
    #[cold]
    #[inline(never)]
    pub(crate) fn at_break(&self) -> u16 {
        let place = self.frames().next();
        // The interpreter runs an activation, so there is one.
        let Some((method, pc)) = place else { return 0 };
        if let Some(session) = self.vm().debug.session() {
            session.at_place(self, method, pc);
        }
        self.original_unit(method, pc)
    }

    /// The interpreter counts calls. With a debugger, this takes the place of the compiler.
    pub(crate) fn note_call_for_debugger(&self, method: &'static Method) {
        let goes_into = lock(&self.shared.held.step).as_ref().is_some_and(step::Step::goes_into);
        let is_traced = self.traces_calls();
        self.fuel.set(if goes_into || is_traced { 0 } else { 1 << 12 });
        if goes_into {
            self.step_into(method);
        }
        if is_traced && !method.is_native() && !method.is_abstract() {
            self.trace_call(method, true);
            // The interpreter makes the activation next, and then it comes to `stop_in_code`.
            self.shared.held.entered.store(method.id, Relaxed);
            self.ask(POLL_MOVED);
        }
    }

    /// Notes that the youngest activation belongs to the call that the trace has seen last.
    pub(crate) fn watch_call(&self) {
        // SAFETY: the record of this thread's own youngest activation.
        let Some(f) = (unsafe { self.frame.get().as_ref() }) else { return };
        let entered = self.shared.held.entered.swap(0, Relaxed);
        if entered != 0 && !f.is_anchor() && f.method().id == entered {
            f.flags.set(f.flags.get() | WATCHED);
        }
    }

    /// An activation with [`WATCHED`] has ended.
    #[cold]
    #[inline(never)]
    pub(crate) fn note_end(&self, ended: &Frame) {
        if self.traces_calls() {
            self.trace_call(ended.method(), false);
        }
        self.step_out(ended.prev);
    }

    /// The exception of this thread looks for a handler. The debugger hears of each one once.
    pub(crate) fn note_exception(&self, exception: Ref) {
        let Some(session) = self.vm().debug.session().filter(|_| self.vm().debug.is_on()) else { return };
        if self.shared.held.thrown.swap(exception.offset(), Relaxed) == exception.offset() {
            return;
        }
        let class = self.class_of_static(exception);
        let find = |(m, pc)| handler_without_code(m, pc, class).map(|at| (m, at));
        session.at_exception(self, exception, self.frames().find_map(find));
    }

    /// A handler has it, so the same object can be thrown again.
    pub(crate) fn forget_exception(&self) {
        self.shared.held.thrown.store(0, Relaxed);
    }

    /// Other threads can find a class from now on.
    pub(crate) fn note_class_ready(&self, class: &'static Class) {
        if let Some(session) = self.vm().debug.session() {
            session.at_class(self, class);
        }
    }

    /// A thread with an object of its own starts or ends.
    pub(crate) fn note_thread(&self, starts: bool) {
        if let Some(session) = self.vm().debug.session() {
            session.at_thread(self, starts);
        }
    }

    fn main_thread(&self) -> Ref {
        self.with_all_stopped(|all| all.iter().find(|t| t.tid() == 1).map_or(Ref::NULL, |t| t.peer.get()))
    }
}

impl Vm {
    /// The program ends now.
    pub(crate) fn tell_debugger_of_end(&self, env: &Env) {
        if let Some(session) = self.debug.session() {
            session.tell_life(env, false, Ref::NULL);
        }
    }

    /// Sends a chunk of the platform's `ddmc` package.
    pub fn send_to_debugger(&self, env: &Env, kind: i32, data: &[u8]) {
        if let Some(session) = self.debug.session() {
            let mut out = Out::default();
            out.u32(kind as u32).count(data.len());
            out.0.extend(data);
            session.send_command(env, 199, 1, &out);
        }
    }
}
