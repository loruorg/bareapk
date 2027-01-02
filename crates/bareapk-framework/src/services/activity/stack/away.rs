//! The time in which another program shows something for the app, such as a page to sign in.
//!
//! On a phone that program covers the app, and the activity goes on when the person comes back. Here both can be in sight, so the
//! activity rests until a person touches the app or types, or until the page sends its answer as an intent. It must not go on
//! before that: a library for signing in takes an activity that goes on without an answer for a person who gave up.

use std::sync::atomic::Ordering;

use bareapk_vm::{Env, Thrown};

use super::{Record, Stack, State};

impl Stack {
    /// Another program comes in front, so the activity that a person uses pauses.
    pub fn visit_other(&self, env: &Env) -> Result<(), Thrown> {
        let _turn = self.turn(env);
        let resumed = |r: &&Record| r.state == State::Resumed && !r.finishing;
        let Some(id) = self.records.lock().list.iter().find(resumed).map(|r| r.id) else { return Ok(()) };
        self.away.store(true, Ordering::Relaxed);
        self.pause(env, id, false)
    }

    pub fn is_away(&self) -> bool {
        self.away.load(Ordering::Relaxed)
    }

    /// The app is in front again. The caller brings the activities into their state, after it has changed them.
    pub(super) fn end_visit(&self) {
        self.away.store(false, Ordering::Relaxed);
    }

    /// A person uses the app again.
    pub fn come_back(&self, env: &Env) -> Result<(), Thrown> {
        if self.away.swap(false, Ordering::Relaxed) { self.settle(env) } else { Ok(()) }
    }
}
