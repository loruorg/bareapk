//! What a session knows about itself: its process, its app, its device and its log.

mod log;
mod shared;

use std::ops::Deref;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use bareapk_control::{EngineHost, Event, ExitReason, LogLevel, SessionOptions};
use bareapk_os::Os;
use bareapk_shell::{JavaProgram, User};
use bareapk_vm::{Env, Vm};
use parking_lot::{Mutex, RwLock};

use crate::app::InstalledApp;
use crate::code::Code;
use crate::device::Device;
use crate::drawing::{self, Drawing};
use crate::engine::copies::Copies;
use crate::instrument::Tests;
use crate::launch::{Begin, Cause, Open, Waiting};
use crate::processes::{self, Process};
use crate::quiet::Quiet;
use crate::timeline::Timeline;

pub(crate) use log::Log;
pub(crate) use shared::{Shared, ShellRights};

/// Another version of the app that was checked and waits.
#[derive(Clone, Debug)]
pub(crate) struct Update {
    pub files: Arc<Copies>,
    /// Name of the version.
    pub version: String,
}

/// Another app that this one brings. It needs a session of its own.
#[derive(Clone, Debug)]
pub(crate) struct Other {
    pub files: Arc<Copies>,
    pub package: String,
    pub label: String,
}

#[derive(Clone, Debug)]
pub(crate) enum Prepared {
    Update(Update),
    Other(Other),
}

/// Puts another version in the place of the app. The session does not know who can do that.
pub(crate) trait Updater: Send + Sync {
    /// Checks files of the device and keeps copies. An error has the form of the package manager.
    fn prepare(&self, files: &[String], downgrade: bool) -> Result<Prepared, String>;

    /// Ends this process and starts the new version. All threads that run Java code stop, so none of them can call it.
    fn run(&self, update: Update) -> Result<(), String>;

    /// Ends the process of this session and starts another one.
    fn replace(&self, own: &Session, cause: Cause) -> Result<(), String>;

    /// If a client of `adb` is connected to the device.
    fn has_clients(&self) -> bool;

    /// The device as a person with a shell has it. It goes on when the first process is replaced. None after the end of the session.
    #[cfg(feature = "code")]
    fn device(&self) -> Option<Arc<dyn bareapk_shell::Device>>;
}

/// One process of the app. What it has together with others is in [`Shared`].
pub(crate) struct Session {
    shared: Arc<Shared>,
    /// What this process is beside the first one. None for the first one itself.
    other: Option<Arc<Process>>,
    /// `android:process` of what runs here. Parts of the app with another one run here too.
    pub process: String,
    /// What this process was started for. The first activity takes it.
    pub waiting: Mutex<Option<Waiting>>,
    /// Activities that were open in the process before this one, and that open again.
    pub open: Mutex<Vec<Open>>,
    /// None of them has shown itself yet.
    returns: AtomicBool,
    /// This process has another version of the app than the one before it.
    pub is_update: bool,
    /// This process has nothing of the app, and starts it in one beside.
    pub opens_beside: bool,
    /// The device has only just started. No process after this one hears of that.
    pub is_at_boot: bool,
    /// The package that this process started with: that of the app, or the one that the tests are for.
    first: Arc<InstalledApp>,
    /// What this process runs in place of the app's first activity, or a tool that came into it later.
    tests: RwLock<Option<Arc<Tests>>>,
    pub os: Arc<Os>,
    /// The user of the app. An isolated process has another one.
    user: u32,
    is_isolated: bool,
    /// The kernel through which databases are opened. All processes have that of the first one: so they share locks, and a file stays
    /// open for the others when the process that has opened it ends.
    pub databases: Arc<Os>,
    /// The log of the app, in which the lines of this process have its number.
    pub log: Log,
    pub timeline: Arc<Timeline>,
    /// The machine code of the app, which calls into the runtime of this process.
    pub code: Arc<Code>,
    pub drawing: Drawing,
    /// Lets this process rest when it does nothing that somebody sees.
    pub quiet: OnceLock<Quiet>,
    /// What the platform has turned off for the app, or for the one that the tests of this process are for.
    disabled_changes: OnceLock<Vec<i64>>,
    /// What must stop with the session.
    helpers: Mutex<Vec<Box<dyn FnOnce() + Send>>>,
    ended: OnceLock<ExitReason>,
    retired: AtomicBool,
    /// The version of Vulkan that apps get, once somebody has asked.
    vulkan: OnceLock<Option<u32>>,
}

impl Deref for Session {
    type Target = Shared;

    fn deref(&self) -> &Shared {
        &self.shared
    }
}

/// Whether a fault has ended the app. One in machine code ends it with 128 and the number of a signal: `SIGILL`, `SIGABRT`,
/// `SIGBUS`, `SIGFPE` or `SIGSEGV`.
pub(crate) fn is_crash(reason: &ExitReason) -> bool {
    matches!(reason, ExitReason::Crashed { .. } | ExitReason::Finished { code: 132 | 134 | 135 | 136 | 139 })
}

/// The place of the session in the extensions of its runtime.
#[derive(Default)]
struct Slot(OnceLock<Arc<Session>>);

/// If the shell of a phone may do something. It may do what its tools need, and see no window that wants no pictures.
pub(crate) fn shell_may(permission: &str) -> bool {
    permission != "android.permission.CAPTURE_SECURE_VIDEO_OUTPUT"
}

impl Drop for Session {
    /// The caches of drawing belong to the whole program. They have texts and fonts of this app, and nobody asks for those again.
    fn drop(&mut self) {
        bareapk_gfx::clear_caches();
    }
}

impl Session {
    pub fn new(
        options: SessionOptions,
        host: Arc<dyn EngineHost>,
        app: InstalledApp,
        beside: Vec<InstalledApp>,
        mut device: Device,
        os: Arc<Os>,
        begin: Option<Begin>,
        timeline: Arc<Timeline>,
    ) -> Arc<Self> {
        let is_at_boot = begin.as_ref().is_none_or(|begin| matches!(begin.cause, Cause::Beside));
        let (log, cause, open) = match begin {
            Some(begin) => {
                device.motion = begin.motion;
                (begin.log.of(os.getpid()), begin.cause, begin.open)
            }
            None => (Log::new(host.clone(), os.getpid()), Cause::Restart, Vec::new()),
        };
        let is_update = matches!(cause, Cause::Update);
        // An activity that the app itself has left behind ends like each other one when it fails.
        let returns = !open.is_empty() && !matches!(cause, Cause::Kept);
        let is_stopped = matches!(cause, Cause::Stopped(_) | Cause::Beside);
        let opens_beside = matches!(cause, Cause::Beside);
        let mut process = app.manifest.application.process.clone();
        let (mut waiting, mut tests) = (None, None);
        match cause {
            Cause::Activity(activity) => {
                process.clone_from(&activity.process);
                waiting = Some(activity);
            }
            Cause::Tests(new) => {
                if let Some(target) = beside.iter().find(|b| b.package() == new.target) {
                    process.clone_from(&target.manifest.application.process);
                }
                tests = Some(new);
            }
            Cause::Stopped(_) | Cause::Beside => {
                crate::phone::home_process(&device.phone()).clone_into(&mut process);
            }
            Cause::Update | Cause::Restart | Cause::Kept => {}
        }
        let app = Arc::new(app);
        let beside: Vec<_> = beside.into_iter().map(Arc::new).collect();
        // The target of tests is the app or a package beside it.
        let target = tests.as_ref().and_then(|t: &Tests| beside.iter().find(|b| b.package() == t.target));
        Arc::new(Self {
            first: target.unwrap_or(&app).clone(),
            shared: Arc::new(Shared::new(options, host, app, beside, device, log.clone(), is_stopped)),
            other: None,
            process,
            waiting: Mutex::new(waiting),
            returns: AtomicBool::new(returns),
            open: Mutex::new(open),
            is_update,
            opens_beside,
            is_at_boot,
            tests: RwLock::new(tests.map(Arc::new)),
            log,
            user: os.getuid(),
            is_isolated: false,
            databases: os.clone(),
            os,
            timeline,
            code: Arc::default(),
            drawing: Drawing::default(),
            quiet: OnceLock::new(),
            disabled_changes: OnceLock::new(),
            helpers: Mutex::default(),
            ended: OnceLock::new(),
            retired: AtomicBool::new(false),
            vulkan: OnceLock::new(),
        })
    }

    /// Whether the app says that it needs Vulkan. Others read nothing about it in a list, because a look for the card takes time.
    pub fn requires_vulkan(&self) -> bool {
        #[cfg(feature = "code")]
        return crate::guest::requires_vulkan(&self.app.manifest);
        #[cfg(not(feature = "code"))]
        false
    }

    /// The version of Vulkan of the graphics card, for an app that gets it.
    pub fn vulkan(self: &Arc<Self>) -> Option<u32> {
        *self.vulkan.get_or_init(|| {
            #[cfg(feature = "code")]
            {
                let version = crate::guest::vulkan_version(self);
                if version.is_none() && self.requires_vulkan() {
                    crate::guest::note_no_vulkan(self);
                }
                version
            }
            #[cfg(not(feature = "code"))]
            None
        })
    }

    /// The process of our own screens, such as the home screen, when they are in none of the app.
    pub fn home_process(&self) -> &'static str {
        crate::phone::home_process(&self.device.phone())
    }

    /// The session of another process of the same app, on a kernel that comes from this one.
    pub fn beside(&self, process: Arc<Process>, os: Arc<Os>) -> Arc<Self> {
        Arc::new(Self {
            first: process.owner().clone(),
            shared: self.shared.clone(),
            process: process.name().to_owned(),
            tests: RwLock::new(process.tool().cloned()),
            waiting: Mutex::default(),
            open: Mutex::default(),
            returns: AtomicBool::new(false),
            is_update: false,
            opens_beside: false,
            is_at_boot: false,
            log: self.log.of(os.getpid()),
            user: self.user,
            is_isolated: process.program().is_none() && os.getuid() != self.user,
            // An isolated one has no right to the files of the app.
            databases: if os.getuid() == self.user { self.databases.clone() } else { os.clone() },
            os,
            other: Some(process),
            timeline: Arc::new(Timeline::new(None)),
            code: Arc::default(),
            drawing: Drawing::default(),
            quiet: OnceLock::new(),
            disabled_changes: OnceLock::new(),
            helpers: Mutex::default(),
            ended: OnceLock::new(),
            retired: AtomicBool::new(false),
            vulkan: OnceLock::new(),
        })
    }

    /// What this process is beside the first one. None for the first one itself.
    pub fn other(&self) -> Option<&Arc<Process>> {
        self.other.as_ref()
    }

    /// What this process runs in place of the app.
    pub fn program(&self) -> Option<&JavaProgram> {
        self.other.as_ref().and_then(|own| own.program())
    }

    /// If this process is there for an isolated service and nothing else.
    pub fn is_isolated(&self) -> bool {
        self.is_isolated
    }

    /// The same as [`Shared::may`] for this process. An isolated one has no permission at all, and a program of the shell has those that
    /// tools need.
    pub fn may(&self, permission: &str) -> bool {
        let is_of_shell =
            self.program().is_some() && [User::SHELL.uid, User::ROOT.uid].contains(&self.os.getuid());
        is_of_shell && shell_may(permission) || !self.is_isolated && self.shared.may(permission)
    }

    /// Lets the kernel give internet sockets only to an app that may have them.
    pub fn follow_internet(&self) {
        self.os.forbid_internet(!self.may("android.permission.INTERNET"));
    }

    pub fn set_shell_rights(&self, rights: ShellRights) {
        *self.shell_rights.write() = rights;
        self.follow_internet();
    }

    /// Adds a package beside the app, in the place of its older version.
    pub fn add_package(&self, new: InstalledApp) {
        self.remove_package(new.package());
        self.beside.write().push(Arc::new(new));
        self.follow_internet();
    }

    /// The user of the app.
    pub fn user(&self) -> u32 {
        self.user
    }

    /// If a package is installed beside the app.
    pub fn has_beside(&self) -> bool {
        !self.beside.read().is_empty()
    }

    pub fn remove_package(&self, name: &str) {
        self.beside.write().retain(|b| b.package() != name);
        self.follow_internet();
    }

    /// If a tool controls the device: tests that have their own package as the target, in this process or in their own.
    pub fn has_tool(&self) -> bool {
        self.tests().is_some_and(|tests| tests.target != self.app.package()) || self.processes.have_tool()
    }

    /// If this process has the home screen and nothing of the app, which somebody has stopped or which has ended.
    pub fn is_of_home(&self) -> bool {
        self.other.as_ref().map_or(self.is_stopped, |own| own.is_of_home())
    }

    /// If somebody controls the device from outside: with a tool in this process, or through `adb`. Like a phone, the device
    /// then goes on when the app has ended. Tests of the app itself decide alone what comes after an activity.
    pub fn is_controlled(&self) -> bool {
        self.has_tool() || !self.has_tests() && self.updater.get().is_some_and(|u| u.has_clients())
    }

    /// The tests that run in this process.
    pub fn tests(&self) -> Option<Arc<Tests>> {
        self.tests.read().clone()
    }

    /// If tests of the app or a tool look at the device, from whatever process.
    pub fn has_tests(&self) -> bool {
        self.tests.read().is_some() || self.processes.have_tool()
    }

    /// A tool comes into the process, or it could not begin.
    pub fn set_tool(&self, tests: Option<Arc<Tests>>) {
        *self.tests.write() = tests;
    }

    pub fn first_package(&self) -> &Arc<InstalledApp> {
        &self.first
    }

    /// Changes of the platform that are off for the app. The first call reads them from files.
    pub fn disabled_changes(&self) -> &[i64] {
        // Another thread can read them already, and a collection must not wait for that one.
        bareapk_vm::outside(|| {
            self.disabled_changes.get_or_init(|| crate::services::activity::read_disabled(self))
        })
    }

    /// If a change of the platform is on for the app. `since` is the version that brought it.
    pub fn has_change(&self, id: i64, since: u32) -> bool {
        self.device.api >= since && self.disabled_changes().binary_search(&id).is_err()
    }

    /// If the parts of a process run here. The system has no process of its own. Packages beside the app have one only where several
    /// runtimes can be.
    pub fn runs(&self, process: &str) -> bool {
        if process == self.process || process == crate::system::PACKAGE {
            return true;
        }
        let package = process.split(':').next().unwrap_or_default();
        !processes::can_split(self)
            && (self.tests().is_some() && process == self.app.manifest.application.process
                || self.beside.read().iter().any(|b| b.package() == package))
    }

    pub fn attach(self: &Arc<Self>, vm: &Vm) {
        // A runtime has one session for its whole life, so a second call changes nothing.
        let _ = vm.extension::<Slot>().0.set(self.clone());
        let own = Arc::downgrade(self);
        vm.log_to(move |level, text| {
            let level = match level {
                'E' => LogLevel::Error,
                'F' => LogLevel::Fatal,
                'I' => LogLevel::Info,
                _ => LogLevel::Warn,
            };
            if let Some(session) = own.upgrade() {
                session.log.write(0, level, "System".into(), text.into());
            }
        });
    }

    /// Writes what all threads of this process do into the log.
    pub fn log_stacks(&self, vm: &Vm) {
        let text = format!("Threads of {}\n{}", self.process, vm.describe_threads());
        self.log.write(0, LogLevel::Error, "ActivityManager".into(), text);
    }

    /// The number of this process among those of the app.
    pub fn number(&self) -> u64 {
        self.other.as_ref().map_or(processes::FIRST, |own| own.number())
    }

    pub fn log_death(&self) {
        let text = format!("Process {} (pid {}) has died", self.process, self.os.getpid());
        self.log.write(0, LogLevel::Info, "ActivityManager".into(), text);
    }

    /// The process is over, and with the first one the session, which the host hears. Only the first reason counts.
    pub fn end(&self, reason: ExitReason) {
        let is_end_of_app = matches!(reason, ExitReason::Finished { .. } | ExitReason::Crashed { .. });
        if self.other.is_none() && is_end_of_app && self.processes.outlives(is_crash(&reason)) {
            if is_crash(&reason) {
                self.end_trial(true);
            }
            return;
        }
        self.end_for_good(reason);
    }

    /// The same, also when activities of other processes are open.
    pub fn end_for_good(&self, reason: ExitReason) {
        let reason = self.drawing.explain(reason);
        if self.ended.set(reason.clone()).is_ok() {
            drawing::tell(self);
            if let Some(other) = &self.other {
                // The app goes on in the first process, and the host hears nothing of this one.
                self.stop_helpers();
                return other.end(&reason);
            }
            self.processes.end_all();
            // The host can end the process when it hears of the end.
            self.end_trial(is_crash(&reason));
            self.stop_helpers();
            self.host.event(Event::Ended(reason));
        }
    }

    /// Deletes the data of the app and ends the session. The host hears it last, because then it can end the process.
    pub fn erase(&self, vm: &Arc<Vm>) -> Result<(), String> {
        // No code of the app runs again, so that it cannot write what is deleted.
        if let Ok(frozen) = vm.freeze() {
            std::mem::forget(frozen);
        }
        self.code.freeze();
        self.stop_helpers();
        let erased = self.erase_files(vm);
        self.end(ExitReason::Stopped);
        erased
    }

    /// Deletes the data of an app that does not run.
    pub fn erase_files(&self, vm: &Vm) -> Result<(), String> {
        self.erase_kept();
        crate::files::erase_package(vm.os(), self.app.package())
    }

    /// Deletes what the system keeps for the app outside of its folder.
    pub fn erase_kept(&self) {
        // What the system keeps for the app goes too. Most apps have neither of the two files.
        let profile = &self.options.profile;
        for file in [crate::services::locale::file(profile), crate::services::ui_mode::theme_file(profile)] {
            // An empty one is the same as none, and it takes the place of a text that is still on its way.
            if bareapk_os::on_its_way(&file).is_some() || file.exists() {
                bareapk_os::save(file, Vec::new());
            }
        }
        // So does what pages have stored.
        if let Err(e) = crate::web::erase(profile) {
            self.log_error("ActivityManager", &format!("cannot delete what pages have stored: {e}"));
        }
    }

    /// Runs `stop` when the session ends, for threads and connections of the computer that would go on without it.
    pub fn at_end(&self, stop: impl FnOnce() + Send + 'static) {
        self.helpers.lock().push(Box::new(stop));
        if self.has_ended() {
            // It ended a moment ago and does not look again.
            self.stop_helpers();
        }
    }

    fn stop_helpers(&self) {
        let all = std::mem::take(&mut *self.helpers.lock());
        all.into_iter().for_each(|stop| stop());
    }

    /// Another process takes the place of this one. Its threads that do not run Java code see that it has ended.
    pub fn retire(&self) {
        self.retired.store(true, Ordering::Relaxed);
        // Who waits for a tool with a process of its own hears of the end when that process is gone.
        if let Some(tests) = self.tests().filter(|_| self.other.is_none()) {
            tests.over();
        }
        self.end(ExitReason::Stopped);
    }

    /// Waits until another process has taken the place of this one, or until the time is over.
    pub fn wait_for_retirement(&self, most: Duration) {
        const PAUSE: Duration = Duration::from_millis(5);
        let end = Instant::now() + most;
        while !self.is_retired() && Instant::now() < end {
            std::thread::sleep(PAUSE);
        }
    }

    pub fn is_retired(&self) -> bool {
        self.retired.load(Ordering::Relaxed)
    }

    pub fn set_updater(&self, updater: impl Updater + 'static) {
        // A session belongs to one keeper for its whole life.
        let _ = self.updater.set(Box::new(updater));
    }

    fn updater(&self) -> Result<&dyn Updater, String> {
        let updater = self.updater.get().map(|u| &**u);
        updater.ok_or_else(|| "INSTALL_FAILED_INTERNAL_ERROR: this session cannot replace its app".into())
    }

    /// The device for the shell of a person, see [`Updater::device`].
    #[cfg(feature = "code")]
    pub fn device_of_person(&self) -> Option<Arc<dyn bareapk_shell::Device>> {
        if self.other.is_some() {
            return self.processes.first_session()?.device_of_person();
        }
        self.updater.get()?.device()
    }

    pub fn prepare_install(&self, files: &[String]) -> Result<Prepared, String> {
        self.updater()?.prepare(files, false)
    }

    /// Starts the app again after its tests have ended.
    pub fn restart(&self) -> Result<(), String> {
        self.updater()?.replace(self, Cause::Restart)
    }

    /// The app has ended, and the home screen gets the process.
    pub fn go_home(&self) -> Result<(), String> {
        self.updater()?.replace(self, Cause::Stopped(None))
    }

    /// If the open activities of the process before this one are still on their way.
    pub fn is_returning(&self) -> bool {
        self.returns.load(Ordering::Relaxed)
    }

    /// An activity is on the screen and has nothing more to do.
    pub fn arrive(&self) {
        self.returns.store(false, Ordering::Relaxed);
    }

    /// Gives a stopped app a process again, with the activity that waits for it.
    pub fn wake(&self, waiting: Waiting) -> Result<(), String> {
        self.updater()?.replace(self, Cause::Activity(waiting))
    }

    pub fn run_update(&self, update: Update) -> Result<(), String> {
        self.updater()?.run(update)
    }

    pub fn has_ended(&self) -> bool {
        self.ended.get().is_some()
    }
}

/// The session of a runtime.
///
/// # Panics
/// In a runtime that was started without [`start`](crate::start), which only tests of single natives do.
pub(crate) fn session(env: &Env) -> Arc<Session> {
    of(env.vm()).expect("this runtime has no session")
}

/// The number of the user that the app has. Services compare with it, because they can run for an isolated process too.
pub(crate) fn app_user(env: &Env) -> u32 {
    session(env).user
}

pub(crate) fn of(vm: &Vm) -> Option<Arc<Session>> {
    vm.extension::<Slot>().0.get().cloned()
}

/// The level of a priority as Android counts them.
pub(crate) fn log_level(priority: i32) -> LogLevel {
    match priority {
        ..=2 => LogLevel::Verbose,
        3 => LogLevel::Debug,
        4 => LogLevel::Info,
        5 => LogLevel::Warn,
        6 => LogLevel::Error,
        7.. => LogLevel::Fatal,
    }
}
