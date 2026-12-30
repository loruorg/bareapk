//! A session that lives long: it turns its screen, opens and closes activities, and starts its app again. After all that it
//! has the threads, the open files and the memory that it had before.
//!
//! `TURNS=500` makes a long run of it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bareapk_control::{EngineHost, Event, FrameView, Orientation, Reply, Request, SessionOptions};
use bareapk_framework::App;

/// Turns before the first look, in which everything that is made once is made.
const FIRST: usize = 12;
const TURNS: usize = 48;
/// Every so many turns the app starts again in another process of the device.
const RESTART: usize = 4;

struct Nobody;

impl EngineHost for Nobody {
    fn event(&self, event: Event) {
        assert!(!matches!(event, Event::Ended(bareapk_control::ExitReason::Crashed { .. })), "{event:?}");
    }

    fn present(&self, _frame: FrameView<'_>) {}
}

/// What the process of the host has.
#[derive(Clone, Copy, Debug)]
struct Use {
    threads: usize,
    files: usize,
    megabytes: usize,
}

impl Use {
    /// The numbers of the Linux kernel.
    fn now() -> Self {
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

    /// The use after the last old process has ended and the session has come to rest.
    fn at_rest() -> Self {
        let (start, mut last) = (Instant::now(), Self::now());
        loop {
            std::thread::sleep(Duration::from_millis(1500));
            let now = Self::now();
            let is_still = now.threads == last.threads && now.megabytes.abs_diff(last.megabytes) < 2;
            if is_still || start.elapsed() > Duration::from_secs(20) {
                return now;
            }
            last = now;
        }
    }
}

fn ask(app: &App, request: Request) -> Reply {
    use bareapk_control::Engine;
    app.handle(request).unwrap().0
}

fn shell(app: &App, command: &str) -> String {
    match ask(app, Request::Shell { command: command.into() }) {
        Reply::Shell { code: 0, output } => output,
        other => panic!("{command}: {other:?}"),
    }
}

fn turn(app: &App, number: usize) {
    let turned = if number.is_multiple_of(2) { Orientation::Landscape } else { Orientation::Portrait };
    ask(app, Request::Rotate { orientation: turned });
    // The new activity takes the place of the old one, which is destroyed.
    shell(app, "am start -W --activity-clear-task -n com.bareapk.tested/.Tested");
    if number.is_multiple_of(RESTART) {
        assert_eq!(shell(app, "pm install -r $(pm path com.bareapk.tested | cut -d: -f2)"), "Success\n");
    }
    ask(app, Request::WaitForIdle { quiet_ms: 20, timeout_ms: 5000 });
}

#[test]
fn a_long_session_does_not_grow() {
    if !cfg!(target_os = "linux") {
        eprintln!("skipped: only Linux tells a process by files how many threads and descriptors it has");
        return;
    }
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let apk = target.join("fixtures/apps/tested.apk");
    assert!(apk.exists(), "run `cargo xtask app-fixtures` first: {}", apk.display());
    let profile = std::env::temp_dir().join(format!("bareapk-test-turns-{}", std::process::id()));
    let turns = std::env::var("TURNS").ok().and_then(|n| n.parse().ok()).unwrap_or(TURNS);

    let empty = Use::now();
    let app = App::start(SessionOptions::new(image, &apk, &profile), Arc::new(Nobody)).unwrap();
    (1..=FIRST).for_each(|n| turn(&app, n));
    let before = Use::at_rest();
    let start = Instant::now();
    (1..=turns).for_each(|n| turn(&app, n));
    let time = start.elapsed();
    let after = Use::at_rest();
    drop(app);
    let gone = Use::at_rest();
    eprintln!(
        "{turns} turns in {time:.1?}: empty {empty:?}, before {before:?}, after {after:?}, gone {gone:?}"
    );
    // The folder is in the temporary one, and the session has no file of it open any more.
    std::fs::remove_dir_all(&profile).unwrap();

    assert!(after.threads <= before.threads + 2, "threads: {before:?}, then {after:?}");
    assert!(after.files <= before.files + 2, "open files: {before:?}, then {after:?}");
    assert!(after.megabytes <= before.megabytes + 12, "memory: {before:?}, then {after:?}");
    // Without the app only what the whole program shares stays.
    assert!(gone.threads <= empty.threads + 4, "threads: {empty:?}, then {gone:?}");
}
