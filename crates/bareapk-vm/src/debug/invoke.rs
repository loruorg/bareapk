//! Methods that the debugger wants to run, for example to show an object as text. The thread that stands at an event does it.

use std::sync::Arc;
use std::sync::atomic::Ordering::*;

use super::Session;
use super::halt::lock;
use super::ids;
use super::wire::{Fault, Out};
use crate::class::{Class, Method};
use crate::object::{Ref, Value};
use crate::thread::POLL_DEBUG;
use crate::{Env, Global, Thrown};

/// An argument on its way to the thread.
pub(super) enum Argument {
    Plain(Value),
    Object(Option<Global>),
}

pub(crate) struct Invoke {
    pub(super) session: Arc<Session>,
    /// The number of the packet that asks. The answer goes out when the method has ended.
    pub(super) packet: u32,
    pub(super) class: &'static Class,
    pub(super) method: &'static Method,
    /// None for a static method, and for a constructor, which gets a new object.
    pub(super) this: Option<Global>,
    pub(super) arguments: Vec<Argument>,
    pub(super) is_new: bool,
    /// Call exactly this method, and not that of the class of the object.
    pub(super) is_exact: bool,
    /// All other threads stay where they are.
    pub(super) is_alone: bool,
}

impl Env {
    pub(super) fn invoke_for_debugger(&self, work: Invoke) {
        let (debug, held) = (&self.vm().debug, &self.shared.held);
        // The method runs as if nobody held the thread.
        let count = held.count.swap(0, SeqCst);
        self.poll.fetch_and(!POLL_DEBUG, SeqCst);
        let step = lock(&held.step).take();
        // The thread can stand where it throws an exception.
        let pending = self.exception.replace(Ref::NULL);
        let others = !work.is_alone && debug.all.load(SeqCst) > 0;
        if others {
            self.release_all();
        }
        let result = self.run_invoke(&work);
        let thrown = result.is_err().then(|| self.exception.replace(Ref::NULL)).unwrap_or_default();
        if others {
            self.hold_others();
        }
        self.exception.set(pending);
        *lock(&held.step) = step;
        held.count.store(count, SeqCst);
        held.is_at_event.store(true, SeqCst);
        self.ask(POLL_DEBUG);
        let mut out = Out::default();
        {
            let mut ids = work.session.ids();
            ids::write_value(self, &mut ids, &mut out, result.unwrap_or(Value::Ref(Ref::NULL)));
            ids::write_value(self, &mut ids, &mut out, Value::Ref(thrown));
        }
        work.session.reply(self, work.packet, &Ok(out));
    }

    fn run_invoke(&self, work: &Invoke) -> Result<Value, Thrown> {
        let method = work.method;
        self.initialize(work.class)?;
        let mut this = work.this.as_ref().map_or(Ref::NULL, |t| t.get(self));
        // Strings are made by a factory, and its arguments are those of the constructor.
        let factory =
            if work.is_new && work.class.is_string() { Some(self.string_factory(method)?) } else { None };
        if work.is_new && factory.is_none() {
            this = self.alloc_object(work.class)?;
        }
        let mut words = Vec::new();
        if !method.is_static() && factory.is_none() {
            words.push(this.offset());
        }
        for argument in &work.arguments {
            let raw = match argument {
                Argument::Plain(v) => v.to_raw(),
                Argument::Object(o) => o.as_ref().map_or(0, |o| o.get(self).offset().into()),
            };
            words.push(raw as u32);
            if matches!(argument, Argument::Plain(Value::Long(_) | Value::Double(_))) {
                words.push((raw >> 32) as u32);
            }
        }
        let target = match factory {
            Some(f) => f,
            None if method.is_static() || work.is_exact || work.is_new => method,
            None => self.class_of_static(this).select(method),
        };
        let raw = self.invoke_raw(target, &words)?;
        if work.is_new && factory.is_none() {
            return Ok(Value::Ref(this));
        }
        Ok(Value::from_raw(target.letters()[0], raw))
    }
}

/// Finds out if a thread can run a method now.
pub(super) fn start(env: &Env, thread: u32, work: Invoke) -> Result<(), Fault> {
    let shared = env.vm().threads.get(thread).ok_or(Fault::InvalidThread)?;
    let held = &shared.held;
    if held.count.load(SeqCst) == 0 || !held.is_at_event.load(SeqCst) {
        return Err(Fault::ThreadNotSuspended);
    }
    *lock(&held.invoke) = Some(work);
    env.vm().debug.wake();
    Ok(())
}
