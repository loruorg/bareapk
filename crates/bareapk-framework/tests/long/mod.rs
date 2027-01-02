//! What the tests of a long run share: a host without a screen, and the numbers of the process.

use std::any::Any;
use std::path::{Path, PathBuf};
use std::sync::Weak;
use std::time::{Duration, Instant};

use bareapk_control::{EngineHost, Event, FrameView, Reply, Request};
use bareapk_framework::App;

/// As the program has it.
#[global_allocator]
static ALLOCATOR: bareapk_mem::Allocator = bareapk_mem::Allocator;

/// A session sleeps less than 4 seconds after its last picture. Until then its memory stands still, too.
const STILL: Duration = Duration::from_secs(6);

/// A host that shows nothing. An app that crashes ends the test.
pub struct Nobody;

impl EngineHost for Nobody {
    fn event(&self, event: Event) {
        assert!(!matches!(event, Event::Ended(bareapk_control::ExitReason::Crashed { .. })), "{event:?}");
    }

    fn present(&self, _frame: FrameView<'_>) {}
}

/// What the process of the host has.
#[derive(Clone, Copy, Debug)]
pub struct Use {
    pub threads: usize,
    pub files: usize,
    pub megabytes: usize,
}

impl Use {
    /// The numbers of the Linux kernel.
    pub fn now() -> Self {
        let count = |folder: &str| std::fs::read_dir(folder).unwrap().count();
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let kilobytes = |name: &str| -> usize {
            let line = status.lines().find_map(|line| line.strip_prefix(name)).unwrap();
            line.trim().trim_end_matches(" kB").parse().unwrap()
        };
        Self {
            threads: count("/proc/self/task"),
            files: count("/proc/self/fd"),
            megabytes: (kilobytes("RssAnon:") + kilobytes("RssShmem:")) >> 10,
        }
    }

    /// The use after the last old process has ended and the session sleeps.
    pub fn at_rest() -> Self {
        let (start, mut last) = (Instant::now(), Self::now());
        let mut still = start;
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let now = Self::now();
            if now.threads != last.threads || now.megabytes.abs_diff(last.megabytes) >= 2 {
                (still, last) = (Instant::now(), now);
            }
            if still.elapsed() > STILL || start.elapsed() > Duration::from_secs(60) {
                return now;
            }
        }
    }
}

/// How often files are mapped. They cost little, but a program that maps them again and again has no room one day. Fonts do not count,
/// because they come and go with the texts on the screen.
pub fn mapped() -> usize {
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
    let counts = |line: &&str| line.contains('/') && !line.contains("/memfd:") && !line.contains("/fonts/");
    maps.lines().filter(counts).count()
}

/// What the open files of the process are, for the message of a failed test.
pub fn open_files() -> Vec<String> {
    let files = std::fs::read_dir("/proc/self/fd").unwrap().flatten();
    let mut names: Vec<String> = files
        .filter_map(|file| std::fs::read_link(file.path()).ok())
        .map(|to| to.to_string_lossy().into_owned())
        .collect();
    names.sort_unstable();
    names
}

pub fn ask(app: &App, request: Request) -> Reply {
    use bareapk_control::Engine;
    // The app needs a moment until it can take the first one. On a computer that is busy with its disk, all its threads can
    // stand still for many seconds.
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        match app.handle(request.clone()) {
            Err(_) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            Ok((reply, _)) => return reply,
            Err(e) => {
                let (pause, time) = (Duration::from_micros(300), Duration::from_secs(2));
                let mut seen: Vec<_> = app.runtime().sample_main(pause, time).unwrap().into_iter().collect();
                seen.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
                for (stack, count) in seen.iter().take(25) {
                    eprintln!("{count} times: {}", stack.join(" > "));
                }
                panic!("{request:?}: {}", e.message);
            }
        }
    }
}

pub fn shell(app: &App, command: &str) -> String {
    match ask(app, Request::Shell { command: command.into() }) {
        Reply::Shell { code: 0, output } => output,
        other => panic!("{command}: {other:?}"),
    }
}

/// What ends with a process of the device.
pub type Life = Weak<dyn Any + Send + Sync>;

/// The platform files and the folder of the test apps. None if there are no platform files here, or if the host does not tell
/// its numbers.
pub fn places() -> Option<(PathBuf, PathBuf)> {
    if !cfg!(target_os = "linux") {
        eprintln!("skipped: only Linux tells a process by files how many threads and descriptors it has");
        return None;
    }
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return None;
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let apps = target.join("fixtures/apps");
    assert!(apps.join("tested.apk").exists(), "run `cargo xtask app-fixtures` first: {}", apps.display());
    Some((image, apps))
}
