//! An app that is open for a second leaves a start image, and the next one uses it. That one leaves an image of its classes
//! for its next start. The tests need the platform and the small apps of `cargo xtask app-fixtures`.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bareapk::{App, Event, LogLevel, Network, NextStart, Runtime};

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

fn start(runtime: &Runtime, apk: &Path) -> App {
    start_in(runtime, apk, "default")
}

/// Starts the app and waits for its first picture.
fn start_in(runtime: &Runtime, apk: &Path, profile: &str) -> App {
    let app = runtime.app(apk).profile(profile).screen(720, 1280, 320).network(Network::Off).start().unwrap();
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

/// The makers give a file its name when it is complete, and that with the code comes first. Before that it has a longer name,
/// which can also end with `new`.
fn wait_for_file(folder: &Path, ending: &str) {
    let begin = Instant::now();
    let is_there = || {
        let mut files = std::fs::read_dir(folder).into_iter().flatten().flatten();
        files.any(|f| f.file_name().as_encoded_bytes().ends_with(ending.as_bytes()))
    };
    while !is_there() {
        assert!(begin.elapsed() < PATIENCE, "no file {ending} in {}", folder.display());
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A program with a platform folder of its own, and one of the small apps. None without a platform.
fn prepare(app: &str, folder: &Path) -> Option<(Runtime, PathBuf)> {
    let Some(shared) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return None;
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let apk = target.join(format!("fixtures/apps/{app}.apk"));
    assert!(apk.exists(), "run `cargo xtask app-fixtures` first: {}", apk.display());
    let platform = folder.join("platform");
    own_platform(&shared, &platform);
    let runtime = Runtime::in_folder(folder.join("data")).unwrap();
    Some((runtime.with_image(&platform).with_program(env!("CARGO_BIN_EXE_bareapk")), apk))
}

/// The app has said this about its start.
fn says(app: &App, text: &str) {
    let lines = app.logs(LogLevel::Info, 1000).unwrap();
    let is_there = lines.iter().any(|l| l.tag == "BareAPK" && l.message == text);
    assert!(is_there, "no line {text:?}: {lines:#?}");
}

#[test]
fn a_short_run_leaves_a_start_image() {
    let folder = tempfile::tempdir().unwrap();
    let Some((runtime, apk)) = prepare("hello", folder.path()) else { return };
    let first = start(&runtime, &apk);
    assert!(!first.info().unwrap().start_image);
    says(&first, "The session begins without a start image");
    std::thread::sleep(Duration::from_secs(1));
    let ended = Instant::now();
    first.stop().unwrap();
    first.wait();
    // Whoever waits for the end of the app does not wait for the image.
    assert!(ended.elapsed() < Duration::from_secs(5), "the end took {:?}", ended.elapsed());

    wait_for_file(&folder.path().join("platform/start"), "image");
    let second = start(&runtime, &apk);
    assert!(second.info().unwrap().start_image);
    says(&second, "The session begins with the start image");
    second.stop().unwrap();
}

#[test]
fn an_app_leaves_an_image_for_its_next_start() {
    let folder = tempfile::tempdir().unwrap();
    // It runs enough code for that. A smaller one is as fast without an image.
    let Some((runtime, apk)) = prepare("views", folder.path()) else { return };
    bareapk::prepare::after_setup(runtime.program(), &folder.path().join("platform")).unwrap();
    let first = start(&runtime, &apk);
    let info = first.info().unwrap();
    assert!(info.start_image && !info.app_image);
    let apps = runtime.app(&apk).options().unwrap().made_files.unwrap();
    let images = std::fs::read_dir(apps).unwrap().next().unwrap().unwrap().path().join("image");
    wait_for_file(&images, ".classes.new");
    first.stop().unwrap();
    // The profiles of an app share what its sessions make.
    let mut second = start_in(&runtime, &apk, "another");
    // On a busy computer another thread can make a string of the image before the app starts. Such a session goes on without the
    // image and makes a better one.
    for _ in 0..3 {
        if second.info().unwrap().app_image {
            break;
        }
        wait_for_file(&images, ".classes.new");
        second.stop().unwrap();
        second = start_in(&runtime, &apk, "another");
    }
    assert!(second.info().unwrap().app_image);
    // A session with everything that it can have says which pages the next one needs. Only Linux knows them.
    if cfg!(target_os = "linux") {
        wait_for_file(&images, ".pages");
    }
    second.stop().unwrap();
    let third = start(&runtime, &apk);
    assert!(third.info().unwrap().app_image);
    third.stop().unwrap();
}

#[test]
fn an_app_can_be_prepared_before_its_first_start() {
    let folder = tempfile::tempdir().unwrap();
    let Some((runtime, apk)) = prepare("views", folder.path()) else { return };
    runtime.app(&apk).prepare().unwrap();
    let profiles = folder.path().join("data/profiles");
    assert!(!profiles.exists(), "the runs leave no data of the app");
    let first = start(&runtime, &apk);
    let info = first.info().unwrap();
    assert!(info.start_image && info.app_image, "{info:?}");
    let begin = Instant::now();
    while first.info().unwrap().next_start == NextStart::Open {
        assert!(begin.elapsed() < PATIENCE, "the session does not say if the next start is faster");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(first.info().unwrap().next_start, NextStart::Same);
    first.stop().unwrap();
}
