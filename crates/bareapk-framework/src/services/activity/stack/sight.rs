//! Whether somebody sees the activities.

use std::sync::atomic::Ordering;

use bareapk_vm::{Env, Thrown};

use super::{Record, Stack, State};
use crate::quiet;

impl Stack {
    /// Somebody sees the screen or nobody does, as when another app comes in front of this one.
    pub fn set_seen(&self, env: &Env, seen: bool) -> Result<(), Thrown> {
        if self.unseen.swap(!seen, Ordering::Relaxed) != seen {
            return Ok(());
        }
        self.settle(env)?;
        if !seen {
            quiet::unseen(env.vm());
        }
        Ok(())
    }

    /// Whether nobody sees the app, also because the home screen of the system is in front of it.
    pub fn is_unseen(&self) -> bool {
        let is_home = |r: &Record| r.class == crate::system::HOME;
        self.unseen.load(Ordering::Relaxed)
            || self.records.lock().list.iter().rev().find(|r| !r.finishing).is_some_and(is_home)
    }

    /// Another program opens something for the app. On a phone it comes in front, and the activity goes on when the person
    /// comes back. Here the app stays in sight: its activity pauses, and `paused` lets it go on at once.
    pub fn visit_other(&self, env: &Env) -> Result<(), Thrown> {
        // An app that opens an address each time it goes on would never come to an end.
        if self.visited.swap(true, Ordering::Relaxed) {
            return Ok(());
        }
        let resumed = |r: &&Record| r.state == State::Resumed && !r.finishing;
        let id = self.records.lock().list.iter().find(resumed).map(|r| r.id);
        id.map_or(Ok(()), |id| self.pause(env, id, false))
    }

    pub fn touched(&self) {
        self.visited.store(false, Ordering::Relaxed);
    }
}
