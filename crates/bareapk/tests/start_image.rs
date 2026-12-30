//! An app that is open for a second leaves a start image, and the next one uses it. It needs the platform and the small apps
//! of `cargo xtask app-fixtures`.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bareapk::{App, Event, LogLevel, Network, Runtime};

const PATIENCE: Duration = Duration::from_secs(60);

/// A platform folder that shares all files with another one, but not the start images.
fn own_platform(shared: &Path, own: &Path) {
    std::fs::create_dir(own).unwrap();
    for entry in std::fs::read_dir(shared).unwrap().map(Result::unwrap) {
        if entry.file_name() != "start" {
            std::os::unix::fs::symlink(entry.path(), own.join(entry.file_name())).unwrap();
        }
    }
}

/// Starts the app and waits for its first picture.
fn start(runtime: &Runtime, apk: &Path) -> App {
    let app = runtime.app(apk).screen(720, 1280, 320).network(Network::Off).start().unwrap();
    let events = app.events();
    let begin = Instant::now();
    while !matches!(events.next_within(PATIENCE), Some(Event::FirstFrame { .. })) {
        assert!(
            begin.elapsed() < PATIENCE && app.exit_reason().is_none(),
            "no picture: {:?}",
            app.exit_reason()
        );
    }
    app
}

#[test]
fn a_short_run_leaves_an_image() {
    let Some(shared) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let apk = target.join("fixtures/apps/hello.apk");
    assert!(apk.exists(), "run `cargo xtask app-fixtures` first: {}", apk.display());
    let folder = tempfile::tempdir().unwrap();
    let platform = folder.path().join("platform");
    own_platform(&shared, &platform);
    let runtime = Runtime::in_folder(folder.path().join("data"))
        .unwrap()
        .with_image(&platform)
        .with_program(env!("CARGO_BIN_EXE_bareapk"));

    let says = |app: &App, text: &str| {
        let lines = app.logs(LogLevel::Info, 1000).unwrap();
        assert!(
            lines.iter().any(|l| l.tag == "BareAPK" && l.message == text),
            "no line {text:?}: {lines:#?}"
        );
    };
    let first = start(&runtime, &apk);
    assert!(!first.info().unwrap().start_image);
    says(&first, "The session begins without a start image");
    std::thread::sleep(Duration::from_secs(1));
    let ended = Instant::now();
    first.stop().unwrap();
    first.wait();
    // Whoever waits for the end of the app does not wait for the image.
    assert!(ended.elapsed() < Duration::from_secs(5), "the end took {:?}", ended.elapsed());

    // The files get their names when they are complete, that with the code first.
    let has_image = || {
        let files = std::fs::read_dir(platform.join("start")).into_iter().flatten().flatten();
        files.into_iter().any(|f| f.path().extension().is_some_and(|e| e == "image"))
    };
    while !has_image() {
        assert!(ended.elapsed() < PATIENCE, "no image after {} seconds", PATIENCE.as_secs());
        std::thread::sleep(Duration::from_millis(50));
    }
    let second = start(&runtime, &apk);
    assert!(second.info().unwrap().start_image);
    says(&second, "The session begins with the start image");
    second.stop().unwrap();
}
