//! A session whose process is replaced: an app that ends its process while an activity of another process waits, and an update
//! of the app, and its tests. A phone starts another process then. Here a new runtime takes the place of the old one in the same session.

use std::any::Any;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use bareapk_control::{
    Beat, Engine, EngineHost, Event, ExitReason, Failure, FailureKind, FrameView, OwnPicture, Payload, Phone,
    Reply, Request, SessionOptions, WindowSize,
};
use bareapk_os::{NetworkPolicy, OsConfig, window};
use bareapk_shell::{Shell, Tasks, User};
use bareapk_vm::Vm;
use parking_lot::{Condvar, Mutex};

use super::copies::Copies;
use super::shell::run_command;
use super::{Runtime, Settings, stop};
use crate::Addresses;
use crate::instrument::Tests;
use crate::launch::{Begin, Cause};
use crate::motion::Motion;
use crate::processes;
use crate::services::activity::{self, loading};
use crate::session::{Log, Prepared, Session, Update, Updater};

/// Processes that follow each other faster than this end the session: the app would never come to rest.
const MOST: usize = 6;
const WITHIN: Duration = Duration::from_secs(10);
/// How long a request waits for the new process.
const PATIENCE: Duration = Duration::from_secs(10);

/// A session whose runtime can be replaced. The app ends with the last copy of this.
#[derive(Clone)]
pub struct App {
    keeper: Arc<Keeper>,
    /// None for code of the session itself, which does not keep it alive.
    _owner: Option<Arc<Owner>>,
}

/// Ends the app when nobody has it any more.
struct Owner(Arc<Keeper>);

impl Drop for Owner {
    fn drop(&mut self) {
        let last = self.0.now.lock().as_mut().and_then(|now| {
            now.unwanted = true;
            now.runtime.clone()
        });
        if let Some(last) = last {
            last.retire();
        }
    }
}

struct Keeper {
    host: Arc<dyn EngineHost>,
    settings: Settings,
    /// None until the first runtime has started.
    now: Mutex<Option<Now>>,
    changed: Condvar,
    /// A command of the shell goes on when the app gets another process.
    tasks: Tasks,
    /// How many clients of `adb` are connected.
    clients: AtomicUsize,
}

struct Now {
    /// The last one stays after the end of the session, for questions about it. None while an app with 32-bit code gets the next one,
    /// and for ever when that does not start.
    runtime: Option<Runtime>,
    /// A new runtime is on its way.
    starting: bool,
    /// Nobody has the app any more.
    unwanted: bool,
    /// When the last ones were started.
    starts: Vec<Instant>,
}

/// Stands between a runtime and the host, and keeps the end of a process from it when another one follows.
struct Relay {
    host: Arc<dyn EngineHost>,
    keeper: Weak<Keeper>,
    /// The runtime that this relay belongs to, once it has started. It holds the relay, and not the other way round.
    own: OnceLock<(Weak<Session>, Weak<Vm>)>,
}

impl App {
    /// Starts an app.
    pub fn start(options: SessionOptions, host: Arc<dyn EngineHost>) -> Result<App, Failure> {
        Self::with_settings(options, host, Settings::default())
    }

    /// The same with other settings of the runtime.
    pub fn with_settings(
        options: SessionOptions,
        host: Arc<dyn EngineHost>,
        settings: Settings,
    ) -> Result<App, Failure> {
        let keeper = Arc::new(Keeper {
            host,
            settings,
            now: Mutex::default(),
            changed: Condvar::new(),
            tasks: Tasks::default(),
            clients: AtomicUsize::new(0),
        });
        {
            // An app that ends at once waits here until its runtime is known.
            let mut now = keeper.now.lock();
            let runtime =
                keeper.launch(options, keeper.settings.only_serves.then(|| keeper.without_app()))?;
            *now = Some(Now { runtime: Some(runtime), starting: false, unwanted: false, starts: Vec::new() });
        }
        Ok(App { _owner: Some(Arc::new(Owner(keeper.clone()))), keeper })
    }

    /// The app for code of the session.
    fn inside(keeper: &Weak<Keeper>) -> Option<App> {
        keeper.upgrade().map(|keeper| App { keeper, _owner: None })
    }

    /// The runtime that runs now, or the last one of a session that has ended. It is another one after the app has started
    /// itself again. After an app with 32-bit code could not start again there is none, and who asks waits for the end of the program.
    pub fn runtime(&self) -> Runtime {
        loop {
            if let Some(runtime) = self.running() {
                return runtime;
            }
            self.keeper.changed.wait(&mut self.keeper.now.lock());
        }
    }

    /// The same, or none when the app could not start again.
    pub fn running(&self) -> Option<Runtime> {
        let mut now = self.keeper.now.lock();
        let end = Instant::now() + PATIENCE;
        // Who asks for too long gets the old one, if it is still there.
        while now.as_ref().is_some_and(|n| n.starting && (n.runtime.is_none() || Instant::now() < end)) {
            self.keeper.changed.wait_for(&mut now, Duration::from_millis(100));
        }
        now.as_ref().and_then(|n| n.runtime.clone())
    }

    pub(super) fn tasks(&self) -> Tasks {
        self.keeper.tasks.clone()
    }

    /// A client of `adb` comes or goes.
    pub(super) fn count_client(&self, comes: bool) {
        if comes {
            self.keeper.clients.fetch_add(1, Ordering::Relaxed);
        } else {
            self.keeper.clients.fetch_sub(1, Ordering::Relaxed);
        }
    }

    /// The shell of the device, for a user such as [`User::SHELL`]. It works as long as the session.
    pub fn shell(&self, user: User) -> Shell {
        Shell::new(Arc::new(self.clone()), user)
    }

    /// Ends the process and starts another one with these files of the app. It returns when the new one runs.
    pub(super) fn update(&self, copies: &Copies) -> Result<(), String> {
        let old = self.runtime();
        copies.stay();
        let apks = copies.files.clone();
        // The activity that the session was started with can be gone.
        let options = SessionOptions { apks, activity: None, shortcut: None, ..old.session.options.clone() };
        if old.session.has_ended() || !self.keeper.replace(old, options, Cause::Update) {
            return Err("INSTALL_FAILED_INTERNAL_ERROR: the app is not running".into());
        }
        if self.running().is_none_or(|next| next.session.has_ended()) {
            Err("INSTALL_FAILED_INTERNAL_ERROR: the new version does not start".into())
        } else {
            Ok(())
        }
    }
}

impl App {
    /// Starts tests, which tell `tests` what they do. Those of the app itself get a new process, which is the first one if nothing else
    /// runs. A tool that controls apps from outside has one beside the app, which goes on. Where there can be only one process, the tool comes into that. Its threads and
    /// files end only with a process, so another one after it gets a new process too.
    pub(super) fn test(&self, tests: Tests) -> Result<(), String> {
        let old = self.runtime();
        let is_tool = tests.target != old.session.app.package();
        if processes::can_split(&old.session) && !old.session.has_ended() {
            if is_tool {
                return old.start_tool(tests);
            }
            // The program that runs tests one by one goes on when those end the app.
            if old.session.processes.outlast(&old.session, &tests.target) {
                stop::inside(&old, &tests.target)?;
                return old.start_tool(tests);
            }
        }
        if is_tool && !old.session.has_tests() && !loading::is_loaded(&old.vm, &tests.target) {
            return old.take_tool_in(tests);
        }
        let options = old.session.options.clone();
        if old.session.has_ended() || !self.keeper.replace(old, options, Cause::Tests(tests)) {
            return Err("the app is not running".into());
        }
        Ok(())
    }

    /// Ends the process of a session and starts another one. If one is on its way already, that is enough.
    pub(super) fn next(&self, own: &Session, cause: Cause) -> Result<(), String> {
        let old = {
            let now = self.keeper.now.lock();
            let now = now.as_ref().ok_or("the app has not started yet")?;
            let current = now.runtime.as_ref().filter(|runtime| std::ptr::eq(&*runtime.session, own));
            match current {
                Some(runtime) if !now.starting => runtime.clone(),
                _ => return Ok(()),
            }
        };
        let options = SessionOptions { activity: None, shortcut: None, ..old.session.options.clone() };
        // It says no only when another call was faster, or when the host has no thread left.
        if self.keeper.replace(old, options, cause) || self.keeper.is_starting() {
            Ok(())
        } else {
            Err("the host refuses a thread for the new process".into())
        }
    }
}

impl Engine for App {
    fn handle(&self, request: Request) -> Result<(Reply, Payload), Failure> {
        if let Request::Shell { command } = request {
            let (code, output) = run_command(&self.shell(User::SHELL), &command);
            return Ok((Reply::Shell { code, output }, Payload::default()));
        }
        let ended = || {
            Failure::new(FailureKind::Ended, "the session has ended, because the app could not start again")
        };
        if !matches!(request, Request::SetNetwork { .. }) {
            return self.running().ok_or_else(ended)?.handle(request);
        }
        loop {
            let runtime = self.running().ok_or_else(ended)?;
            let answer = runtime.handle(request.clone())?;
            // A process that has taken its place meanwhile can have the network of before.
            let session = Arc::downgrade(&runtime.session);
            drop(runtime);
            if std::ptr::eq(session.as_ptr(), Arc::as_ptr(&self.running().ok_or_else(ended)?.session)) {
                return Ok(answer);
            }
        }
    }

    fn leave(&self) {
        if let Some(runtime) = self.running() {
            runtime.leave();
        }
    }
}

impl Keeper {
    /// The start of a first process that has nothing of the app.
    fn without_app(&self) -> Begin {
        let pid = OsConfig::default().identity.pid;
        let log = Log::new(self.host.clone(), pid);
        Begin { pid, log, motion: Motion::default(), start: None, cause: Cause::Beside, open: Vec::new() }
    }

    fn launch(self: &Arc<Self>, options: SessionOptions, begin: Option<Begin>) -> Result<Runtime, Failure> {
        let relay = Relay { host: self.host.clone(), keeper: Arc::downgrade(self), own: OnceLock::new() };
        let relay = Arc::new(relay);
        let runtime = Runtime::begin(options, relay.clone(), self.settings.clone(), begin)?;
        runtime.session.set_updater(Link(Arc::downgrade(self)));
        // Only this function sets it, and only once.
        let _ = relay.own.set((Arc::downgrade(&runtime.session), Arc::downgrade(&runtime.vm)));
        Ok(runtime)
    }

    /// Starts the process that waits, if there is one. Gives false if the session has ended.
    fn follow(self: &Arc<Self>, old: &Runtime) -> bool {
        let cause = if activity::has_kept(&old.vm) {
            Cause::Kept
        } else if let Some(waiting) = activity::next_process(&old.vm) {
            Cause::Activity(waiting)
        } else {
            return false;
        };
        {
            let mut now = self.now.lock();
            let Some(now) = now.as_mut() else { return false };
            now.starts.retain(|t| t.elapsed() < WITHIN);
            if now.starts.len() >= MOST {
                return false;
            }
            now.starts.push(Instant::now());
        }
        self.replace(old.clone(), old.session.options.clone(), cause)
    }

    /// The program has one window for addresses of 32 bits, so there the old runtime has to be gone before the next one begins. Gives it
    /// back when a thread still has it after a while.
    fn let_go(&self, old: Runtime) -> Option<Runtime> {
        let (session, vm) = (Arc::downgrade(&old.session), Arc::downgrade(&old.vm));
        if let Some(now) = self.now.lock().as_mut() {
            now.runtime = None;
        }
        drop(old);
        let start = Instant::now();
        // The last owner gives the window back a moment after it was the last one.
        while (vm.strong_count() > 0 || window::has_runtime()) && start.elapsed() < PATIENCE {
            std::thread::sleep(Duration::from_millis(1));
        }
        let old = Runtime::of(session.upgrade()?, vm.upgrade()?);
        if let Some(now) = self.now.lock().as_mut() {
            now.runtime = Some(old.clone());
        }
        Some(old)
    }

    fn is_starting(&self) -> bool {
        self.now.lock().as_ref().is_some_and(|now| now.starting)
    }

    /// Lets another runtime take the place of one. Gives false if one is being replaced already.
    fn replace(self: &Arc<Self>, old: Runtime, mut options: SessionOptions, cause: Cause) -> bool {
        let set = |starting: bool| {
            self.now.lock().as_mut().map(|now| std::mem::replace(&mut now.starting, starting))
        };
        if set(true) != Some(false) {
            return false;
        }
        let keeper = self.clone();
        let work = move || {
            let (cause, open) = old.carry_over(cause);
            old.retire();
            if let Cause::Stopped(Some(eraser)) = &cause {
                old.session.app.forget_permissions();
                // Whoever asked waits for this, or has given up.
                let _ = eraser.try_send(old.session.erase_files(&old.vm));
            }
            let state = old.session.device.state();
            (options.display, options.orientation, options.theme) =
                (state.display, state.orientation, state.theme);
            options.locale = Some(state.locale);
            let phone = old.session.device.phone();
            options.device = (*phone != Phone::default()).then(|| Box::new((*phone).clone()));
            options.network = old.session.network();
            let os = old.vm.os();
            // The connections of a process end with it.
            os.set_network_policy(NetworkPolicy::Off);
            let (log, motion) = (old.session.log.clone(), old.session.device.motion.at_rest());
            let start = Some(old.session.device.start.settled(os));
            let begin = Begin { pid: os.getpid() + 1, log, motion, start, cause, open };
            // With 64 bits, the old one can go when the next one is there.
            let _old = if old.addresses() == Addresses::Bits32 { keeper.let_go(old) } else { Some(old) };
            let started = keeper.launch(options, Some(begin));
            if let Some(now) = keeper.now.lock().as_mut() {
                now.starting = false;
                if let Ok(runtime) = &started {
                    now.runtime = Some(runtime.clone());
                    if now.unwanted {
                        runtime.retire();
                    }
                }
            }
            keeper.changed.notify_all();
            if let Err(e) = started {
                let trace = format!("the app cannot start again: {}", e.message);
                keeper.host.event(Event::Ended(ExitReason::Crashed { trace }));
            }
        };
        let thread = std::thread::Builder::new().name("again".into()).spawn(work);
        if thread.is_err() {
            set(false);
        }
        thread.is_ok()
    }
}

/// The way from a session back to its keeper.
struct Link(Weak<Keeper>);

impl Updater for Link {
    fn prepare(&self, files: &[String], downgrade: bool) -> Result<Prepared, String> {
        let app = App::inside(&self.0).ok_or("INSTALL_FAILED_INTERNAL_ERROR: the session has ended")?;
        super::device::prepare(&app.runtime(), files, downgrade)
    }

    fn run(&self, update: Update) -> Result<(), String> {
        let app = App::inside(&self.0).ok_or("INSTALL_FAILED_INTERNAL_ERROR: the session has ended")?;
        app.update(&update.files)
    }

    fn replace(&self, own: &Session, cause: Cause) -> Result<(), String> {
        App::inside(&self.0).ok_or("the session has ended")?.next(own, cause)
    }

    fn has_clients(&self) -> bool {
        self.0.upgrade().is_some_and(|keeper| keeper.clients.load(Ordering::Relaxed) > 0)
    }

    #[cfg(feature = "code")]
    fn device(&self) -> Option<Arc<dyn bareapk_shell::Device>> {
        Some(Arc::new(App::inside(&self.0)?))
    }
}

impl Relay {
    /// The runtime of this relay, as long as it exists.
    fn runtime(&self) -> Option<Runtime> {
        let (session, vm) = self.own.get()?;
        Some(Runtime::of(session.upgrade()?, vm.upgrade()?))
    }

    /// Another runtime has taken the place of this one, or nobody has the app any more.
    fn is_over(&self) -> bool {
        self.own.get().is_some_and(|(session, _)| session.upgrade().is_none_or(|own| own.is_retired()))
    }

    /// What follows the end of a process. Gives false if it is the end of the session.
    fn go_on(&self, own: &Runtime, reason: &ExitReason) -> bool {
        if self.keeper.upgrade().is_some_and(|keeper| keeper.is_starting()) {
            return true;
        }
        if matches!(reason, ExitReason::Stopped) {
            return false;
        }
        let session = &own.session;
        // Tests that end their process say so to the one who started them. The app itself starts again. So does an app whose open
        // pages cannot live without what an earlier one has made: on a phone, the end of a tool leaves its process alone.
        if session.has_tests() || session.is_returning() {
            return session.restart().is_ok();
        }
        if matches!(reason, ExitReason::Finished { .. })
            && self.keeper.upgrade().is_some_and(|k| k.follow(own))
        {
            return true;
        }
        // Who controls a phone keeps it when an app has ended, and the log says why.
        session.is_controlled() && !session.is_stopped && session.go_home().is_ok()
    }
}

impl EngineHost for Relay {
    fn event(&self, event: Event) {
        if let Event::Ended(reason) = &event
            && (self.is_over() || self.runtime().is_some_and(|own| self.go_on(&own, reason)))
        {
            return;
        }
        self.host.event(event);
    }

    fn present(&self, frame: FrameView<'_>) {
        if !self.is_over() {
            self.host.present(frame);
        }
    }

    fn window(&self) -> Option<WindowSize> {
        self.host.window()
    }

    fn beat(&self) -> Option<Beat> {
        self.host.beat()
    }

    fn present_scene(&self, scene: &(dyn Any + Send + Sync)) -> bool {
        self.is_over() || self.host.present_scene(scene)
    }

    fn place_own(&self, pictures: &[OwnPicture]) {
        if !self.is_over() {
            self.host.place_own(pictures);
        }
    }

    fn pass(&self) -> bool {
        // Nobody looks at a process that is over.
        self.is_over() || self.host.pass()
    }

    fn rest(&self) -> bool {
        self.is_over() || self.host.rest()
    }

    fn leave_card(&self) -> bool {
        self.is_over() || self.host.leave_card()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: WindowSize = WindowSize { width: 3, height: 4, density: 5 };
    const BEAT: Beat = Beat { until: Duration::from_millis(1), interval: Duration::from_millis(2) };

    /// Gives other answers than a host that does not know a question, and counts the pictures of its own.
    #[derive(Default)]
    struct Host(std::sync::atomic::AtomicUsize);

    impl EngineHost for Host {
        fn event(&self, _: Event) {}

        fn present(&self, _: FrameView<'_>) {}

        fn window(&self) -> Option<WindowSize> {
            Some(SIZE)
        }

        fn beat(&self) -> Option<Beat> {
            Some(BEAT)
        }

        fn present_scene(&self, _: &(dyn Any + Send + Sync)) -> bool {
            true
        }

        fn place_own(&self, pictures: &[OwnPicture]) {
            self.0.fetch_add(pictures.len(), std::sync::atomic::Ordering::Relaxed);
        }

        fn pass(&self) -> bool {
            true
        }

        fn rest(&self) -> bool {
            false
        }

        fn leave_card(&self) -> bool {
            false
        }
    }

    #[test]
    fn a_relay_leaves_no_question_out() {
        let host = Arc::new(Host::default());
        let relay = Relay { host: host.clone(), keeper: Weak::new(), own: OnceLock::new() };
        assert_eq!((relay.window(), relay.beat()), (Some(SIZE), Some(BEAT)));
        assert_eq!((relay.present_scene(&()), relay.pass(), relay.rest()), (true, true, false));
        assert!(!relay.leave_card());
        let picture = OwnPicture { context: 1, left: 0.0, top: 0.0, width: 1.0, height: 1.0 };
        relay.place_own(&[picture; 2]);
        assert_eq!(host.0.load(std::sync::atomic::Ordering::Relaxed), 2);
    }
}
