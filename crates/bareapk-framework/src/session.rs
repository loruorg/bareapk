//! What a session knows about itself: its options, its app, its device and its log.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bareapk_control::{EngineHost, Event, ExitReason, LogLevel, LogLine, SessionOptions};
use bareapk_native::Jni;
use bareapk_os::Os;
use bareapk_vm::{Env, Vm};
use parking_lot::{Condvar, Mutex};

use crate::app::InstalledApp;
use crate::device::Device;
use crate::launch::{Begin, Waiting};

/// Another version of the app that was checked and waits.
#[derive(Clone, Debug)]
pub(crate) struct Update {
    /// Copies in the profile.
    pub files: Vec<PathBuf>,
    /// Name of the version.
    pub version: String,
}

/// Puts another version in the place of the app. The session does not know who can do that.
pub(crate) trait Updater: Send + Sync {
    /// Checks files of the device and keeps copies. An error has the form of the package manager.
    fn prepare(&self, files: &[String], downgrade: bool) -> Result<Update, String>;

    /// Ends this process and starts the new version. All threads that run Java code stop, so none of them can call it.
    fn run(&self, update: Update) -> Result<(), String>;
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
    pub app: InstalledApp,
    pub device: Device,
    pub os: Arc<Os>,
    pub log: Arc<Log>,
    pub start: Instant,
    /// What must stop with the session.
    helpers: Mutex<Vec<Box<dyn FnOnce() + Send>>>,
    ended: OnceLock<ExitReason>,
    retired: AtomicBool,
    jni: OnceLock<Arc<Jni>>,
    updater: OnceLock<Box<dyn Updater>>,
}

/// The place of the session in the extensions of its runtime.
#[derive(Default)]
struct Slot(OnceLock<Arc<Session>>);

impl Session {
    pub fn new(
        options: SessionOptions,
        host: Arc<dyn EngineHost>,
        app: InstalledApp,
        device: Device,
        os: Arc<Os>,
        begin: Option<Begin>,
    ) -> Arc<Self> {
        let is_update = begin.as_ref().is_some_and(|b| b.waiting.is_none());
        let (log, waiting) = match begin {
            Some(begin) => (begin.log, begin.waiting),
            None => {
                let new = Log { host: host.clone(), lines: Mutex::default(), more: Condvar::new() };
                (Arc::new(new), None)
            }
        };
        let main = &app.manifest.application.process;
        let process = waiting.as_ref().map_or_else(|| main.clone(), |w| w.process.clone());
        Arc::new(Self {
            options,
            host,
            process,
            waiting: Mutex::new(waiting),
            is_update,
            app,
            device,
            os,
            log,
            start: Instant::now(),
            helpers: Mutex::default(),
            ended: OnceLock::new(),
            retired: AtomicBool::new(false),
            jni: OnceLock::new(),
            updater: OnceLock::new(),
        })
    }

    /// Writes an error of Rust code into the log of the app.
    pub fn log_error(&self, tag: &str, text: &str) {
        self.log.write(0, LogLevel::Error, tag.to_owned(), text.to_owned());
    }

    pub fn attach(self: &Arc<Self>, vm: &Vm) {
        // A runtime has one session for its whole life, so a second call changes nothing.
        let _ = vm.extension::<Slot>().0.set(self.clone());
    }

    pub fn set_jni(&self, jni: Arc<Jni>) {
        // The runtime of a session has one linker for its whole life.
        let _ = self.jni.set(jni);
    }

    pub fn jni(&self) -> Option<Arc<Jni>> {
        self.jni.get().cloned()
    }

    /// What the machine code of the app wanted and nobody has written, with the number of calls.
    pub fn missing_native(&self) -> Vec<(String, u64)> {
        self.jni.get().and_then(|j| j.process()).map(|p| p.missing()).unwrap_or_default()
    }

    /// Tells the host that the session is over. Only the first reason counts.
    pub fn end(&self, reason: ExitReason) {
        if self.ended.set(reason.clone()).is_ok() {
            for stop in std::mem::take(&mut *self.helpers.lock()) {
                stop();
            }
            self.host.event(Event::Ended(reason));
        }
    }

    /// Deletes the data of the app and ends the session. The host hears it last, because then it can end the process.
    pub fn erase(&self, vm: &Arc<Vm>) -> bareapk_os::Result<()> {
        // No code of the app runs again, so that it cannot write what is deleted.
        if let Ok(frozen) = vm.freeze() {
            std::mem::forget(frozen);
        }
        if let Some(jni) = self.jni()
            && let Some(process) = jni.process()
        {
            process.freeze();
        }
        // What the system keeps for the app goes too. Most apps have neither of the two files.
        let profile = &self.options.profile;
        for file in [crate::services::locale::file(profile), crate::services::power::theme_file(profile)] {
            let _ = std::fs::remove_file(file);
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
            for stop in std::mem::take(&mut *self.helpers.lock()) {
                stop();
            }
        }
    }

    /// Another process takes the place of this one. Its threads that do not run Java code see that it has ended.
    pub fn retire(&self) {
        self.retired.store(true, Ordering::Relaxed);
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

    pub fn prepare_update(&self, files: &[String], downgrade: bool) -> Result<Update, String> {
        self.updater()?.prepare(files, downgrade)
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
