//! What an app costs while nobody uses it, and that nobody notices its rests. It needs the platform and the small apps of
//! `cargo xtask app-fixtures`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bareapk::{App, LogLevel, MemoryPart, MemoryReport, Runtime};

const PATIENCE: Duration = Duration::from_secs(30);

/// A name, the most that a small app may have after its rest in MB, and where the report says it.
type Limit = (&'static str, f64, fn(&MemoryPart) -> u64);

#[cfg(any(target_os = "linux", target_os = "android"))]
const LIMITS: [Limit; 2] = [("changed", 18.0, |p| p.dirty), ("resident", 30.0, |p| p.resident)];
/// Windows has one limit for the memory that all processes may use, also when they do not touch it.
#[cfg(windows)]
const LIMITS: [Limit; 2] = [("promised", 60.0, |p| p.promised), ("resident", 30.0, |p| p.resident)];
/// The system decides what it counts as resident.
#[cfg(not(any(target_os = "linux", target_os = "android", windows)))]
const LIMITS: [Limit; 1] = [("changed", 30.0, |p| p.dirty)];

struct Session {
    app: App,
    _folder: tempfile::TempDir,
}

/// Starts one of the small apps and waits for this view. None without a platform.
fn start(name: &str, view: &str) -> Option<Session> {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE") else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return None;
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let apk = target.join(format!("fixtures/apps/{name}.apk"));
    assert!(apk.exists(), "run `cargo xtask app-fixtures` first: {}", apk.display());
    let folder = tempfile::tempdir().unwrap();
    let runtime = Runtime::in_folder(folder.path())
        .unwrap()
        .with_image(image)
        .with_program(env!("CARGO_BIN_EXE_bareapk"));
    let app = runtime.app(apk).screen(720, 1280, 320).start().unwrap();
    // An app that has just started answers with an error.
    until("the app shows its views", || app.find(view).is_ok_and(|found| found.is_some()));
    app.wait_for_idle(Duration::from_millis(300), PATIENCE).unwrap();
    Some(Session { app, _folder: folder })
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < PATIENCE, "{what}: not after {} seconds", PATIENCE.as_secs());
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn wait_for_rest(app: &App) {
    let before = app.memory().unwrap().rests;
    until("the app rests", || app.memory().unwrap().rests > before);
    // The count comes first, then the work.
    std::thread::sleep(Duration::from_millis(500));
}

#[test]
fn a_still_app_is_small() {
    let Some(Session { app, _folder }) = start("hello", "id=open") else { return };
    let mut report = MemoryReport::default();
    until("the runtime sleeps", || {
        report = app.memory().unwrap();
        report.asleep
    });
    let mut over = Vec::new();
    for (name, limit, of) in LIMITS {
        let megabytes = report.parts.iter().map(of).sum::<u64>() as f64 / f64::from(1 << 20);
        eprintln!("{megabytes:.1} MB {name}");
        if megabytes > limit {
            over.push(format!("{megabytes:.1} MB {name}, and {limit} are allowed"));
        }
    }
    let largest: Vec<_> = report.parts.iter().take(12).collect();
    assert!(over.is_empty(), "{over:?}: {largest:#?}");
}

#[test]
fn nobody_notices_a_rest() {
    // Its text field has a cursor that blinks, so it draws between two rests.
    let Some(Session { app, _folder }) = start("views", "id=press") else { return };
    let before = app.view_tree().unwrap();
    wait_for_rest(&app);
    assert!(app.view_tree().unwrap() == before, "the views are others after the rest");
    app.find("id=press").unwrap().expect("the button is there").tap().unwrap();
    until("the button does something", || {
        app.logs(LogLevel::Info, 200).unwrap().iter().any(|line| line.message.starts_with("pressed"))
    });
}

#[test]
fn a_pause_packs_too() {
    let Some(Session { app, _folder }) = start("views", "id=press") else { return };
    app.pause().unwrap();
    until("the paused runtime is packed", || app.memory().unwrap().asleep);
    app.resume().unwrap();
    app.find("id=press").unwrap().expect("the button is there").tap().unwrap();
    until("the button does something", || {
        app.logs(LogLevel::Info, 200).unwrap().iter().any(|line| line.message.starts_with("pressed"))
    });
    assert!(!app.memory().unwrap().asleep);
}

#[test]
fn a_picture_comes_back() {
    let Some(Session { app, _folder }) = start("hello", "id=open") else { return };
    let before = app.screenshot().unwrap();
    until("the runtime sleeps", || app.memory().unwrap().asleep);
    assert!(app.screenshot().unwrap() == before, "the picture is another one after the rest");
    wait_for_rest(&app);
    assert!(app.screenshot().unwrap() == before, "the picture is another one after two rests");
}
