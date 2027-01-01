//! An app hears that the device has started while a person looks at it already. On a phone that came long before.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bareapk_control::{EngineHost, Event, FrameView, SessionOptions};
use bareapk_framework::App;

/// Far more than an app needs, also on a computer with much other work.
const PATIENCE: Duration = Duration::from_secs(60);

struct Listener(Mutex<Sender<Event>>);

impl EngineHost for Listener {
    fn event(&self, event: Event) {
        let _ = self.0.lock().unwrap().send(event);
    }

    fn present(&self, _frame: FrameView<'_>) {}
}

/// Waits for a line of the app. The app must not end before.
fn expect(events: &Receiver<Event>, line: &str) {
    loop {
        match events.recv_timeout(PATIENCE) {
            Ok(Event::Log(found)) if found.tag == "Entry" && found.message == line => return,
            Ok(Event::Ended(reason)) => panic!("the app ended before `{line}`: {reason:?}"),
            Ok(_) => {}
            Err(_) => panic!("no line `{line}`"),
        }
    }
}

#[test]
fn an_app_that_ends_at_the_start_of_the_device_opens_again() {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let apk = target.join("fixtures/apps/entry.apk");
    assert!(apk.exists(), "run `cargo xtask app-fixtures` first: {}", apk.display());
    let profile = std::env::temp_dir().join(format!("bareapk-test-boot-{}", std::process::id()));
    let start = || {
        let (tell, told) = channel();
        let options = SessionOptions::new(&image, &apk, &profile);
        (App::start(options, Arc::new(Listener(Mutex::new(tell)))).unwrap(), told)
    };
    let there = "Welcome is there root true";
    // An app that is new hears nothing.
    let (app, told) = start();
    expect(&told, there);
    drop(app);
    bareapk_os::wait_for_saves(PATIENCE);

    let (app, told) = start();
    expect(&told, there);
    expect(&told, "the device has started");
    expect(&told, there);
    // The second process does not hear it again. The broadcast comes 1.5 s after the start.
    while let Ok(event) = told.recv_timeout(Duration::from_secs(3)) {
        match event {
            Event::Log(line) if line.message == "the device has started" => {
                panic!("the device started twice")
            }
            Event::Ended(reason) => panic!("the app has ended: {reason:?}"),
            _ => {}
        }
    }
    drop(app);
    bareapk_os::wait_for_saves(PATIENCE);
    let _ = std::fs::remove_dir_all(&profile);
}
