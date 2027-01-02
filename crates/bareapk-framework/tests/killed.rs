//! A process of an app that is killed while it draws with Vulkan. The app goes on without it, and nothing of its graphics card
//! stays: no thread of the driver, no file and no memory.
//!
//! `VULKAN=FILE` names the library with Vulkan, for a Mac.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bareapk_control::{Engine, EngineHost, Event, FrameView, Reply, Request, SessionOptions};
use bareapk_framework::App;

/// Far more than the app needs, also on a computer with much other work.
const PATIENCE: Duration = Duration::from_secs(60);
const PROCESS: &str = "com.bareapk.triangle:beside";
/// How the line of the app begins and ends after `VK_ERROR_INCOMPATIBLE_DRIVER`.
const NO_DRIVER: (&str, &str) = ("vkCreateInstance(", ": -9");
/// What the log says when a card does not come to its end.
const HANGS: &str = "the graphics card still works";
/// The thread that ends a process, and how long it may take. It gives up after ten seconds, and the memory of the process stays then.
const ENDER: &str = "end";
const SOON: Duration = Duration::from_secs(8);
/// Rounds before the first look, in which everything that is made once is made.
const FIRST: usize = 3;
const ROUNDS: usize = 8;

/// As the program has it.
#[global_allocator]
static ALLOCATOR: bareapk_mem::Allocator = bareapk_mem::Allocator;

struct Listener(Mutex<Sender<String>>);

impl EngineHost for Listener {
    fn event(&self, event: Event) {
        let line = match event {
            Event::Log(line) if line.tag == "Triangle" || line.message.contains(HANGS) => line.message,
            Event::Ended(reason) => format!("ended: {reason:?}"),
            _ => return,
        };
        // The test does not listen any more when it has all lines.
        let _ = self.0.lock().unwrap().send(line);
    }

    fn present(&self, _frame: FrameView<'_>) {}
}

/// What the process of the host has, by the numbers of the Linux kernel.
#[derive(Clone, Debug, Default)]
struct Use {
    threads: Vec<String>,
    files: Vec<String>,
    megabytes: usize,
}

impl Use {
    fn now() -> Self {
        if !cfg!(target_os = "linux") {
            return Self::default();
        }
        let threads = std::fs::read_dir("/proc/self/task").unwrap().flatten();
        let name = |thread: std::fs::DirEntry| std::fs::read_to_string(thread.path().join("comm")).ok();
        let mut threads: Vec<_> = threads.filter_map(name).map(|name| name.trim().to_owned()).collect();
        threads.sort_unstable();
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let kilobytes = |name: &str| -> usize {
            let line = status.lines().find_map(|line| line.strip_prefix(name)).unwrap();
            line.trim().trim_end_matches(" kB").parse().unwrap()
        };
        let megabytes = (kilobytes("RssAnon:") + kilobytes("RssShmem:")) >> 10;
        let files = std::fs::read_dir("/proc/self/fd").unwrap().flatten();
        let files = files.filter_map(|file| std::fs::read_link(file.path()).ok());
        let mut files: Vec<_> = files.map(|to| to.to_string_lossy().into_owned()).collect();
        files.sort_unstable();
        Self { threads, files, megabytes }
    }

    /// The use after the process of the app has ended and the session has come to rest.
    fn at_rest() -> Self {
        let (start, mut last) = (Instant::now(), Self::now());
        loop {
            std::thread::sleep(Duration::from_millis(700));
            let now = Self::now();
            let is_still = now.threads == last.threads && now.megabytes.abs_diff(last.megabytes) < 2;
            if is_still || start.elapsed() > Duration::from_secs(20) {
                return now;
            }
            last = now;
        }
    }

    /// Fails when this has more than an earlier look.
    fn compare(&self, before: &Self) {
        assert_eq!(self.threads, before.threads);
        assert!(self.files.len() <= before.files.len(), "{:#?}\nbefore: {:#?}", self.files, before.files);
        assert!(
            self.megabytes <= before.megabytes + 24,
            "{} MB, and {} before",
            self.megabytes,
            before.megabytes
        );
    }
}

fn shell(app: &App, command: &str) -> String {
    match app.handle(Request::Shell { command: command.into() }) {
        Ok((Reply::Shell { code: 0, output }, _)) => output,
        other => panic!("{command}: {:?}", other.map(|(reply, _)| reply)),
    }
}

/// Waits for a line of the app.
fn expect(told: &Receiver<String>, wanted: &str) {
    loop {
        let line = told.recv_timeout(PATIENCE).unwrap();
        assert!(!line.starts_with("ended") && !line.contains(HANGS), "{line}");
        if line == wanted {
            return;
        }
    }
}

/// Opens the second process, and kills it with its picture on the screen.
fn round(app: &App, told: &Receiver<String>) {
    shell(app, "am start -W -n com.bareapk.triangle/.Beside");
    // Only a new process looks for its card.
    expect(told, "card 1 1");
    expect(told, "shown");
    shell(app, &format!("kill -9 $(pidof {PROCESS})"));
    // The first activity has the screen again.
    expect(told, "shown");
    let end = Instant::now() + PATIENCE;
    let ask = || app.handle(Request::Shell { command: format!("pidof {PROCESS}") });
    while matches!(ask(), Ok((Reply::Shell { code: 0, .. }, _))) {
        assert!(Instant::now() < end, "the process does not end");
        std::thread::sleep(Duration::from_millis(20));
    }
    let end = Instant::now() + SOON;
    while Use::now().threads.iter().any(|name| name == ENDER) {
        assert!(Instant::now() < end, "a thread of the process does not end");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn nothing_stays_of_a_process_that_draws_with_vulkan() {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let apk = target.join("fixtures/apps/triangle.apk");
    assert!(apk.exists(), "run `cargo xtask app-fixtures` first: {}", apk.display());
    let profile = std::env::temp_dir().join(format!("bareapk-test-killed-{}", std::process::id()));
    let vulkan = std::env::var_os("VULKAN").map(PathBuf::from);
    let mut rest = None;
    // The session ends in a host that goes on, and that one has no more of it than after the first time.
    for _ in 0..3 {
        let (tell, told) = channel();
        let options =
            SessionOptions { vulkan: vulkan.clone(), ..SessionOptions::new(&image, &apk, &profile) };
        let app = App::start(options, Arc::new(Listener(Mutex::new(tell)))).unwrap();
        loop {
            let line = told.recv_timeout(PATIENCE).unwrap();
            match line.as_str() {
                "shown" => break,
                "no card" => return eprintln!("skipped: this computer has no card for Vulkan"),
                line if line.starts_with("vkEnumerateInstanceExtensionProperties") => {
                    return eprintln!("skipped: this computer has no Vulkan");
                }
                line if line.starts_with(NO_DRIVER.0) && line.ends_with(NO_DRIVER.1) => {
                    return eprintln!("skipped: the Vulkan of this computer has no driver");
                }
                line => assert!(!line.starts_with("ended"), "{line}"),
            }
        }
        (0..FIRST).for_each(|_| round(&app, &told));
        let before = Use::at_rest();
        (FIRST..ROUNDS).for_each(|_| round(&app, &told));
        let after = Use::at_rest();
        eprintln!(
            "{} threads, {} files, {} to {} MB",
            after.threads.len(),
            after.files.len(),
            before.megabytes,
            after.megabytes
        );
        after.compare(&before);
        drop(app);
        let now = Use::at_rest();
        now.compare(rest.get_or_insert_with(|| now.clone()));
    }
    bareapk_os::wait_for_saves(PATIENCE);
    // Files that the app still holds open stay on some systems. The folder is in the temporary one.
    let _ = std::fs::remove_dir_all(&profile);
}
