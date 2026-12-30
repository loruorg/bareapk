//! An app that ends its process while an activity of another process waits. A phone starts that other process then. Apps use
//! it to start themselves again with new settings. Here a new runtime takes the place of the old one in the same session.

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use bareapk_control::{
    Engine, EngineHost, Event, ExitReason, Failure, FrameView, Payload, Reply, Request, SessionOptions,
};
use parking_lot::{Condvar, Mutex};

use super::Runtime;
use crate::launch::Begin;
use crate::services::activity;

/// Processes that follow each other faster than this end the session: the app would never come to rest.
const MOST: usize = 6;
const WITHIN: Duration = Duration::from_secs(10);
/// How long a request waits for the new process.
const PATIENCE: Duration = Duration::from_secs(10);

/// A session whose runtime can be replaced.
pub struct App(Arc<Keeper>);

struct Keeper {
    host: Arc<dyn EngineHost>,
    compiler: bareapk_jit::Options,
    now: Mutex<Now>,
    changed: Condvar,
}

#[derive(Default)]
struct Now {
    runtime: Option<Runtime>,
    /// A new runtime is on its way.
    starting: bool,
    /// When the last ones were started.
    starts: Vec<Instant>,
}

/// Stands between a runtime and the host, and keeps the end of a process from it when another one follows.
struct Relay {
    keeper: Arc<Keeper>,
    /// The runtime that this relay belongs to, once it has started.
    own: OnceLock<Runtime>,
}

impl App {
    /// Starts an app. [`start`](crate::start) does it with the usual settings of the compiler for Java code.
    pub fn start(
        options: SessionOptions,
        host: Arc<dyn EngineHost>,
        compiler: bareapk_jit::Options,
    ) -> Result<App, Failure> {
        let keeper = Arc::new(Keeper { host, compiler, now: Mutex::default(), changed: Condvar::new() });
        let runtime = keeper.launch(options, None)?;
        keeper.now.lock().runtime = Some(runtime);
        Ok(App(keeper))
    }

    /// The runtime that runs now. It is another one after the app has started itself again.
    pub fn runtime(&self) -> Option<Runtime> {
        let mut now = self.0.now.lock();
        let end = Instant::now() + PATIENCE;
        while now.starting && !self.0.changed.wait_until(&mut now, end).timed_out() {}
        now.runtime.clone()
    }
}

impl Engine for App {
    fn handle(&self, request: Request) -> Result<(Reply, Payload), Failure> {
        match self.runtime() {
            Some(runtime) => runtime.handle(request),
            None => Err(Failure::new(bareapk_control::FailureKind::Ended, "the session has ended")),
        }
    }
}

impl Keeper {
    fn launch(self: &Arc<Self>, options: SessionOptions, begin: Option<Begin>) -> Result<Runtime, Failure> {
        let relay = Arc::new(Relay { keeper: self.clone(), own: OnceLock::new() });
        let runtime = Runtime::begin(options, relay.clone(), self.compiler.clone(), begin)?;
        // Only this function sets it, and only once.
        let _ = relay.own.set(runtime.clone());
        Ok(runtime)
    }

    /// Starts the process that waits, if there is one. Gives false if the session has ended.
    fn follow(self: &Arc<Self>, old: &Runtime) -> bool {
        let Some(begin) = activity::next_process(&old.vm) else { return false };
        {
            let mut now = self.now.lock();
            now.starts.retain(|t| t.elapsed() < WITHIN);
            if now.starts.len() >= MOST {
                return false;
            }
            now.starts.push(Instant::now());
            now.starting = true;
        }
        let (keeper, old) = (self.clone(), old.clone());
        let work = move || {
            old.retire();
            let state = old.session.device.state();
            let mut options = old.session.options.clone();
            (options.display, options.orientation, options.theme) =
                (state.display, state.orientation, state.theme);
            options.locale = Some(state.locale);
            let policy = old.vm.os().network_policy();
            let begin = Begin { pid: old.vm.os().getpid() + 1, ..begin };
            let started = keeper.launch(options, Some(begin));
            let mut now = keeper.now.lock();
            now.starting = false;
            match started {
                Ok(runtime) => {
                    runtime.vm.os().set_network_policy(policy);
                    now.runtime = Some(runtime);
                }
                Err(e) => {
                    let trace = format!("the app cannot start again: {}", e.message);
                    keeper.host.event(Event::Ended(ExitReason::Crashed { trace }));
                }
            }
            drop(now);
            keeper.changed.notify_all();
        };
        let thread = std::thread::Builder::new().name("again".into()).spawn(work);
        if thread.is_err() {
            self.now.lock().starting = false;
        }
        thread.is_ok()
    }
}

impl EngineHost for Relay {
    fn event(&self, event: Event) {
        if matches!(event, Event::Ended(ExitReason::Finished { .. }))
            && let Some(own) = self.own.get()
            && self.keeper.follow(own)
        {
            return;
        }
        self.keeper.host.event(event);
    }

    fn present(&self, frame: FrameView<'_>) {
        self.keeper.host.present(frame);
    }
}
