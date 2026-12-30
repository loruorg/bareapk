//! Outputs of vertices that go to buffers.

use std::sync::Arc;

use super::buffer::{Indexed, indexed};
use super::names::Names;
use super::program::Executable;
use super::{Context, fail};
use crate::api::Gl;
use crate::device::{Range, Topology};
use crate::gl;

#[derive(Default)]
pub struct Feedback {
    pub buffers: Vec<Indexed>,
    /// The primitives that go to the buffers, while it is on.
    mode: Option<Topology>,
    paused: bool,
    program: u32,
    active: Option<Arc<Executable>>,
    /// Vertices since the start.
    vertices: u64,
}

#[derive(Default)]
pub struct Feedbacks {
    pub names: Names<()>,
    objects: std::collections::HashMap<u32, Feedback>,
    pub bound: u32,
}

impl Feedbacks {
    pub fn current(&mut self) -> &mut Feedback {
        self.objects.entry(self.bound).or_default()
    }

    fn own(&self) -> Option<&Feedback> {
        self.objects.get(&self.bound)
    }

    pub fn is_active(&self) -> bool {
        self.own().is_some_and(|f| f.mode.is_some())
    }

    pub fn is_paused(&self) -> bool {
        self.own().is_some_and(|f| f.paused)
    }

    pub fn is_running(&self) -> bool {
        self.own().is_some_and(|f| f.mode.is_some() && !f.paused)
    }

    /// Whether a program cannot be linked now, because its outputs are on the way.
    pub fn uses(&self, program: u32) -> bool {
        self.objects.values().any(|f| f.mode.is_some() && f.program == program)
    }

    /// The primitives of a draw must be those that the program has announced.
    pub fn check_draw(&self, topology: Topology, indexed: bool, version: u32) -> Gl<()> {
        let Some(mode) = self.own().filter(|f| !f.paused).and_then(|f| f.mode) else { return Ok(()) };
        let plain = match topology {
            Topology::LineLoop | Topology::LineStrip => Topology::Lines,
            Topology::TriangleStrip | Topology::TriangleFan => Topology::Triangles,
            t => t,
        };
        // Before version 3.2 the draw must be of the same kind exactly, and without indices.
        let good = if version >= 32 { plain == mode } else { topology == mode && !indexed };
        if good { Ok(()) } else { fail(gl::INVALID_OPERATION) }
    }

    /// The buffers for the next draw.
    pub fn ranges(&self, e: &Executable) -> Option<Vec<Range>> {
        let own = self.own().filter(|f| f.mode.is_some() && !f.paused)?;
        let count = if e.together { 1 } else { e.linked.captured.len() };
        Some((0..count).map(|i| indexed(&own.buffers, i).range()).collect())
    }

    pub fn written(&self) -> u64 {
        self.own().map_or(0, |f| f.vertices)
    }

    pub fn add(&mut self, primitives: u64, corners: u32) {
        self.current().vertices += primitives * u64::from(corners);
    }
}

impl Context {
    pub(crate) fn begin_feedback(&mut self, mode: u32) -> Gl<()> {
        let mode = match mode {
            gl::POINTS => Topology::Points,
            gl::LINES => Topology::Lines,
            gl::TRIANGLES => Topology::Triangles,
            _ => return fail(gl::INVALID_ENUM),
        };
        let program = self.programs.current.name;
        let Some(active) = self.current_executable()? else { return fail(gl::INVALID_OPERATION) };
        let count = if active.together { 1 } else { active.linked.captured.len() };
        let own = self.feedback.current();
        let ready = (0..count).all(|i| indexed(&own.buffers, i).buffer.object.is_some());
        if own.mode.is_some() || active.linked.captured.is_empty() || !ready {
            return fail(gl::INVALID_OPERATION);
        }
        (own.mode, own.paused, own.program, own.vertices) = (Some(mode), false, program, 0);
        own.active = Some(active);
        Ok(())
    }

    pub(crate) fn end_feedback(&mut self) -> Gl<()> {
        let own = self.feedback.current();
        if own.mode.take().is_none() {
            return fail(gl::INVALID_OPERATION);
        }
        (own.paused, own.active) = (false, None);
        Ok(())
    }

    pub(crate) fn pause_feedback(&mut self, pause: bool) -> Gl<()> {
        let active = if pause { None } else { self.current_executable()? };
        let own = self.feedback.current();
        let same = pause || own.active.as_ref().zip(active.as_ref()).is_some_and(|(a, b)| Arc::ptr_eq(a, b));
        if own.mode.is_none() || own.paused == pause || !same {
            return fail(gl::INVALID_OPERATION);
        }
        own.paused = pause;
        Ok(())
    }

    pub(crate) fn bind_feedback(&mut self, target: u32, name: u32) -> Gl<()> {
        if target != gl::TRANSFORM_FEEDBACK {
            return fail(gl::INVALID_ENUM);
        }
        if self.feedback.is_running() || (name != 0 && !self.feedback.names.is_taken(name)) {
            return fail(gl::INVALID_OPERATION);
        }
        if name != 0 {
            self.feedback.names.get_or_make(name, || ());
        }
        self.feedback.bound = name;
        self.feedback.current();
        Ok(())
    }

    pub(crate) fn delete_feedbacks(&mut self, names: &[u32]) -> Gl<()> {
        let busy = |n: &u32| self.feedback.objects.get(n).is_some_and(|f| f.mode.is_some());
        if names.iter().any(busy) {
            return fail(gl::INVALID_OPERATION);
        }
        for name in names {
            self.feedback.names.remove(*name);
            self.feedback.objects.remove(name);
            if self.feedback.bound == *name {
                self.feedback.bound = 0;
            }
        }
        Ok(())
    }
}
