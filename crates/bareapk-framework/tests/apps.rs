//! Runs the apps of `tests/fixtures/apps` that have a file `expected.txt`, and compares what they log.
//!
//! Each line of the file is `Tag: text`. Only lines with these tags count. The texts are what a phone logs. A line that
//! starts with `> ` is a request to the session, as JSON. It is sent when the app has logged the line before it. A line
//! with `< ` names a part of the reply, in its JSON form.
//!
//! Each app has a process of its own. The variable `APP` names one app that runs alone.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bareapk_control::{EngineHost, Event, FrameView, SessionOptions};

/// Far more than an app needs, also on a computer with much other work.
const PATIENCE: Duration = Duration::from_secs(30);
/// Processes with an app at the same time.
const AT_ONCE: usize = 4;

struct Listener(Mutex<Sender<Event>>);

impl EngineHost for Listener {
    fn event(&self, event: Event) {
        // The test does not listen any more when it has all lines.
        let _ = self.0.lock().unwrap().send(event);
    }

    fn present(&self, _frame: FrameView<'_>) {}
}

/// What a run of an app was like.
struct Run {
    /// Logged lines and requests, in the form of the expected file.
    lines: Vec<String>,
    end: String,
}

/// Runs an app until it ends, or until it has logged all that is expected and one line more.
fn run(image: &Path, apk: &Path, expected: &[&str]) -> Run {
    let tags: BTreeSet<&str> = expected.iter().filter_map(|l| Some(l.split_once(": ")?.0)).collect();
    let name = apk.file_stem().unwrap().to_string_lossy().into_owned();
    let profile = std::env::temp_dir().join(format!("bareapk-test-app-{name}-{}", std::process::id()));
    // The files say what a phone does, which has bars on its screen.
    let options = SessionOptions {
        locale: Some("en-US".into()),
        system_bars: true,
        ..SessionOptions::new(image, apk, &profile)
    };
    let (tell, told) = channel();
    let engine = bareapk_framework::start(options, Arc::new(Listener(Mutex::new(tell)))).unwrap();
    let mut out = Run { lines: Vec::new(), end: "it still ran".into() };
    let start = Instant::now();
    let mut reply = String::new();
    loop {
        while let Some(next) = expected.get(out.lines.len()) {
            if let Some(request) = next.strip_prefix("> ") {
                let (line, json) = match engine.handle(serde_json::from_str(request).unwrap()) {
                    Ok((reply, _)) => (next.to_string(), serde_json::to_string(&reply).unwrap()),
                    Err(e) => (format!("{next}: {e}"), String::new()),
                };
                out.lines.push(line);
                reply = json;
            } else if let Some(part) = next.strip_prefix("< ") {
                out.lines.push(if reply.contains(part) { next.to_string() } else { format!("< {reply}") });
            } else {
                break;
            }
        }
        // A line too much would come soon after the last one.
        let wait = if out.lines.len() < expected.len() { PATIENCE } else { Duration::from_millis(300) };
        if start.elapsed() > 2 * PATIENCE {
            break;
        }
        match told.recv_timeout(wait) {
            Ok(Event::Log(line)) if tags.contains(line.tag.as_str()) => {
                out.lines.push(format!("{}: {}", line.tag, line.message));
            }
            Ok(Event::Ended(reason)) => {
                out.end = format!("{reason:?}");
                break;
            }
            Ok(_) => {}
            Err(_) => break,
        }
        let last = out.lines.len().saturating_sub(1);
        if out.lines.last().is_some_and(|line| expected.get(last) != Some(&line.as_str())) {
            // What the app logs next helps to see why.
            while let Ok(event) = told.recv_timeout(Duration::from_millis(300)) {
                match event {
                    Event::Log(line) if tags.contains(line.tag.as_str()) => {
                        out.lines.push(format!("{}: {}", line.tag, line.message));
                    }
                    Event::Ended(reason) => out.end = format!("{reason:?}"),
                    _ => {}
                }
            }
            break;
        }
    }
    drop(engine);
    // Files that the app still holds open stay on some systems. The folder is in the temporary one.
    let _ = std::fs::remove_dir_all(&profile);
    out
}

/// Runs one app in this process, with a package for each processor type if it has C code. Gives the names of those that fail.
fn check(image: &Path, target: &Path, folder: &Path) -> Vec<String> {
    let app = folder.file_name().unwrap().to_string_lossy();
    let expected = std::fs::read_to_string(folder.join("expected.txt")).unwrap();
    let expected: Vec<&str> = expected.lines().collect();
    let has_code = folder.join("jni").is_dir();
    let kinds: &[&str] = if has_code { &["", "x86_64", "armeabi-v7a"] } else { &[""] };
    let mut failed = Vec::new();
    for kind in kinds {
        let abi = if kind.is_empty() { "arm64-v8a" } else { kind };
        let name = if kind.is_empty() { app.to_string() } else { format!("{app}-{kind}") };
        if has_code && !image.join("lib").join(abi).is_dir() {
            eprintln!("skipped: {name}, because the image has no libraries for {abi}");
            continue;
        }
        let apk = target.join("fixtures/apps").join(format!("{name}.apk"));
        assert!(apk.exists(), "run `cargo xtask app-fixtures` first: {}", apk.display());
        let run = run(image, &apk, &expected);
        if run.lines == expected {
            continue;
        }
        let at = expected.iter().zip(&run.lines).take_while(|(a, b)| *a == *b).count();
        eprintln!("{name}: line {} differs", at + 1);
        eprintln!("  expected {:?}\n  logged   {:?}", expected.get(at), run.lines.get(at));
        for line in run.lines.iter().skip(at + 1).take(8) {
            eprintln!("  then     {line:?}");
        }
        eprintln!("  end: {}", run.end);
        failed.push(name);
    }
    failed
}

/// Runs this test again for one app. A process can hold only one runtime with 32-bit code.
fn check_alone(app: &str) -> bool {
    let program = std::env::current_exe().unwrap();
    let test = ["--exact", "apps_log_what_a_phone_logs", "--nocapture"];
    let done = std::process::Command::new(program).args(test).env("APP", app).output().unwrap();
    if !done.status.success() {
        eprintln!("== {app}: {}\n{}", done.status, String::from_utf8_lossy(&done.stderr));
    }
    done.status.success()
}

#[test]
fn apps_log_what_a_phone_logs() {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let folders = root.join("tests/fixtures/apps");
    if let Ok(app) = std::env::var("APP") {
        let failed = check(&image, &target, &folders.join(app));
        assert!(failed.is_empty(), "failed: {failed:?}");
        return;
    }
    let mut apps: Vec<String> = std::fs::read_dir(&folders)
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.path().join("expected.txt").exists())
        .map(|entry| entry.file_name().into_string().unwrap())
        .collect();
    apps.sort();
    let (left, failed) = (Mutex::new(apps), Mutex::new(Vec::new()));
    let next = || left.lock().unwrap().pop();
    let work = || {
        while let Some(app) = next() {
            if !check_alone(&app) {
                failed.lock().unwrap().push(app);
            }
        }
    };
    std::thread::scope(|scope| {
        for _ in 0..AT_ONCE {
            scope.spawn(work);
        }
    });
    let failed = failed.into_inner().unwrap();
    assert!(failed.is_empty(), "failed: {failed:?}");
}
