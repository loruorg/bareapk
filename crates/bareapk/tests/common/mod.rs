//! One of the small apps of `cargo xtask app-fixtures` in a session of its own, without a window.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bareapk::{App, Network, Runtime};

const PATIENCE: Duration = Duration::from_secs(30);

pub struct Session {
    pub app: App,
    /// It goes with the session.
    pub _folder: tempfile::TempDir,
}

/// The file of a small app. None without a platform.
pub fn apk(name: &str) -> Option<PathBuf> {
    if std::env::var_os("BAREAPK_IMAGE").is_none() {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return None;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let apk = target.join(format!("fixtures/apps/{name}.apk"));
    assert!(apk.exists(), "run `cargo xtask app-fixtures` first: {}", apk.display());
    Some(apk)
}

/// Starts one of the small apps and waits for this view. None without a platform.
#[allow(dead_code)]
pub fn start(name: &str, view: &str) -> Option<Session> {
    start_at(name, view, 320)
}

/// The same with another density of the screen.
pub fn start_at(name: &str, view: &str, density: u32) -> Option<Session> {
    let apk = apk(name)?;
    let image = std::env::var_os("BAREAPK_IMAGE")?;
    let folder = tempfile::tempdir().unwrap();
    let runtime = Runtime::in_folder(folder.path())
        .unwrap()
        .with_image(image)
        .with_program(env!("CARGO_BIN_EXE_bareapk"));
    let app = runtime.app(apk).screen(720, 1280, density).network(Network::Off).start().unwrap();
    // An app that has just started answers with an error.
    until("the app shows its views", || app.find(view).is_ok_and(|found| found.is_some()));
    app.wait_for_idle(Duration::from_millis(300), PATIENCE).unwrap();
    Some(Session { app, _folder: folder })
}

pub fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < PATIENCE, "{what}: not after {} seconds", PATIENCE.as_secs());
        std::thread::sleep(Duration::from_millis(50));
    }
}
