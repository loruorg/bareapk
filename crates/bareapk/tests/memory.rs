//! What a session costs before it has an app. Numbers with some room, so that nobody loses them again.
#![cfg(target_os = "linux")]

use std::process::{Child, Command, Stdio};
use std::time::Duration;

/// Changed pages of the process that waits for its first message, in KB.
const MOST_DIRTY: u64 = 700;

struct Session(Child);

impl Session {
    /// A session whose controller says nothing.
    fn start() -> Self {
        let program = env!("CARGO_BIN_EXE_bareapk");
        // Pages of a new program that are not on the disk yet count as changed.
        std::fs::File::open(program).and_then(|file| file.sync_all()).expect("the program is on the disk");
        let mut command = Command::new(program);
        let child = command.arg("session").stdin(Stdio::piped()).stdout(Stdio::null()).spawn();
        std::thread::sleep(Duration::from_millis(500));
        Self(child.expect("the program starts"))
    }

    fn file(&self, name: &str) -> String {
        std::fs::read_to_string(format!("/proc/{}/{name}", self.0.id())).expect("the session runs")
    }

    /// How often its threads have run.
    fn turns(&self) -> u64 {
        let tasks = std::fs::read_dir(format!("/proc/{}/task", self.0.id())).expect("the session runs");
        let of = |task: std::fs::DirEntry| {
            number(&self.file(&format!("task/{}/status", task.file_name().display())), "ctxt_switches:")
        };
        tasks.map(|task| of(task.expect("the thread is there"))).sum()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // It can have ended by itself, and then there is nothing to do.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The sum of the numbers behind each place with this name.
fn number(text: &str, name: &str) -> u64 {
    let values =
        text.lines().filter_map(|line| line.split_once(name)).map(|(_, rest)| rest.split_whitespace().next());
    values.map(|v| v.and_then(|v| v.parse::<u64>().ok()).unwrap_or(0)).sum()
}

/// The mappings with the most changed pages.
fn largest(smaps: &str) -> String {
    let (mut all, mut title) = (Vec::new(), "");
    for line in smaps.lines() {
        match line.strip_prefix("Private_Dirty:") {
            Some(_) => all.push((number(line, "Private_Dirty:"), title)),
            // The first line of a mapping has its addresses.
            None if line.split_once('-').is_some_and(|(start, _)| u64::from_str_radix(start, 16).is_ok()) => {
                title = line
            }
            None => {}
        }
    }
    all.sort_unstable_by(|a, b| b.cmp(a));
    all.iter().take(12).map(|(dirty, title)| format!("{dirty:>6} KB  {title}\n")).collect()
}

#[test]
fn a_waiting_session_is_small() {
    let session = Session::start();
    let dirty = number(&session.file("smaps_rollup"), "Private_Dirty:");
    let maps = session.file("maps");
    assert!(dirty > 0 && dirty <= MOST_DIRTY, "{dirty} KB are dirty:\n{}", largest(&session.file("smaps")));
    for library in ["libwayland", "libX11", "libxcb", "libasound", "libEGL", "libvulkan"] {
        assert!(!maps.contains(library), "{library} is loaded without a window");
    }
}

#[test]
fn a_waiting_session_sleeps() {
    let session = Session::start();
    let before = session.turns();
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(session.turns(), before, "a thread woke up");
}
