//! What goes on when a tool begins or ends. The server of a tool that controls apps has a process of its own, and the apps stay on
//! the screen. Where there can be only one process, the tool comes into that. When it ends, its threads and files have to go, and
//! only the end of a process does that, so the open activities come back in the next one.

use super::Runtime;
use crate::instrument::{self, Tests};
use crate::launch::{Cause, Open};
use crate::services::activity::{self, loading};

impl Runtime {
    /// Starts a tool beside the app. As on a phone, its package ends first.
    pub(super) fn start_tool(&self, tests: Tests) -> Result<(), String> {
        self.session.processes.end_package(&tests.target);
        loading::allow(&self.session, &tests.target);
        // Not the main thread, which can be busy with the app.
        let env = self.vm.attach("tool", true).map_err(|e| e.to_string())?;
        instrument::start(&env, &self.session, tests).map_err(|thrown| env.describe(env.catch(thrown)))
    }

    /// Starts a tool in this process.
    pub(super) fn take_tool_in(&self, tests: Tests) -> Result<(), String> {
        let session = self.session.clone();
        self.on_main(move |env| instrument::attach(env, &session, tests)).map_err(|e| e.message)
    }

    /// The activities that stay open when another process follows for `cause`. After a tool that has left no app open, the home
    /// screen follows.
    pub(super) fn carry_over(&self, cause: Cause) -> (Cause, Vec<Open>) {
        let session = &self.session;
        let kept = activity::take_kept(&self.vm);
        if !kept.is_empty() {
            return (cause, kept);
        }
        let ends = match &cause {
            Cause::Tests(tests) => Some(tests.target.clone()),
            Cause::Restart => session.tests().map(|tests| tests.target.clone()),
            _ => None,
        };
        let Some(ends) = ends.filter(|package| package != session.app.package()) else {
            return (cause, Vec::new());
        };
        self.resume();
        // An app that does not answer, or that has crashed, starts anew.
        if !self.say_goodbye() {
            return (cause, Vec::new());
        }
        let open = self.on_main(move |env| activity::stack(env).carry_over(env, &ends));
        match (cause, open) {
            (Cause::Restart, Ok(open)) if open.is_empty() => (Cause::Stopped(None), open),
            (cause, Ok(open)) => (cause, open),
            (cause, Err(error)) => {
                session.log_error(
                    "ActivityManager",
                    &format!("the open activities are lost: {}", error.message),
                );
                (cause, Vec::new())
            }
        }
    }
}
