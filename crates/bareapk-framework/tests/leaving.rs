//! What comes when a person goes back from the first screen of an app: the host hides its window. While a client of `adb` is
//! connected, the home screen of the device comes, and the device goes on whatever the app does.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bareapk_control::{Engine, EngineHost, Event, FrameView, KeyAction, Reply, Request, SessionOptions};
use bareapk_framework::App;
use bareapk_shell::Device;

/// Far more than an app needs, also on a computer with much other work.
const PATIENCE: Duration = Duration::from_secs(60);
const MAIN: &str = "com.bareapk.hello.MainActivity";
const HOME: &str = "com.android.internal.app.Home";
/// What a tool sends to open an app as its icon does.
const OPEN: &str = "am start -W -a android.intent.action.MAIN -c android.intent.category.LAUNCHER -f 0x10200000 \
                    -n com.bareapk.hello/.MainActivity";
/// `KeyEvent.KEYCODE_BACK`.
const BACK: i32 = 4;

/// Has the events that say something about the window or the end.
#[derive(Default)]
struct Window(Mutex<Vec<Event>>);

impl EngineHost for Window {
    fn event(&self, event: Event) {
        if matches!(event, Event::Background | Event::Ended(_)) {
            self.0.lock().unwrap().push(event);
        }
    }

    fn present(&self, _frame: FrameView<'_>) {}
}

fn shell(app: &App, command: &str) {
    match app.handle(Request::Shell { command: command.into() }) {
        Ok((Reply::Shell { code: 0, .. }, _)) => {}
        other => panic!("{command}: {:?}", other.map(|(reply, _)| reply)),
    }
}

/// Presses the key when the app has a window for it. A key that waits longer than some seconds for one is gone.
fn back(app: &App) {
    let end = Instant::now() + PATIENCE;
    loop {
        match app.handle(Request::ViewTree) {
            Ok((Reply::ViewTree { windows }, _)) if !windows.is_empty() => break,
            _ => assert!(Instant::now() < end, "the app shows no window"),
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    app.handle(Request::Key { action: KeyAction::Press, code: BACK, meta: 0 }).unwrap();
}

/// Waits until the activities are these, the highest first.
fn expect(app: &App, wanted: &[(&str, &str)]) {
    let end = Instant::now() + PATIENCE;
    loop {
        let all = app.activities();
        let found: Vec<(&str, &str)> = all.iter().map(|a| (a.class.as_str(), a.state)).collect();
        if found == wanted {
            return;
        }
        assert!(Instant::now() < end, "the activities are {found:?} and not {wanted:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Waits until the host has heard so many events, and no other one.
fn expect_hidden(window: &Window, times: usize) {
    let end = Instant::now() + PATIENCE;
    while window.0.lock().unwrap().len() < times {
        assert!(Instant::now() < end, "back did not hide the window");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(*window.0.lock().unwrap(), vec![Event::Background; times]);
}

#[test]
fn back_leads_to_the_home_screen_for_a_tool() {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let apk = target.join("fixtures/apps/hello.apk");
    assert!(apk.exists(), "run `cargo xtask app-fixtures` first: {}", apk.display());
    let profile = std::env::temp_dir().join(format!("bareapk-test-leaving-{}", std::process::id()));
    let window = Arc::new(Window::default());
    let options = SessionOptions { window: true, ..SessionOptions::new(image, &apk, &profile) };
    let app = App::start(options, window.clone()).unwrap();

    expect(&app, &[(MAIN, "RESUMED")]);
    back(&app);
    expect_hidden(&window, 1);
    expect(&app, &[(MAIN, "RESUMED")]);

    app.connected(true);
    back(&app);
    expect(&app, &[(HOME, "RESUMED"), (MAIN, "STOPPED")]);
    // Behind the home screen is nothing.
    back(&app);
    app.handle(Request::WaitForIdle { quiet_ms: 100, timeout_ms: 5000 }).unwrap();
    expect(&app, &[(HOME, "RESUMED"), (MAIN, "STOPPED")]);
    shell(&app, OPEN);
    expect(&app, &[(MAIN, "RESUMED")]);

    // An activity that was not opened by its icon ends, and the device goes on without one.
    shell(&app, "am start -W --activity-clear-task -n com.bareapk.hello/.MainActivity");
    expect(&app, &[(MAIN, "RESUMED")]);
    back(&app);
    expect(&app, &[(HOME, "RESUMED")]);
    shell(&app, OPEN);
    expect(&app, &[(MAIN, "RESUMED"), (HOME, "STOPPED")]);
    back(&app);
    expect(&app, &[(HOME, "RESUMED"), (MAIN, "STOPPED"), (HOME, "STOPPED")]);
    shell(&app, OPEN);
    expect(&app, &[(MAIN, "RESUMED"), (HOME, "STOPPED")]);
    expect_hidden(&window, 1);

    // Nobody controls it any more.
    app.connected(false);
    back(&app);
    expect_hidden(&window, 2);
    drop(app);
    std::fs::remove_dir_all(&profile).unwrap();
}
