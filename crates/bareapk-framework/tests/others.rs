//! Other apps of the phone, as far as the app alone cannot tell: the picture that somebody has given one, and what the host hears.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bareapk_control::{Engine, EngineHost, Event, FrameView, Need, Phone, Reply, Request, SessionOptions};
use bareapk_framework::App;
use serde_json::{Value, json};

/// Far more than an app needs, also on a computer with much other work.
const PATIENCE: Duration = Duration::from_secs(60);

struct Listener(Mutex<Sender<Event>>);

impl EngineHost for Listener {
    fn event(&self, event: Event) {
        // The test does not listen any more when it has what it waits for.
        let _ = self.0.lock().unwrap().send(event);
    }

    fn present(&self, _frame: FrameView<'_>) {}
}

/// Starts an app of the fixtures on a phone. None without the files of the platform.
fn start(name: &str, device: &Value) -> Option<(App, Receiver<Event>, PathBuf)> {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return None;
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let apk = target.join(format!("fixtures/apps/{name}.apk"));
    assert!(apk.exists(), "run `cargo xtask app-fixtures` first: {}", apk.display());
    let profile = std::env::temp_dir().join(format!("bareapk-test-others-{name}-{}", std::process::id()));
    let device = Some(Box::new(Phone::read(device).unwrap()));
    let options = SessionOptions { device, ..SessionOptions::new(&image, &apk, &profile) };
    let (tell, told) = channel();
    Some((App::start(options, Arc::new(Listener(Mutex::new(tell)))).unwrap(), told, profile))
}

/// The next event that `of` takes.
fn next<T>(told: &Receiver<Event>, of: impl Fn(Event) -> Option<T>) -> T {
    let end = Instant::now() + PATIENCE;
    loop {
        let event = told.recv_timeout(end.saturating_duration_since(Instant::now()));
        if let Some(found) = of(event.expect("the event did not come")) {
            return found;
        }
    }
}

#[test]
fn an_icon_is_the_picture_that_somebody_gave() {
    // A green square in PNG.
    const GREEN: [u8; 72] = [
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00,
        0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x08, 0x02, 0x00, 0x00, 0x00, 0xfd, 0xd4, 0x9a, 0x73, 0x00,
        0x00, 0x00, 0x0f, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x60, 0xf8, 0xcf, 0x00, 0x42, 0x10, 0x0a,
        0x00, 0x1b, 0xf2, 0x03, 0xfd, 0x6d, 0x54, 0xb8, 0xc7, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44,
        0xae, 0x42, 0x60, 0x82,
    ];
    let folder = std::env::temp_dir().join(format!("bareapk-test-icon-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("icon.png");
    std::fs::write(&file, GREEN).unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/apps/others/device.json");
    let mut device: Value = serde_json::from_str(&std::fs::read_to_string(fixture).unwrap()).unwrap();
    device["apps"][0]["icon"] = json!(file);
    if let Some((app, told, profile)) = start("others", &device) {
        let line = next(&told, |event| match event {
            Event::Log(line) if line.tag == "Others" && line.message.starts_with("icon ") => {
                Some(line.message)
            }
            _ => None,
        });
        assert_eq!(line, "icon BitmapDrawable, its middle ff00ff00, beside it 255");
        drop(app);
        std::fs::remove_dir_all(&profile).unwrap();
    }
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn the_host_hears_once_which_app_is_not_here() {
    let device =
        json!({ "sim": { "slots": 1 }, "apps": [{ "package": "org.example.notes", "name": "Notes" }] });
    let Some((app, told, profile)) = start("hello", &device) else { return };
    let shell = |command: &str| match app.handle(Request::Shell { command: command.into() }) {
        Ok((Reply::Shell { code: 0, output }, _)) if !output.contains("Error") => {}
        other => panic!("{command}: {:?}", other.map(|(reply, _)| reply)),
    };
    shell("am start -W -n com.bareapk.hello/.MainActivity");
    let needs = |event| match event {
        Event::Needs { what: Need::OtherApp, package, message } => Some((package, message)),
        _ => None,
    };
    for command in
        ["am start -a android.intent.action.DIAL", "am start -a android.intent.action.DIAL -d tel:1"]
    {
        shell(command);
    }
    shell("am start -n org.example.notes/.MainActivity");
    let (package, message) = next(&told, needs);
    assert_eq!(package.as_deref(), Some("com.android.dialer"), "{message}");
    // The second call of the same app says nothing new.
    let (package, message) = next(&told, needs);
    assert_eq!(package.as_deref(), Some("org.example.notes"));
    assert!(message.contains("Notes (org.example.notes)"), "{message}");
    drop(app);
    std::fs::remove_dir_all(&profile).unwrap();
}
