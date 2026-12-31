//! How long the way to another activity is.
//!
//! On a phone the wish for an activity goes to another process, which lets the present one pause and then launches the next.
//! Before the wish, apps give work to other threads, and their next activity counts on its result: an account that a database
//! has just got, for example. Here nothing is between the two, so this keeps the time for such work.

use std::time::Duration;

use bareapk_vm::Env;

use super::Stack;
use crate::screen;

/// A phone always needs more.
const WAY: Duration = Duration::from_millis(10);

impl Stack {
    /// Milliseconds until an activity may be launched, or None when it may be now. An app that starts has no picture yet and
    /// needs none of this: its first activities often only choose the next one.
    pub(super) fn way_left(&self, env: &Env, id: u64) -> Option<i64> {
        screen::of(env.vm()).last_change()?;
        let left = WAY.checked_sub(self.with(id, |r| r.wished)?.elapsed())?;
        Some(left.as_millis() as i64 + 1)
    }
}
