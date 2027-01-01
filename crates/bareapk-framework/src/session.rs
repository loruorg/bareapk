//! What a session knows about itself: its options, its app, its device and its log.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bareapk_control::{EngineHost, Event, ExitReason, LogLevel, LogLine, Need, Network, SessionOptions};
use bareapk_os::Os;
use bareapk_vm::{Env, Vm};
use parking_lot::{Condvar, Mutex, RwLock};

use crate::app::InstalledApp;
use crate::code::Code;
use crate::device::Device;
use crate::drawing::{self, Drawing};
use crate::instrument::Tests;
use crate::launch::{Begin, Cause, Waiting};
use crate::timeline::Timeline;
use crate::trial::Trial;

/// Another version of the app that was checked and waits.
#[derive(Clone, Debug)]
pub(crate) struct Update {
    /// Copies in the profile.
    pub files: Vec<PathBuf>,
    /// Name of the version.
    pub version: String,
}

/// Another app that this one brings. It needs a session of its own.
#[derive(Clone, Debug)]
pub(crate) struct Other {
    /// Copies in the profile, for the host.
    pub files: Vec<PathBuf>,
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

    /// Ends the process of this session and starts the app as from the home screen.
    fn restart(&self, own: &Session) -> Result<(), String>;
}

pub(crate) struct Session {
    pub options: SessionOptions,
    pub host: Arc<dyn EngineHost>,
    /// `android:process` of what runs here. Parts of the app with another one run here too.
    pub process: String,
    /// What this process was started for. The first activity takes it.
    pub waiting: Mutex<Option<Waiting>>,
    /// This process has another version of the app than the one before it.
    pub is_update: bool,
    pub app: Arc<InstalledApp>,
    /// What tools installed beside the app.
    beside: RwLock<Vec<Arc<InstalledApp>>>,
    /// What this process runs in place of the app's first activity.
    pub tests: Option<Tests>,
    pub device: Device,
    pub os: Arc<Os>,
    pub log: Arc<Log>,
    pub timeline: Arc<Timeline>,
    pub code: Arc<Code>,
    pub drawing: Drawing,
    disabled_changes: OnceLock<Vec<i64>>,
    shell_rights: RwLock<ShellRights>,
    /// The network of the device now. The options have that of the start.
    network: RwLock<Network>,
    /// What must stop with the session.
    helpers: Mutex<Vec<Box<dyn FnOnce() + Send>>>,
    ended: OnceLock<ExitReason>,
    retired: AtomicBool,
    updater: OnceLock<Box<dyn Updater>>,
    /// What the host has heard of already.
    needs: Mutex<HashSet<Need>>,
    trial: OnceLock<Trial>,
    /// The version of Vulkan that apps get, once somebody has asked.
    vulkan: OnceLock<Option<u32>>,
}

/// The permissions of the shell that a test has taken for its process.
#[derive(Default)]
pub(crate) enum ShellRights {
    #[default]
    None,
    Some(Vec<String>),
    All,
}

impl ShellRights {
    fn cover(&self, permission: &str) -> bool {
        match self {
            Self::None => false,
            Self::Some(names) => names.iter().any(|name| name == permission),
            Self::All => true,
        }
    }
}

/// Whether a fault has ended the app. One in machine code ends it with 128 and the number of a signal: `SIGILL`, `SIGABRT`,
/// `SIGBUS`, `SIGFPE` or `SIGSEGV`.
fn is_crash(reason: &ExitReason) -> bool {
    matches!(reason, ExitReason::Crashed { .. } | ExitReason::Finished { code: 132 | 134 | 135 | 136 | 139 })
}

/// The place of the session in the extensions of its runtime.
#[derive(Default)]
struct Slot(OnceLock<Arc<Session>>);

impl Session {
    pub fn new(
        options: SessionOptions,
        host: Arc<dyn EngineHost>,
        app: InstalledApp,
        beside: Vec<InstalledApp>,
        device: Device,
        os: Arc<Os>,
        begin: Option<Begin>,
        timeline: Arc<Timeline>,
    ) -> Arc<Self> {
        let (log, cause) = match begin {
            Some(begin) => (begin.log, begin.cause),
            None => {
                let new = Log { host: host.clone(), lines: Mutex::default(), more: Condvar::new() };
                (Arc::new(new), Cause::Restart)
            }
        };
        let is_update = matches!(cause, Cause::Update);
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
            Cause::Update | Cause::Restart => {}
        }
        Arc::new(Self {
            network: RwLock::new(options.network.clone()),
            options,
            host,
            process,
            waiting: Mutex::new(waiting),
            is_update,
            app: Arc::new(app),
            beside: RwLock::new(beside.into_iter().map(Arc::new).collect()),
            tests,
            device,
            os,
            log,
            timeline,
            code: Arc::default(),
            drawing: Drawing::default(),
            disabled_changes: OnceLock::new(),
            shell_rights: RwLock::default(),
            helpers: Mutex::default(),
            ended: OnceLock::new(),
            retired: AtomicBool::new(false),
            updater: OnceLock::new(),
            needs: Mutex::default(),
            trial: OnceLock::new(),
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

    /// Watches the first seconds of the session, which use what earlier ones have left.
    pub fn set_trial(&self, trial: Trial) {
        if let Some(news) = trial.news {
            self.log.write(0, LogLevel::Warn, "BareAPK".into(), news.into());
        }
        // A session has one start.
        let _ = self.trial.set(trial);
    }

    pub fn end_trial(&self, has_crashed: bool) {
        if let Some(trial) = self.trial.get() {
            trial.end(has_crashed);
        }
    }

    pub fn network(&self) -> Network {
        self.network.read().clone()
    }

    pub fn set_network(&self, network: Network) {
        *self.network.write() = network;
    }

    /// The app, followed by the packages beside it.
    pub fn packages(&self) -> Vec<Arc<InstalledApp>> {
        std::iter::once(&self.app).chain(&*self.beside.read()).cloned().collect()
    }

    pub fn package(&self, name: &str) -> Option<Arc<InstalledApp>> {
        if name == self.app.package() {
            return Some(self.app.clone());
        }
        self.beside.read().iter().find(|b| b.package() == name).cloned()
    }

    /// Lets the kernel give internet sockets only to an app that may have them.
    pub fn follow_internet(&self) {
        self.os.forbid_internet(!self.may("android.permission.INTERNET"));
    }

    /// If the process may do something: its packages share a user, and so their permissions.
    pub fn may(&self, permission: &str) -> bool {
        self.shell_rights.read().cover(permission)
            || self.packages().iter().any(|app| app.has_permission(permission))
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

    pub fn remove_package(&self, name: &str) {
        self.beside.write().retain(|b| b.package() != name);
        self.follow_internet();
    }

    /// The package that this process started with: that of the app, or the one that the tests are for.
    pub fn first_package(&self) -> Arc<InstalledApp> {
        self.tests.as_ref().and_then(|t| self.package(&t.target)).unwrap_or_else(|| self.app.clone())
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

    /// If the parts of a process run here. Packages beside the app have no process of their own, and neither has the system.
    pub fn runs(&self, process: &str) -> bool {
        let package = process.split(':').next().unwrap_or_default();
        process == self.process
            || process == crate::system::PACKAGE
            || self.tests.is_some() && process == self.app.manifest.application.process
            || self.beside.read().iter().any(|b| b.package() == package)
    }

    /// Writes an error of Rust code into the log of the app.
    pub fn log_error(&self, tag: &str, text: &str) {
        self.log.write(0, LogLevel::Error, tag.to_owned(), text.to_owned());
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

    /// Tells the host that the session is over. Only the first reason counts.
    pub fn end(&self, reason: ExitReason) {
        let reason = self.drawing.explain(reason);
        if self.ended.set(reason.clone()).is_ok() {
            drawing::tell(self);
            // The host can end the process when it hears of the end.
            self.end_trial(is_crash(&reason));
            self.stop_helpers();
            self.host.event(Event::Ended(reason));
        }
    }

    /// Deletes the data of the app and ends the session. The host hears it last, because then it can end the process.
    pub fn erase(&self, vm: &Arc<Vm>) -> bareapk_os::Result<()> {
        // No code of the app runs again, so that it cannot write what is deleted.
        if let Ok(frozen) = vm.freeze() {
            std::mem::forget(frozen);
        }
        self.code.freeze();
        // What the system keeps for the app goes too. Most apps have neither of the two files.
        let profile = &self.options.profile;
        for file in [crate::services::locale::file(profile), crate::services::ui_mode::theme_file(profile)] {
            // An empty one is the same as none, and it takes the place of a text that is still on its way.
            if bareapk_os::on_its_way(&file).is_some() || file.exists() {
                bareapk_os::save(file, Vec::new());
            }
        }
        // So does what pages have stored, once their browser is gone.
        self.stop_helpers();
        if let Err(e) = crate::web::erase(profile) {
            self.log_error("ActivityManager", &format!("cannot delete what pages have stored: {e}"));
        }
        let erased = crate::files::remove_all(vm.os(), &self.app.data_dir());
        self.end(ExitReason::Stopped);
        erased
    }

    /// Runs `stop` when the session ends, for threads and connections of the computer that would go on without it.
    pub fn at_end(&self, stop: impl FnOnce() + Send + 'static) {
        self.helpers.lock().push(Box::new(stop));
        if self.has_ended() {
            // It ended a moment ago and does not look again.
            self.stop_helpers();
        }
    }

    /// Tells the host and the log of the app, once for each thing, that the app needs something that is not here. `message` is for
    /// people and says what they can do.
    pub fn needs(&self, what: Need, message: &str) {
        if self.needs.lock().insert(what) {
            self.log.write(0, LogLevel::Warn, "BareAPK".into(), message.to_owned());
            self.host.event(Event::Needs { what, message: message.to_owned() });
        }
    }

    fn stop_helpers(&self) {
        let all = std::mem::take(&mut *self.helpers.lock());
        all.into_iter().for_each(|stop| stop());
    }

    /// Another process takes the place of this one. Its threads that do not run Java code see that it has ended.
    pub fn retire(&self) {
        self.retired.store(true, Ordering::Relaxed);
        if let Some(tests) = &self.tests {
            tests.crashed();
        }
        self.end(ExitReason::Stopped);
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

    pub fn prepare_install(&self, files: &[String]) -> Result<Prepared, String> {
        self.updater()?.prepare(files, false)
    }

    /// Starts the app again after its tests have ended.
    pub fn restart(&self) -> Result<(), String> {
        self.updater()?.restart(self)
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

/// The last lines of the log. Each new one also goes to the host.
pub(crate) struct Log {
    host: Arc<dyn EngineHost>,
    lines: Mutex<Lines>,
    more: Condvar,
}

#[derive(Default)]
struct Lines {
    kept: VecDeque<LogLine>,
    /// How many there were in all.
    count: u64,
}

const MOST_LINES: usize = 20_000;

impl Log {
    pub fn write(&self, thread: u32, level: LogLevel, tag: String, message: String) {
        let time_ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_millis() as u64);
        let line = LogLine { time_ms, level, tag, message, thread };
        {
            let mut lines = self.lines.lock();
            if lines.kept.len() == MOST_LINES {
                lines.kept.pop_front();
            }
            lines.kept.push_back(line.clone());
            lines.count += 1;
        }
        self.more.notify_all();
        self.host.event(Event::Log(line));
    }

    /// The newest lines that are important enough, oldest first.
    pub fn last(&self, level: LogLevel, limit: usize) -> Vec<LogLine> {
        let lines = self.lines.lock();
        let mut out: Vec<_> =
            lines.kept.iter().rev().filter(|l| l.level >= level).take(limit).cloned().collect();
        out.reverse();
        out
    }

    /// The lines after the one with a number, with their numbers. When there is none it waits for one, at most for `wait`.
    pub fn since(&self, number: u64, wait: Duration) -> Vec<(u64, LogLine)> {
        let mut lines = self.lines.lock();
        if lines.count <= number && !wait.is_zero() {
            self.more.wait_for(&mut lines, wait);
        }
        let first = lines.count - lines.kept.len() as u64;
        let skip = number.saturating_sub(first) as usize;
        let numbered = (first + 1..).zip(&lines.kept).skip(skip);
        numbered.map(|(number, line)| (number, line.clone())).collect()
    }

    pub fn clear(&self) {
        self.lines.lock().kept.clear();
    }
}
