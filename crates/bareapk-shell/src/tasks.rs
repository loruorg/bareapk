//! Commands that go on until somebody ends them. Others find them with `ps` and end them with `kill`, as if they were
//! processes of their own.

use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use parking_lot::Mutex;

/// All such commands of a device.
#[derive(Clone, Default)]
pub struct Tasks(Arc<All>);

#[derive(Default)]
struct All {
    begun: AtomicI32,
    list: Mutex<Vec<Arc<Task>>>,
}

pub(crate) struct Task {
    pub pid: i32,
    pub uid: u32,
    /// The command with its arguments.
    pub line: String,
    signal: AtomicI32,
}

impl Task {
    pub fn name(&self) -> &str {
        self.line.split(' ').next().unwrap_or_default()
    }

    pub fn send(&self, signal: i32) {
        self.signal.store(signal, Ordering::SeqCst);
    }

    /// If somebody wants it to end.
    pub fn is_over(&self) -> bool {
        self.signal.load(Ordering::SeqCst) != 0
    }
}

/// A command that runs. It leaves the list when this goes away.
pub(crate) struct Running {
    all: Tasks,
    task: Arc<Task>,
}

impl std::ops::Deref for Running {
    type Target = Task;

    fn deref(&self) -> &Task {
        &self.task
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.all.0.list.lock().retain(|task| task.pid != self.task.pid);
    }
}

impl Tasks {
    /// Enters a command. `app` is the number of the process of the app, below all others.
    pub(crate) fn begin(&self, app: i32, uid: u32, name: &str, arguments: &[String]) -> Running {
        let pid = app + 1 + self.0.begun.fetch_add(1, Ordering::Relaxed);
        let words: Vec<&str> = std::iter::once(name).chain(arguments.iter().map(String::as_str)).collect();
        let line = words.join(" ");
        let task = Arc::new(Task { pid, uid, line, signal: AtomicI32::new(0) });
        self.0.list.lock().push(task.clone());
        Running { all: self.clone(), task }
    }

    pub(crate) fn list(&self) -> Vec<Arc<Task>> {
        self.0.list.lock().clone()
    }
}
