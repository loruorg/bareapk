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
}
