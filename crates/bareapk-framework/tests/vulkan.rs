//! An app that draws with Vulkan, from its first function to the pixels in the window. Without a Vulkan on the computer it reads
//! that there is no card.
//!
//! `VULKAN=FILE` names the library with Vulkan, for a Mac.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bareapk_control::{Engine, EngineHost, Event, FrameView, Phone, Reply, Request, SessionOptions, phone};
use bareapk_framework::App;

/// Far more than the app needs, also on a computer with much other work.
const PATIENCE: Duration = Duration::from_secs(60);
const TAG: &str = "Triangle";
/// The tag of the line with the name, the numbers and the version of the card.
const CARD: &str = "Card";
/// How the line of the app begins and ends after `VK_ERROR_INCOMPATIBLE_DRIVER`.
const NO_DRIVER: (&str, &str) = ("vkCreateInstance(", ": -9");
const BLUE: [u8; 4] = [0, 0, 255, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];

/// Hears the lines with some tags.
struct Listener(&'static [&'static str], Mutex<Sender<String>>);

impl EngineHost for Listener {
    fn event(&self, event: Event) {
        let line = match event {
            Event::Log(line) if self.0.contains(&line.tag.as_str()) => line.message,
            Event::Ended(reason) => format!("ended: {reason:?}"),
            _ => return,
        };
        // The test does not listen any more when it has all lines.
        let _ = self.1.lock().unwrap().send(line);
    }

    fn present(&self, _frame: FrameView<'_>) {}
}

/// Reads what the app logs up to a line, and compares it.
fn expect(told: &Receiver<String>, lines: &[&str]) {
    for line in lines {
        assert_eq!(told.recv_timeout(PATIENCE).as_deref(), Ok(*line));
    }
}

/// The triangle has half the width and half the height of the window, with its top in the middle.
fn check_picture(app: &App) {
    let (reply, pixels) = app.handle(Request::Screenshot { raw: true, hide_secure: false }).unwrap();
    let Reply::Screenshot { width, height, .. } = reply else { panic!("{reply:?}") };
    let at = |x: f32, y: f32| {
        let (x, y) = ((width as f32 * x) as usize, (height as f32 * y) as usize);
        pixels.as_chunks::<4>().0[y * width as usize + x]
    };
    for (x, y) in [(0.5, 0.3), (0.5, 0.5), (0.27, 0.74), (0.73, 0.74)] {
        assert_eq!(at(x, y), GREEN, "{x} {y} of {width}x{height}");
    }
    for (x, y) in [(0.01, 0.01), (0.99, 0.99), (0.5, 0.24), (0.5, 0.77), (0.23, 0.74), (0.3, 0.4), (0.7, 0.4)]
    {
        assert_eq!(at(x, y), BLUE, "{x} {y} of {width}x{height}");
    }
}

#[test]
fn a_triangle_is_on_the_screen() {
    for_each_kind(run);
}

/// Calls it with the platform folder and the app for each kind of machine code.
fn for_each_kind(what: fn(&Path, &Path)) {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    for (kind, abi) in [("", "arm64-v8a"), ("-x86_64", "x86_64")] {
        if !image.join("lib").join(abi).is_dir() {
            eprintln!("skipped: the image has no libraries for {abi}");
            continue;
        }
        let apk = target.join("fixtures/apps").join(format!("triangle{kind}.apk"));
        assert!(apk.exists(), "run `cargo xtask app-fixtures` first: {}", apk.display());
        what(&image, &apk);
    }
}

fn run(image: &Path, apk: &Path) {
    let (app, told, profile) = start(image, apk, &[TAG], None);
    let mut first = told.recv_timeout(PATIENCE);
    if first.as_deref() == Ok("surfaces 1 1, of other systems 0") {
        first = told.recv_timeout(PATIENCE);
    }
    match first.as_deref() {
        Ok("card 1 1") => {
            expect(&told, &["swapchains 1", "functions 1 1, unknown 0", "filled 0 12345678 12345678 0"]);
            // The window tells its size once more after it has come.
            for _ in 0..2 {
                expect(&told, &["surface 1080x2400 shows 1, format 37", "enough pictures 1", "shown"]);
            }
            wait(&app);
            check_picture(&app);
            app.handle(Request::Rotate { orientation: bareapk_control::Orientation::Landscape }).unwrap();
            expect(&told, &["surface 2400x1080 shows 1, format 37", "enough pictures 1", "shown"]);
            wait(&app);
            check_picture(&app);
        }
        Ok(line) if let Some(why) = missing(line) => eprintln!("skipped: {why}"),
        other => panic!("{other:?}"),
    }
    end(app, &profile);
}

/// Why this computer cannot go on, from a line of the app. Only one with a card, or with a Vulkan that a test names, can.
fn missing(line: &str) -> Option<&'static str> {
    if line == "no card" {
        return Some("this computer has no card for Vulkan");
    }
    if line.starts_with("vkEnumerateInstanceExtensionProperties") {
        return Some("this computer has no Vulkan");
    }
    let has_no_driver = line.starts_with(NO_DRIVER.0) && line.ends_with(NO_DRIVER.1);
    has_no_driver.then_some("the Vulkan of this computer has no driver")
}

fn start(
    image: &Path,
    apk: &Path,
    tags: &'static [&'static str],
    phone: Option<Phone>,
) -> (App, Receiver<String>, PathBuf) {
    let profile =
        std::env::temp_dir().join(format!("bareapk-test-vulkan-{}-{}", tags.len(), std::process::id()));
    let (tell, told) = channel();
    let vulkan = std::env::var_os("VULKAN").map(PathBuf::from);
    let device = phone.map(Box::new);
    let options =
        SessionOptions { system_bars: false, vulkan, device, ..SessionOptions::new(image, apk, &profile) };
    (App::start(options, Arc::new(Listener(tags, Mutex::new(tell)))).unwrap(), told, profile)
}

fn end(app: App, profile: &Path) {
    drop(app);
    bareapk_os::wait_for_saves(PATIENCE);
    // Files that the app still holds open stay on some systems. The folder is in the temporary one.
    let _ = std::fs::remove_dir_all(profile);
}

#[test]
fn an_app_reads_the_card_of_its_phone() {
    for_each_kind(|image, apk| {
        let vulkan = phone::Vulkan {
            device_id: Some(0xb800_0000),
            api_version: Some("1.1.177".into()),
            ..phone::Vulkan::default()
        };
        let (vendor, renderer) = (Some("ARM".into()), Some("Mali-G715".into()));
        let graphics = phone::Graphics { vendor, renderer, vulkan, ..phone::Graphics::default() };
        let phone = Phone { graphics, ..Phone::default() };
        let (app, told, profile) = start(image, apk, &[TAG, CARD], Some(phone));
        let mut line = told.recv_timeout(PATIENCE).unwrap();
        while line.starts_with("surfaces") || line.starts_with("card") {
            line = told.recv_timeout(PATIENCE).unwrap();
        }
        match missing(&line) {
            Some(why) => eprintln!("skipped: {why}"),
            None => assert_eq!(line, "Mali-G715 13b5 b8000000 1.1"),
        }
        end(app, &profile);
    });
}

fn wait(app: &App) {
    app.handle(Request::WaitForIdle { quiet_ms: 100, timeout_ms: 9000 }).unwrap();
}
