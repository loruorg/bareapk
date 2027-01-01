//! The processes that a person sees. Requests about views and text go to the one that has the window.

use std::sync::Arc;

use bareapk_control::Failure;
use bareapk_vm::{Env, Thrown, Vm};

use super::Runtime;
use crate::services::window;

impl Runtime {
    /// The runtimes of all processes of the app, this one first.
    pub(super) fn all(&self) -> Vec<Arc<Vm>> {
        std::iter::once(self.vm.clone()).chain(self.session.processes.runtimes()).collect()
    }

    /// The runtimes that have windows, this one first.
    pub(super) fn with_windows(&self) -> Vec<Arc<Vm>> {
        let pids = window::windows_of(&self.vm).map(|windows| windows.processes()).unwrap_or_default();
        let others = pids.into_iter().filter_map(|pid| self.session.processes.runtime(pid));
        std::iter::once(self.vm.clone()).chain(others).collect()
    }

    /// Runs code on the main thread of the process whose window has the focus, and waits for its result.
    pub(super) fn on_front<R: Send + 'static>(
        &self,
        work: impl FnOnce(&Env) -> Result<R, Thrown> + Send + 'static,
    ) -> Result<R, Failure> {
        let pid = window::windows_of(&self.vm).and_then(|windows| windows.focused_process());
        let other = pid.and_then(|pid| self.session.processes.runtime(pid));
        self.on_main_of(other.as_ref().unwrap_or(&self.vm), work)
    }
}
