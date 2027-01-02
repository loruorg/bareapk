//! Threads that call functions of the app.

use std::sync::Arc;
use std::thread::ThreadId;

use bareapk_native::{Argument, Process, Thread};
use parking_lot::{Condvar, Mutex};

use super::Guest;
use crate::session;

impl Guest {
    /// Runs something on a new thread that can call guest code. The app sees the thread with this name. False when there is no
    /// such thread.
    pub(super) fn worker(
        &self,
        t: &Thread,
        name: &str,
        f: impl FnOnce(&mut Thread) + Send + 'static,
    ) -> bool {
        self.worker_of(t.process(), name, f)
    }

    /// The same when no thread of the app runs here.
    pub(super) fn worker_of(
        &self,
        process: &Arc<Process>,
        name: &str,
        f: impl FnOnce(&mut Thread) + Send + 'static,
    ) -> bool {
        let (process, vm) = (process.clone(), self.vm.clone());
        let own = name.to_owned();
        let run = move || {
            let os = process.os().clone();
            let is_entered = os.enter_thread(&own);
            match process.attach() {
                Ok(mut t) => {
                    f(&mut t);
                    t.detach();
                }
                Err(e) => {
                    if let Some(s) = vm.upgrade().and_then(|vm| session::of(&vm)) {
                        let text = format!("the thread that calls the app has not started: {e}");
                        s.log_error("native", &text);
                    }
                }
            }
            if is_entered {
                os.thread_exit();
            }
        };
        std::thread::Builder::new().name(name.to_owned()).spawn(run).is_ok()
    }
}

#[derive(Default)]
struct State {
    /// Who runs a function of the app now.
    thread: Option<ThreadId>,
    ended: bool,
}

/// The functions of the app that belong to an object. The end of the object waits for the one that runs.
#[derive(Default)]
pub(super) struct Busy {
    state: Mutex<State>,
    changed: Condvar,
}

impl Busy {
    /// Calls a function of the app. `None` when the thread must end.
    pub fn call<A: Copy + Into<Argument>>(
        &self,
        t: &mut Thread,
        function: u64,
        arguments: &[A],
    ) -> Option<u64> {
        {
            let mut s = self.state.lock();
            if s.ended {
                return None;
            }
            s.thread = Some(std::thread::current().id());
        }
        let result = t.call(function, arguments);
        self.state.lock().thread = None;
        self.changed.notify_all();
        result.ok()
    }

    /// No function is called from here on.
    pub fn close(&self) {
        self.state.lock().ended = true;
    }

    /// The same, and waits for the one that runs, unless it is the caller.
    pub fn end(&self) {
        let mut s = self.state.lock();
        s.ended = true;
        while s.thread.is_some_and(|id| id != std::thread::current().id()) {
            self.changed.wait(&mut s);
        }
    }
}
