//! What an app costs while nobody uses it, and that nobody notices its rest. It needs the platform and the small apps of
//! `cargo xtask app-fixtures`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bareapk::{App, LogLevel, MemoryPart, MemoryReport, Runtime};

const PATIENCE: Duration = Duration::from_secs(30);

/// A name, the most that a small app may have after its rest in MB, and where the report says it.
type Limit = (&'static str, f64, fn(&MemoryPart) -> u64);

#[cfg(any(target_os = "linux", target_os = "android"))]
const LIMITS: [Limit; 2] = [("changed", 14.0, |p| p.dirty), ("resident", 22.0, |p| p.resident)];
/// Windows has one limit for the memory that all processes may use, also when they do not touch it.
#[cfg(windows)]
const LIMITS: [Limit; 2] = [("promised", 60.0, |p| p.promised), ("resident", 22.0, |p| p.resident)];
/// The system decides what it counts as resident.
#[cfg(not(any(target_os = "linux", target_os = "android", windows)))]
const LIMITS: [Limit; 1] = [("changed", 30.0, |p| p.dirty)];

fn rested(app: &App) -> MemoryReport {
    let before = app.memory().unwrap().rests;
    let start = Instant::now();
    while app.memory().unwrap().rests == before {
        assert!(start.elapsed() < PATIENCE, "the app does not rest");
        std::thread::sleep(Duration::from_millis(100));
    }
    // The count comes first, then the work.
    std::thread::sleep(Duration::from_millis(700));
    app.memory().unwrap()
}

#[test]
fn an_app_rests_and_goes_on() {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE") else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let apk = target.join("fixtures/apps/views.apk");
    assert!(apk.exists(), "run `cargo xtask app-fixtures` first: {}", apk.display());
    let folder = tempfile::tempdir().unwrap();
    let runtime = Runtime::in_folder(folder.path())
        .unwrap()
        .with_image(image)
        .with_program(env!("CARGO_BIN_EXE_bareapk"));
    let app = runtime.app(apk).screen(720, 1280, 320).start().unwrap();
    let start = Instant::now();
    // An app that has just started answers with an error.
    while app.wait_for("id=press", Duration::from_secs(1)).is_err() {
        assert!(start.elapsed() < PATIENCE, "the app shows no button");
        std::thread::sleep(Duration::from_millis(50));
    }
    app.wait_for_idle(Duration::from_millis(300), PATIENCE).unwrap();
    let before = app.screenshot().unwrap();

    let report = rested(&app);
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

    assert!(app.screenshot().unwrap() == before, "the picture is another one after the rest");
    rested(&app);
    app.find("id=press").unwrap().expect("the button is there").tap().unwrap();
    let start = Instant::now();
    while !app.logs(LogLevel::Info, 200).unwrap().iter().any(|line| line.message.starts_with("pressed")) {
        assert!(start.elapsed() < PATIENCE, "the button does nothing after a rest");
        std::thread::sleep(Duration::from_millis(50));
    }
}
