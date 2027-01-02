//! The time since the start of a phone, over several processes of one session.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bareapk_control::{Engine, EngineHost, Event, FrameView, Phone, Reply, Request, SessionOptions};
use bareapk_framework::App;
use serde_json::json;

/// Far more than an app needs, also on a computer with much other work.
const PATIENCE: Duration = Duration::from_secs(60);
const HOUR: i64 = 3600;
/// The app ends, and another process of the same session begins with it.
const AGAIN: &str = "am start -W -S -n com.bareapk.hello/.MainActivity";

struct Nobody;

impl EngineHost for Nobody {
    fn event(&self, _event: Event) {}

    fn present(&self, _frame: FrameView<'_>) {}
}

fn shell(app: &App, command: &str) -> String {
    let end = Instant::now() + PATIENCE;
    loop {
        match app.handle(Request::Shell { command: command.into() }) {
            Ok((Reply::Shell { code: 0, output }, _)) => return output,
            // Between two processes, nobody is there for it.
            other => assert!(Instant::now() < end, "{command}: {:?}", other.map(|(reply, _)| reply)),
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Seconds since the start, when that was by the clock of the phone, and when the system came up for the first time.
fn start(app: &App) -> (i64, i64, String) {
    let text = shell(app, "cat /proc/uptime; grep btime /proc/stat; getprop ro.runtime.firstboot");
    let words: Vec<&str> = text.split_whitespace().collect();
    (words[0].parse::<f64>().unwrap() as i64, words[3].parse().unwrap(), words[4].to_owned())
}

fn set_offset(app: &App, seconds: i64) {
    let device = json!({ "clock": { "offset_ms": seconds * 1000 } });
    app.handle(serde_json::from_value(json!({ "request": "set_device", "device": device })).unwrap())
        .unwrap();
}

#[test]
fn a_phone_runs_on_when_its_app_starts_again() {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let apk = target.join("fixtures/apps/hello.apk");
    assert!(apk.exists(), "run `cargo xtask app-fixtures` first: {}", apk.display());
    let profile = std::env::temp_dir().join(format!("bareapk-test-clock-{}", std::process::id()));
    let given = json!({ "clock": { "started_at": (bareapk_os::Time::now().sec - 50 * HOUR) * 1000 } });
    // One phone says when somebody has switched it on, and the other one does not.
    for device in [given, json!({ "identity": { "android_id": "0123456789abcdef" } })] {
        let phone = Phone::read(&device).unwrap();
        let options =
            SessionOptions { device: Some(Box::new(phone)), ..SessionOptions::new(&image, &apk, &profile) };
        let app = App::start(options, Arc::new(Nobody)).unwrap();
        shell(&app, "am start -W -n com.bareapk.hello/.MainActivity");
        let (first, begun) = (start(&app), Instant::now());
        // The last one is a time before the start of the phone.
        for hours in [1, -1000] {
            set_offset(&app, hours * HOUR);
            let process = shell(&app, "pidof com.bareapk.hello");
            shell(&app, AGAIN);
            assert_ne!(shell(&app, "pidof com.bareapk.hello"), process);
            let (up, boot, first_boot) = start(&app);
            let passed = begun.elapsed().as_secs() as i64;
            assert!((up - first.0 - passed).abs() <= 2, "{device}: {up} s and not {} s", first.0 + passed);
            assert!((boot - first.1 - hours * HOUR).abs() <= 1, "{device}: {boot} s after {} s", first.1);
            assert_eq!(first_boot, first.2);
        }
        drop(app);
        std::fs::remove_dir_all(&profile).unwrap();
    }
}
