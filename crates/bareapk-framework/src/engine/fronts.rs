//! The processes that a person sees. Requests about views and text go to the one that has the window.

use std::sync::Arc;

use bareapk_control::Failure;
use bareapk_vm::{Env, Thrown, Vm};

use super::Runtime;
use crate::natives::os::looper;
use crate::services::window;

impl Runtime {
    /// The runtimes that have windows, this one first.
    pub(super) fn with_windows(&self) -> Vec<Arc<Vm>> {
        let pids = window::windows_of(&self.vm).map(|windows| windows.processes()).unwrap_or_default();
        let others = pids.into_iter().filter_map(|pid| self.session.processes.runtime(pid));
        std::iter::once(self.vm.clone()).chain(others).collect()
    }

    /// The same with those that have an activity in front and no window for it yet. True if one of them still begins.
    pub(super) fn at_work(&self) -> (Vec<Arc<Vm>>, bool) {
        let mut all = self.with_windows();
        let mut begins = false;
        for front in self.session.processes.in_front() {
            match front {
                Some(vm) if !all.iter().any(|known| Arc::ptr_eq(known, &vm)) => all.push(vm),
                Some(_) => {}
                None => begins = true,
            }
        }
        (all, begins)
    }

    /// Lets the main threads of all other processes do something, each when it has time.
    pub(super) fn on_others(&self, work: impl Fn(&Env) -> Result<(), Thrown> + Clone + Send + 'static) {
        for vm in self.session.processes.runtimes().iter().filter(|vm| !Arc::ptr_eq(vm, &self.vm)) {
            if let Some(main) = looper::main(vm) {
                let work = work.clone();
                main.post(move |env| work(env));
            }
        }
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
