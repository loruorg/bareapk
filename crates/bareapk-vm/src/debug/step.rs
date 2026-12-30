//! A thread that goes on by one line or one instruction.
//!
//! The method where the step starts gets a mark at each instruction, see [`patch`](super::patch). When its activation ends,
//! the method that called it gets the marks. A step into calls looks at each method that the thread calls.

use super::events::Request;
use super::halt::lock;
use super::ids;
use super::patch::each_frame;
use super::wire::{Fault, Result};
use crate::Env;
use crate::class::{Class, Method};
use crate::interp::frame::{Frame, WATCHED};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Depth {
    Into,
    Over,
    Out,
}

/// What a request for a step says.
#[derive(Clone, Copy, Debug)]
pub(super) struct Wanted {
    /// The number of the thread.
    pub thread: u32,
    pub by_line: bool,
    pub depth: Depth,
}

/// A step that a thread does.
pub(super) struct Step {
    /// The number of the request.
    pub request: u32,
    wanted: Wanted,
    /// Classes whose code does not count.
    filter: Request,
    /// Where it started: the number of activations, the method, and all instructions of the line.
    frames: usize,
    method: Option<&'static Method>,
    line: Vec<(u32, u32)>,
    /// Methods with marks for this step.
    traced: Vec<&'static Method>,
}

impl Step {
    pub fn goes_into(&self) -> bool {
        self.wanted.depth == Depth::Into
    }

    fn may_stop_in(&self, class: &'static Class) -> bool {
        self.filter.allows_class(class)
    }

    /// True if the thread has done the step when it comes to this place.
    fn is_done_at(&self, method: &'static Method, pc: u32, frames: usize) -> bool {
        let is_away =
            || !self.wanted.by_line || !self.line.iter().any(|(from, to)| (*from..*to).contains(&pc));
        match self.wanted.depth {
            _ if frames < self.frames => true,
            Depth::Out => false,
            Depth::Over => frames == self.frames && is_away(),
            Depth::Into => {
                frames > self.frames || !self.method.is_some_and(|m| std::ptr::eq(m, method)) || is_away()
            }
        }
    }

    fn start_at(&mut self, place: Option<(&'static Method, u32)>, frames: usize) {
        self.frames = frames;
        self.method = place.map(|p| p.0);
        self.line = place.map(|(m, pc)| line_around(m, pc)).unwrap_or_default();
    }
}

/// The instructions of the line that has the one at `pc`, as ranges.
fn line_around(method: &Method, pc: u32) -> Vec<(u32, u32)> {
    let rows = super::types::lines(method);
    let line = rows.iter().rev().find(|(at, _)| *at <= pc).map(|r| r.1);
    let ends = rows.iter().skip(1).map(|r| r.0).chain([u32::MAX]);
    let parts = rows.iter().zip(ends).filter(|((_, l), _)| Some(*l) == line);
    // Without lines the whole method is one.
    if rows.is_empty() { vec![(0, u32::MAX)] } else { parts.map(|((from, _), to)| (*from, to)).collect() }
}

/// How many methods are active on a stopped thread, and the youngest one with bytecode.
fn position(env: &Env) -> (usize, Option<(&'static Method, u32)>) {
    let mut count = 0;
    let mut place = None;
    each_frame(env, |f| {
        count += 1;
        place = place.or_else(|| Some((f.method(), f.pc_offset())));
    });
    (count, place)
}

impl Env {
    /// Prepares a step of a stopped thread. It goes when the thread goes on.
    pub(super) fn begin_step(&self, thread: &Env, request: &Request, wanted: Wanted) {
        let mut step = Step {
            request: request.id,
            wanted,
            filter: request.clone(),
            frames: 0,
            method: None,
            line: Vec::new(),
            traced: Vec::new(),
        };
        let (frames, place) = position(thread);
        step.start_at(place, frames);
        // SAFETY: the thread is stopped, so its records do not change.
        let youngest = unsafe { thread.frame.get().as_ref() };
        *lock(&thread.shared.held.step) = Some(step);
        watch(youngest);
    }

    /// Gives the method in which a held thread goes on its marks. Not while the threads are stopped, because a method can get
    /// a copy here.
    pub(super) fn mark_step(&self, method: Option<&'static Method>, held: &super::halt::Held) -> Result<()> {
        let Some(method) = method else { return Ok(()) };
        let is_new = lock(&held.step).as_ref().is_some_and(|s| {
            s.may_stop_in(method.class_static()) && !s.traced.iter().any(|m| std::ptr::eq(*m, method))
        });
        if is_new {
            self.trace(method, true)?;
            if let Some(step) = lock(&held.step).as_mut() {
                step.traced.push(method);
            }
        }
        Ok(())
    }

    /// Ends the step of a thread, if it belongs to the request.
    pub(super) fn end_step(&self, held: &super::halt::Held, request: Option<u32>) {
        let done = lock(&held.step).take_if(|s| request.is_none_or(|r| r == s.request));
        for method in done.into_iter().flat_map(|s| s.traced) {
            // It has a copy, so this cannot fail.
            let _ = self.trace(method, false);
        }
    }

    /// The request whose step is done when this thread comes to a place in its youngest activation.
    pub(super) fn step_done_at(&self, method: &'static Method, pc: u32) -> Option<u32> {
        let held = &self.shared.held;
        let (frames, _) = position(self);
        let mut now = lock(&held.step);
        let step = now.as_mut().filter(|s| s.may_stop_in(method.class_static()))?;
        if !step.is_done_at(method, pc, frames) {
            return None;
        }
        step.start_at(Some((method, pc)), frames);
        let request = step.request;
        drop(now);
        // SAFETY: the record of this thread's own youngest activation.
        watch(unsafe { self.frame.get().as_ref() });
        // The method had its marks, or this place would not have asked.
        let _ = self.mark_step(Some(method), held);
        Some(request)
    }

    /// The interpreter is about to call a method, and somebody wants to know each call.
    pub(super) fn step_into(&self, method: &'static Method) {
        if method.is_native() || method.is_abstract() {
            return;
        }
        // A method without code that the interpreter can run throws at its call.
        let _ = self.mark_step(Some(method), &self.shared.held);
    }

    /// An activation with [`WATCHED`] has ended, and `next` goes on.
    #[cold]
    #[inline(never)]
    pub(crate) fn step_out(&self, next: *mut Frame) {
        if lock(&self.shared.held.step).is_none() {
            return;
        }
        let mut next = next.cast_const();
        // SAFETY: the records of this thread are valid until their functions return.
        while let Some(f) = unsafe { next.as_ref() } {
            if !f.is_anchor() && !f.method().insns().is_null() {
                f.flags.set(f.flags.get() | WATCHED);
                let _ = self.mark_step(Some(f.method()), &self.shared.held);
                break;
            }
            next = f.prev;
        }
    }

    /// The thread with a number, and what it does now, for a request.
    pub(super) fn step_for(&self, request: &Request, wanted: Wanted) -> Result<()> {
        let found = self.with_all_stopped(|threads| {
            let thread = threads.iter().find(|t| t.tid() == wanted.thread)?;
            self.begin_step(thread, request, wanted);
            Some((thread.shared.clone(), position(thread).1.map(|p| p.0)))
        });
        let (shared, method) = found.ok_or(Fault::InvalidThread)?;
        self.mark_step(method, &shared.held)
    }
}

/// Lets the end of an activation tell the step.
fn watch(youngest: Option<&Frame>) {
    let mut frame = youngest;
    while let Some(f) = frame {
        if !f.is_anchor() && !f.method().insns().is_null() {
            f.flags.set(f.flags.get() | WATCHED);
            return;
        }
        // SAFETY: the callers pass records of a stopped thread or of their own.
        frame = unsafe { f.prev.as_ref() };
    }
}

/// The number of a thread of the protocol, by its object.
pub(super) fn thread_number(env: &Env, session: &super::Session, id: u64) -> Result<u32> {
    let object = session.ids().object(env, id).map_err(|_| Fault::InvalidThread)?;
    if object.is_null() || ids::object_tag(env, object) != b't' {
        return Err(Fault::InvalidThread);
    }
    env.with_all_stopped(|all| all.iter().find(|t| t.peer.get() == object).map(|t| t.tid()))
        .ok_or(Fault::InvalidThread)
}
