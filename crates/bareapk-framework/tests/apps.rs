//! Runs the apps of `tests/fixtures/apps` that have a file `expected.txt`, and compares what they log.
//!
//! Each line of the file is `Tag: text`. Only lines with these tags count. The texts are what a phone logs. A line that
//! starts with `> ` is a request to the session, as JSON. It is sent when the app has logged the line before it. A line
//! with `< ` names a part of the reply, in its JSON form.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bareapk_control::{EngineHost, Event, FrameView, SessionOptions};

/// Far more than an app needs, also on a computer with much other work.
const PATIENCE: Duration = Duration::from_secs(30);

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

/// A program can have one runtime with 32-bit code, which stays until the program ends. So such a package gets a program of
/// its own, which is this test again.
fn passes_alone(package: &str) -> bool {
    let test = std::env::current_exe().unwrap();
    let mut command = std::process::Command::new(test);
    command.args(["--exact", "apps_log_what_a_phone_logs", "--nocapture"]).env("APP", package);
    command.status().unwrap().success()
}

#[test]
fn apps_log_what_a_phone_logs() {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    // One app or one of its packages in place of all.
    let only = std::env::var("APP").ok();
    let mut failed = Vec::new();
    for entry in std::fs::read_dir(root.join("tests/fixtures/apps")).unwrap() {
        let folder = entry.unwrap().path();
        let Ok(expected) = std::fs::read_to_string(folder.join("expected.txt")) else { continue };
        let name = folder.file_name().unwrap().to_string_lossy().into_owned();
        let expected: Vec<&str> = expected.lines().collect();
        // An app with C code has a package for each processor type.
        let kinds: &[&str] = if folder.join("jni").is_dir() { &["", "x86_64", "armeabi-v7a"] } else { &[""] };
        for kind in kinds {
            let abi = if kind.is_empty() { "arm64-v8a" } else { kind };
            let app = &name;
            let name = if kind.is_empty() { app.clone() } else { format!("{app}-{kind}") };
            if only.as_ref().is_some_and(|only| only != app && *only != name) {
                continue;
            }
            if folder.join("jni").is_dir() && !image.join("lib").join(abi).is_dir() {
                eprintln!("skipped: {name}, because the image has no libraries for {abi}");
                continue;
            }
            let apk = target.join("fixtures/apps").join(format!("{name}.apk"));
            assert!(apk.exists(), "run `cargo xtask app-fixtures` first: {}", apk.display());
            if *kind == "armeabi-v7a" && only.as_ref() != Some(&name) {
                if !passes_alone(&name) {
                    failed.push(name);
                }
                continue;
            }
            let run = run(&image, &apk, &expected);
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
    }
    assert!(failed.is_empty(), "failed: {failed:?}");
}
