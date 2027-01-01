//! Questions to the back end: whether something was visible, and how many primitives were written.

use std::sync::{Arc, OnceLock};
use std::time::Instant;

use parking_lot::Mutex;

use super::names::Names;
use super::{Context, fail};
use crate::api::{Gl, Stop};
use crate::device::Counter;
use crate::gl;

pub struct Query {
    pub target: u32,
    state: Mutex<Answer>,
}

enum Answer {
    Open,
    Counter(Arc<dyn Counter>),
    Known(u64),
}

#[derive(Default)]
pub struct Queries {
    pub names: Names<Query>,
    /// The query that runs for each kind: visibility, written primitives, made primitives, time.
    running: [Option<(u32, Arc<Query>)>; 4],
    counts: [u64; 4],
}

/// The kind of questions about time.
const TIME: usize = 3;

/// Nanoseconds since the first question.
pub(super) fn now() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

fn kind_of(target: u32, version: u32) -> Gl<usize> {
    match target {
        gl::ANY_SAMPLES_PASSED | gl::ANY_SAMPLES_PASSED_CONSERVATIVE => Ok(0),
        gl::TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN if version >= 30 => Ok(1),
        gl::PRIMITIVES_GENERATED if version >= 32 => Ok(2),
        gl::TIME_ELAPSED_EXT => Ok(TIME),
        _ => fail(gl::INVALID_ENUM),
    }
}

impl Queries {
    pub fn add_written(&mut self, count: u64) {
        self.counts[1] += count;
    }

    pub fn add_generated(&mut self, count: u64) {
        self.counts[2] += count;
    }
}

impl Context {
    pub(crate) fn begin_query(&mut self, target: u32, name: u32) -> Gl<()> {
        let kind = kind_of(target, self.version)?;
        let q = &mut self.queries;
        let used = q.running.iter().flatten().any(|(n, _)| *n == name);
        if q.running[kind].is_some() || name == 0 || used || !q.names.is_taken(name) {
            return fail(gl::INVALID_OPERATION);
        }
        let query = q.names.get_or_make(name, || Query { target, state: Mutex::new(Answer::Open) });
        if query.target != target {
            return fail(gl::INVALID_OPERATION);
        }
        *query.state.lock() = if kind == 0 { Answer::Counter(self.device.counter()) } else { Answer::Open };
        q.counts[kind] = if kind == TIME { now() } else { 0 };
        q.running[kind] = Some((name, query));
        Ok(())
    }

    pub(crate) fn end_query(&mut self, target: u32) -> Gl<()> {
        let kind = kind_of(target, self.version)?;
        let same = self.queries.running[kind].as_ref().is_some_and(|(_, q)| q.target == target);
        if !same {
            return fail(gl::INVALID_OPERATION);
        }
        let Some((_, query)) = self.queries.running[kind].take() else { return Ok(()) };
        let mut state = query.state.lock();
        if !matches!(&*state, Answer::Counter(_)) {
            let count = self.queries.counts[kind];
            *state = Answer::Known(if kind == TIME { now() - count } else { count });
        }
        Ok(())
    }

    pub(crate) fn delete_queries(&mut self, names: &[u32]) {
        for name in names {
            self.queries.names.remove(*name);
            for running in &mut self.queries.running {
                running.take_if(|(n, _)| n == name);
            }
        }
    }

    /// What counts the samples of the next draw.
    pub(crate) fn running_counter(&self) -> Option<Arc<dyn Counter>> {
        let query = &self.queries.running[0].as_ref()?.1;
        let state = query.state.lock();
        if let Answer::Counter(counter) = &*state { Some(counter.clone()) } else { None }
    }

    pub(crate) fn query_parameter(&self, target: u32, what: u32) -> Gl<i32> {
        if what == gl::QUERY_COUNTER_BITS_EXT && matches!(target, gl::TIMESTAMP_EXT | gl::TIME_ELAPSED_EXT) {
            return Ok(64);
        }
        let kind = kind_of(target, self.version)?;
        if what != gl::CURRENT_QUERY {
            return fail(gl::INVALID_ENUM);
        }
        let own = self.queries.running[kind].as_ref().filter(|(_, q)| q.target == target);
        Ok(own.map_or(0, |(n, _)| *n as i32))
    }

    /// `glQueryCounterEXT`. Draws are quick for this processor, so its clock is near enough to that of the card.
    pub(crate) fn note_time(&mut self, name: u32) -> Gl<()> {
        let q = &mut self.queries;
        let used = q.running.iter().flatten().any(|(n, _)| *n == name);
        if name == 0 || used || !q.names.is_taken(name) {
            return fail(gl::INVALID_OPERATION);
        }
        let target = gl::TIMESTAMP_EXT;
        let query = q.names.get_or_make(name, || Query { target, state: Mutex::new(Answer::Open) });
        if query.target != target {
            return fail(gl::INVALID_OPERATION);
        }
        *query.state.lock() = Answer::Known(now());
        Ok(())
    }

    pub(crate) fn query_result(&mut self, name: u32, what: u32) -> Gl<u32> {
        Ok(self.query_number(name, what)?.min(u32::MAX.into()) as u32)
    }

    pub(crate) fn query_number(&mut self, name: u32, what: u32) -> Gl<u64> {
        let query = self.queries.names.get(name).ok_or(Stop::Error(gl::INVALID_OPERATION))?;
        if self.queries.running.iter().flatten().any(|(n, _)| *n == name) {
            return fail(gl::INVALID_OPERATION);
        }
        let state = query.state.lock();
        let wait = match what {
            gl::QUERY_RESULT => true,
            gl::QUERY_RESULT_AVAILABLE => false,
            _ => return fail(gl::INVALID_ENUM),
        };
        let found = match &*state {
            Answer::Known(v) => Some(*v),
            Answer::Counter(c) => c.result(wait).map(|v| u64::from(v > 0)),
            Answer::Open => Some(0),
        };
        Ok(if wait { found.unwrap_or(0) } else { found.is_some().into() })
    }
}
