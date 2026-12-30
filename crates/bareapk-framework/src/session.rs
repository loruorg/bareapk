//! What a session knows about itself: its options, its app, its device and its log.

use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use bareapk_control::{EngineHost, Event, ExitReason, LogLevel, LogLine, SessionOptions};
use bareapk_vm::{Env, Vm};
use parking_lot::Mutex;

use crate::app::InstalledApp;
use crate::device::Device;

pub(crate) struct Session {
    pub options: SessionOptions,
    pub host: Arc<dyn EngineHost>,
    pub app: InstalledApp,
    pub device: Device,
    pub log: Log,
    pub start: Instant,
    ended: OnceLock<ExitReason>,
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
    ) -> Arc<Self> {
        let log = Log { host: host.clone(), lines: Mutex::default() };
        Arc::new(Self { options, host, app, device, log, start: Instant::now(), ended: OnceLock::new() })
    }

    pub fn attach(self: &Arc<Self>, vm: &Vm) {
        // A runtime has one session for its whole life, so a second call changes nothing.
        let _ = vm.extension::<Slot>().0.set(self.clone());
    }

    /// Tells the host that the session is over. Only the first reason counts.
    pub fn end(&self, reason: ExitReason) {
        if self.ended.set(reason.clone()).is_ok() {
            self.host.event(Event::Ended(reason));
        }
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
    env.vm().extension::<Slot>().0.get().expect("this runtime has no session").clone()
}

/// The last lines of the log. Each new one also goes to the host.
pub(crate) struct Log {
    host: Arc<dyn EngineHost>,
    lines: Mutex<VecDeque<LogLine>>,
}

const MOST_LINES: usize = 20_000;

impl Log {
    pub fn write(&self, thread: u32, level: LogLevel, tag: String, message: String) {
        let time_ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_millis() as u64);
        let line = LogLine { time_ms, level, tag, message, thread };
        {
            let mut lines = self.lines.lock();
            if lines.len() == MOST_LINES {
                lines.pop_front();
            }
            lines.push_back(line.clone());
        }
        self.host.event(Event::Log(line));
    }

    /// The newest lines that are important enough, oldest first.
    pub fn last(&self, level: LogLevel, limit: usize) -> Vec<LogLine> {
        let lines = self.lines.lock();
        let mut out: Vec<_> = lines.iter().rev().filter(|l| l.level >= level).take(limit).cloned().collect();
        out.reverse();
        out
    }
}
