//! The log of the app.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bareapk_control::{EngineHost, Event, LogLevel, LogLine};
use bareapk_shell::Logged;
use parking_lot::{Condvar, Mutex};

const MOST_LINES: usize = 20_000;

/// The last lines of all processes. Each new one also goes to the host.
struct All {
    host: Arc<dyn EngineHost>,
    lines: Mutex<Lines>,
    more: Condvar,
}

#[derive(Default)]
struct Lines {
    kept: VecDeque<(i32, LogLine)>,
    /// How many there were in all.
    count: u64,
}

/// The log as one process has it: what it writes here has its number.
#[derive(Clone)]
pub(crate) struct Log {
    all: Arc<All>,
    pid: i32,
}

impl Log {
    pub fn new(host: Arc<dyn EngineHost>, pid: i32) -> Log {
        Log { all: Arc::new(All { host, lines: Mutex::default(), more: Condvar::new() }), pid }
    }

    /// The same log for another process.
    pub fn of(&self, pid: i32) -> Log {
        Log { all: self.all.clone(), pid }
    }

    pub fn write(&self, thread: u32, level: LogLevel, tag: String, message: String) {
        let time_ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_millis() as u64);
        let line = LogLine { time_ms, level, tag, message, thread };
        {
            let mut lines = self.all.lines.lock();
            if lines.kept.len() == MOST_LINES {
                lines.kept.pop_front();
            }
            lines.kept.push_back((self.pid, line.clone()));
            lines.count += 1;
        }
        self.all.more.notify_all();
        self.all.host.event(Event::Log(line));
    }

    /// The newest lines that are important enough, oldest first.
    pub fn last(&self, level: LogLevel, limit: usize) -> Vec<LogLine> {
        let lines = self.all.lines.lock();
        let all = lines.kept.iter().rev().map(|(_, line)| line);
        let mut out: Vec<_> = all.filter(|l| l.level >= level).take(limit).cloned().collect();
        out.reverse();
        out
    }

    /// The lines after the one with a number. When there is none it waits for one, at most for `wait`.
    pub fn since(&self, number: u64, wait: Duration) -> Vec<Logged> {
        let mut lines = self.all.lines.lock();
        if lines.count <= number && !wait.is_zero() {
            self.all.more.wait_for(&mut lines, wait);
        }
        let first = lines.count - lines.kept.len() as u64;
        let skip = number.saturating_sub(first) as usize;
        let numbered = (first + 1..).zip(&lines.kept).skip(skip);
        numbered.map(|(number, (pid, line))| Logged { number, pid: *pid, line: line.clone() }).collect()
    }

    pub fn clear(&self) {
        self.all.lines.lock().kept.clear();
    }
}
