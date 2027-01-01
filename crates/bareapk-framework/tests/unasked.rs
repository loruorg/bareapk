//! Which apps load the Vulkan of the computer. Its driver takes memory and time, so one that has another way to draw, or that
//! draws only with views, runs without it.
//!
//! `VULKAN=FILE` names the library with Vulkan, for a Mac.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bareapk_control::{Engine, EngineHost, Event, FrameView, Request, SessionOptions};
use bareapk_framework::App;

/// Far more than an app needs, also on a computer with much other work.
const PATIENCE: Duration = Duration::from_secs(60);

struct Listener(Mutex<Sender<String>>);

impl EngineHost for Listener {
    fn event(&self, event: Event) {
        let line = match event {
            Event::Log(line) if matches!(line.tag.as_str(), "Triangle" | "Either" | "Sums") => line.message,
            Event::Ended(reason) => format!("ended: {reason:?}"),
            _ => return,
        };
        // The test does not listen any more when it has all lines.
        let _ = self.0.lock().unwrap().send(line);
    }

    fn present(&self, _frame: FrameView<'_>) {}
}

/// The files of all libraries in this process.
#[cfg(target_os = "linux")]
fn libraries() -> Vec<String> {
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
    maps.lines().filter_map(|line| Some(line[line.find('/')?..].to_owned())).collect()
}

#[cfg(target_os = "macos")]
fn libraries() -> Vec<String> {
    use std::ffi::{CStr, c_char};
    unsafe extern "C" {
        fn _dyld_image_count() -> u32;
        fn _dyld_get_image_name(index: u32) -> *const c_char;
    }
    // SAFETY: the names stay as long as their libraries, and no other thread of this test closes one now.
    unsafe {
        let names = (0.._dyld_image_count()).map(|i| _dyld_get_image_name(i));
        names.filter(|n| !n.is_null()).map(|n| CStr::from_ptr(n).to_string_lossy().into_owned()).collect()
    }
}

#[cfg(windows)]
fn libraries() -> Vec<String> {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn K32EnumProcessModules(
            process: *mut c_void,
            list: *mut *mut c_void,
            size: u32,
            used: *mut u32,
        ) -> i32;
        fn K32GetModuleFileNameExW(
            process: *mut c_void,
            module: *mut c_void,
            name: *mut u16,
            size: u32,
        ) -> u32;
    }
    let mut list = [std::ptr::null_mut(); 1024];
    let mut used = 0;
    // SAFETY: each list has the size that the call gets.
    unsafe {
        let own = GetCurrentProcess();
        assert_ne!(K32EnumProcessModules(own, list.as_mut_ptr(), size_of_val(&list) as u32, &mut used), 0);
        let all = &list[..(used as usize / size_of::<*mut c_void>()).min(list.len())];
        let name = |module: &*mut c_void| {
            let mut name = [0; 1024];
            let length = K32GetModuleFileNameExW(own, *module, name.as_mut_ptr(), name.len() as u32);
            String::from_utf16_lossy(&name[..length as usize])
        };
        all.iter().map(name).collect()
    }
}

/// The libraries with Vulkan among them: the one of the system, one that a test names, and that of a setup on a Mac.
fn vulkan() -> Vec<String> {
    let named = std::env::var("VULKAN").unwrap_or_default();
    let is_vulkan = |file: &String| {
        let name = file.rsplit(['/', '\\']).next().unwrap_or_default().to_lowercase();
        name.contains("vulkan") || name.contains("moltenvk") || !named.is_empty() && *file == named
    };
    libraries().into_iter().filter(is_vulkan).collect()
}

/// Runs an app until it has said so many lines and rests.
fn run(image: &Path, name: &str, lines: usize) -> (Vec<String>, Vec<String>) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let apk = target.join(format!("fixtures/apps/{name}.apk"));
    assert!(apk.exists(), "run `cargo xtask app-fixtures` first: {}", apk.display());
    let profile = std::env::temp_dir().join(format!("bareapk-test-unasked-{}-{name}", std::process::id()));
    let (tell, told): (_, Receiver<String>) = channel();
    let vulkan_file = std::env::var_os("VULKAN").map(PathBuf::from);
    let options = SessionOptions { vulkan: vulkan_file, ..SessionOptions::new(image, &apk, &profile) };
    let app = App::start(options, Arc::new(Listener(Mutex::new(tell)))).unwrap();
    let said = (0..lines).map(|_| told.recv_timeout(PATIENCE).unwrap()).collect();
    app.handle(Request::WaitForIdle { quiet_ms: 300, timeout_ms: 30_000 }).unwrap();
    let found = vulkan();
    drop(app);
    bareapk_os::wait_for_saves(PATIENCE);
    // Files that the app still holds open stay on some systems. The folder is in the temporary one.
    let _ = std::fs::remove_dir_all(&profile);
    (said, found)
}

#[test]
fn only_an_app_that_needs_vulkan_loads_it() {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    assert!(!libraries().is_empty());
    let none: [String; 0] = [];
    assert_eq!(run(&image, "hello", 0).1, none, "an app without machine code");
    let (said, found) = run(&image, "sums", 1);
    assert_eq!(said, ["sum 5, Vulkan false"]);
    assert_eq!(found, none, "an app whose machine code draws nothing");
    let (said, found) = run(&image, "either", 2);
    assert_eq!(said, ["Vulkan -3", "OpenGL ES 1 1 0"]);
    assert_eq!(found, none, "an app that also knows OpenGL ES");
    // The same look finds it when an app does need it.
    let (said, found) = run(&image, "triangle", 1);
    if said[0].starts_with("vkEnumerateInstanceExtensionProperties") {
        eprintln!("skipped: this computer has no Vulkan");
    } else {
        assert_ne!(found, none, "{said:?}");
    }
}
