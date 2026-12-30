//! What the threads do now, for the report about an app that does not answer.

use std::time::Duration;

use crate::exception::place_text;
use crate::{Method, Vm};

/// How long the threads have to come to a place where they can stop.
const PATIENCE: Duration = Duration::from_secs(2);
/// Calls of one thread. A recursion without an end has many more.
const CALLS: usize = 200;

type Calls = Vec<(&'static Method, u32)>;

/// A thread, and the calls that it is in.
#[derive(Debug)]
pub struct ThreadStack {
    pub name: String,
    /// Lines as in a stack trace, the innermost call first.
    pub lines: Vec<String>,
}

impl Vm {
    /// The stacks of all threads, that of the main thread first. All threads stop for this moment. `None` when one of them does
    /// not come to a place where it can stop.
    pub fn stacks(&self) -> Option<Vec<ThreadStack>> {
        let world = self.threads.world.lock().unwrap_or_else(|e| e.into_inner());
        self.wake();
        let stopped = self.stop_world_soon(world, PATIENCE)?;
        let mut found: Vec<(u32, Calls)> =
            stopped.others.iter().map(|e| (e.tid(), e.frames().take(CALLS).collect())).collect();
        drop(stopped);
        // The first thread of a runtime is the main thread.
        found.sort_by_key(|(id, _)| *id);
        let stack = |(id, calls): (u32, Calls)| {
            let name = self.threads.get(id).map(|t| t.name.lock().unwrap_or_else(|e| e.into_inner()).clone());
            let lines = calls.into_iter().map(|(method, pc)| place_text(method, pc)).collect();
            ThreadStack { name: name.unwrap_or_default(), lines }
        };
        Some(found.into_iter().map(stack).collect())
    }
}
