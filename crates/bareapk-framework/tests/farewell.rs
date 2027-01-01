//! The end of an app that rests. Its farewell uses some of the memory that is packed, and the rest stays packed: on a computer
//! without free memory each page would wait for the disk.
#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bareapk_control::{Engine, EngineHost, Event, FrameView, Reply, Request, SessionOptions};
use bareapk_framework::{Addresses, App};

/// As the program has it.
#[global_allocator]
static ALLOCATOR: bareapk_mem::Allocator = bareapk_mem::Allocator;

/// Pages that a small app may bring back at its end, in KB, when the session has the start image. Most of them belong to the
/// methods that run then.
const MOST: usize = 2800;
const LONGEST: Duration = Duration::from_secs(1);

struct Nobody;

impl EngineHost for Nobody {
    fn event(&self, event: Event) {
        assert!(!matches!(event, Event::Ended(bareapk_control::ExitReason::Crashed { .. })), "{event:?}");
    }

    fn present(&self, _frame: FrameView<'_>) {}
}

fn is_asleep(app: &App) -> bool {
    let (reply, _) = app.handle(Request::Memory).unwrap();
    matches!(reply, Reply::Memory(report) if report.asleep)
}

/// Lets an app rest and end. Returns the KB that came back, and the time.
fn end(image: &Path, apk: &Path) -> (usize, Duration) {
    let profile = std::env::temp_dir().join(format!("bareapk-test-farewell-{}", std::process::id()));
    let app = App::start(SessionOptions::new(image, apk, &profile), Arc::new(Nobody)).unwrap();
    assert!(app.runtime().wait_for_picture(Duration::from_secs(60)), "the app shows nothing");
    let start = Instant::now();
    while !is_asleep(&app) {
        assert!(start.elapsed() < Duration::from_secs(60), "the runtime does not sleep");
        std::thread::sleep(Duration::from_millis(50));
    }
    let (before, start) = (bareapk_mem::bytes_back(), Instant::now());
    app.handle(Request::Stop).unwrap();
    app.leave();
    let result = ((bareapk_mem::bytes_back() - before) >> 10, start.elapsed());
    drop(app);
    bareapk_framework::wait_for_saves(Duration::from_secs(20));
    let _ = std::fs::remove_dir_all(&profile);
    result
}

#[test]
fn packed_memory_stays_packed() {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    bareapk_framework::make_start_image(&image, None, Addresses::Bits64).unwrap();
    let mut times = Vec::new();
    for name in ["hello", "views", "hello"] {
        let apk = target.join(format!("fixtures/apps/{name}.apk"));
        assert!(apk.exists(), "run `cargo xtask app-fixtures` first: {}", apk.display());
        let (back, time) = end(&image, &apk);
        eprintln!("{name}: {back} KB came back, {time:?}");
        assert!(back <= MOST, "{name} brought {back} KB back, and {MOST} are allowed");
        times.push(time);
    }
    // Other work of the computer can make one of them late.
    assert!(times.iter().any(|time| *time < LONGEST), "the ends took {times:?}");
}
