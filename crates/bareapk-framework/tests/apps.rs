//! Runs the apps of `tests/fixtures/apps` that have a file `expected.txt`, and compares what they log.
//!
//! Each line of the file is `Tag: text`. Only lines with these tags count. The texts are what a phone logs. A line that
//! starts with `> ` is a request to the session, as JSON. It is sent when the app has logged the line before it. A line
//! with `< ` names a part of the reply, in its JSON form with the first four bytes of its payload. `{apps}` in a request is the folder on the device with all test apps.
//! Behind a request that the session refuses stand a colon and the reason.
//! An app whose folder has a file `device.json` sees that phone.

use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use bareapk_control::{Engine, EngineHost, Event, FrameView, LogLevel, LogLine, Phone, SessionOptions};
use bareapk_framework::{Addresses, App, Settings};

/// Far more than an app needs, also on a computer with much other work.
const PATIENCE: Duration = Duration::from_secs(30);
/// Changed memory that the process may have after all apps have ended, in MB. One app that stays needs more.
const MOST_AT_END: u64 = 64;
/// Where a device shows the shared folder of the computer.
const SHARED: &str = "/storage/emulated/0/Computer";

/// As the program has it. All apps run in this process, and that of the system keeps much of their memory.
#[global_allocator]
static ALLOCATOR: bareapk_mem::Allocator = bareapk_mem::Allocator;

/// How the apps run. What they log is always the same.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    Plain,
    StartImage,
    /// In a process beside the first one, as after a stop while a tool controls the device. Each answer of a service is a parcel then.
    Beside,
}

struct Listener(Mutex<Sender<Event>>);

impl EngineHost for Listener {
    fn event(&self, event: Event) {
        // The test does not listen any more when it has all lines.
        let _ = self.0.lock().unwrap().send(event);
    }

    fn present(&self, _frame: FrameView<'_>) {}
}

/// The end of an app that did not end.
const STILL: &str = "it still ran";

/// What a run of an app was like.
struct Run {
    /// Logged lines and requests, in the form of the expected file.
    lines: Vec<String>,
    /// Warnings and errors of the whole session, for whoever looks for a fault.
    warnings: Vec<String>,
    end: String,
    /// What has to be gone after it.
    life: [Weak<dyn Any + Send + Sync>; 2],
}

fn warning(line: &LogLine) -> Option<String> {
    let is_one = matches!(line.level, LogLevel::Warn | LogLevel::Error | LogLevel::Fatal);
    is_one.then(|| format!("{}: {}", line.tag, line.message))
}

/// The request in a line that can go on with a reason.
fn json_of(line: &str) -> &str {
    let mut all = serde_json::Deserializer::from_str(line).into_iter::<serde::de::IgnoredAny>();
    assert!(matches!(all.next(), Some(Ok(_))), "no request in JSON: {line}");
    &line[..all.byte_offset()]
}

/// Runs an app until it ends, or until it has logged all that is expected and one line more.
fn run(image: &Path, apk: &Path, device: Option<Phone>, expected: &[&str], way: Way) -> Run {
    let tags: BTreeSet<&str> = expected.iter().filter_map(|l| Some(l.split_once(": ")?.0)).collect();
    let name = apk.file_stem().unwrap().to_string_lossy().into_owned();
    let profile = std::env::temp_dir().join(format!("bareapk-test-app-{name}-{}", std::process::id()));
    // The files say what a phone does, which has bars on its screen.
    let options = SessionOptions {
        device: device.map(Box::new),
        locale: Some("en-US".into()),
        system_bars: true,
        // What apps log must not depend on the card of the computer.
        software_graphics: true,
        shared_folder: expected.iter().any(|l| l.contains("{apps}")).then(|| apk.parent().unwrap().into()),
        ..SessionOptions::new(image, apk, &profile)
    };
    let (tell, told) = channel();
    let start_image = way == Way::StartImage;
    let settings = Settings { start_image, only_serves: way == Way::Beside, ..Settings::default() };
    let engine = App::with_settings(options, Arc::new(Listener(Mutex::new(tell))), settings).unwrap();
    assert_eq!(
        engine.runtime().has_start_image(),
        start_image,
        "the image of this program is in the platform folder"
    );
    let life = engine.runtime().life();
    let mut out = Run { lines: Vec::new(), warnings: Vec::new(), end: STILL.into(), life };
    let start = Instant::now();
    let mut reply = String::new();
    loop {
        while let Some(next) = expected.get(out.lines.len()) {
            if let Some(request) = next.strip_prefix("> ") {
                let follows_a_line = out.lines.last().is_some_and(|last| !last.starts_with(['>', '<']));
                if way == Way::Beside && follows_a_line {
                    // A person is slower than the calls between the processes. With one process the main thread has done all.
                    std::thread::sleep(Duration::from_millis(100));
                }
                let request = json_of(request);
                let (line, json) =
                    match engine.handle(serde_json::from_str(&request.replace("{apps}", SHARED)).unwrap()) {
                        Ok((reply, payload)) => {
                            let reply = serde_json::to_string(&reply).unwrap();
                            (
                                format!("> {request}"),
                                format!("{reply} {:?}", payload.get(..4).unwrap_or_default()),
                            )
                        }
                        Err(e) => (format!("> {request}: {e}"), String::new()),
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
            Ok(Event::Log(line)) => out.warnings.extend(warning(&line)),
            Ok(Event::Ended(reason)) => {
                out.end = format!("{reason:?}");
                // Some apps are there to end in the right way.
                if expected.get(out.lines.len()).is_some_and(|next| next.starts_with("= ")) {
                    out.lines.push(format!("= {}", out.end));
                }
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
                    Event::Log(line) => out.warnings.extend(warning(&line)),
                    Event::Ended(reason) => out.end = format!("{reason:?}"),
                    _ => {}
                }
            }
            break;
        }
    }
    if out.lines.len() < expected.len() && out.end == STILL {
        let lines = out.lines.iter().zip(expected).take_while(|(a, b)| a == b).count();
        if lines == out.lines.len() {
            eprintln!(
                "{name} says nothing more after {:?}:\n{}",
                start.elapsed(),
                engine.runtime().threads()
            );
        }
    }
    // Far fewer than each app with many of them makes.
    let Some(last) = engine.running() else { return out };
    let kinds = last.native_kinds();
    if kinds.iter().map(|k| k.1).sum::<usize>() > 300_000 {
        out.lines.push(format!("missing: the end of native objects {:?}", &kinds[..kinds.len().min(5)]));
    }
    // It is another one after an app has started itself again.
    out.life = last.life();
    drop(last);
    drop(engine);
    // The next run has the same folder, and must not find what this one still writes.
    bareapk_os::wait_for_saves(PATIENCE);
    // Files that the app still holds open stay on some systems. The folder is in the temporary one.
    let _ = std::fs::remove_dir_all(&profile);
    out
}

/// The threads that are left, for the message of a failed test.
fn say_who_keeps(name: &str, life: &[Weak<dyn Any + Send + Sync>; 2]) {
    let owners = life.each_ref().map(Weak::strong_count);
    eprintln!("{name} has owners of its machine and its kernel: {owners:?}");
    if let Some(vm) = life[0].upgrade().and_then(|vm| vm.downcast::<bareapk_vm::Vm>().ok()) {
        eprintln!("{}", vm.describe_threads());
    }
    let names = std::fs::read_dir("/proc/self/task").into_iter().flatten().flatten();
    let names = names.filter_map(|task| std::fs::read_to_string(task.path().join("comm")).ok());
    eprintln!("threads of the process: {:?}", names.map(|name| name.trim().to_owned()).collect::<Vec<_>>());
}

/// One test after the other, because each one uses all processors.
static ONE: Mutex<()> = Mutex::new(());

#[test]
fn apps_log_what_a_phone_logs() {
    run_all("apps_log_what_a_phone_logs", Way::Plain);
}

#[test]
fn apps_log_the_same_with_the_start_image() {
    run_all("apps_log_the_same_with_the_start_image", Way::StartImage);
}

#[test]
fn apps_log_the_same_beside_the_system() {
    run_all("apps_log_the_same_beside_the_system", Way::Beside);
}

/// Runs one app with 32-bit code. A process has one window with such addresses, and the first app keeps it.
fn succeeds_alone(test: &str, app: &str) -> bool {
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command.args([test, "--exact", "--nocapture"]).env("APP", app).env("KIND", SMALL);
    command.status().unwrap().success()
}

const SMALL: &str = "armeabi-v7a";

fn run_all(test: &str, way: Way) {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    // One app in place of all, while somebody works on it.
    let only = std::env::var("APP").ok();
    let only_kind = std::env::var("KIND").ok();
    if way == Way::StartImage {
        let is_small = only_kind.as_deref() == Some(SMALL);
        let addresses = if is_small { Addresses::Bits32 } else { Addresses::Bits64 };
        bareapk_framework::make_start_image(&image, None, addresses).unwrap();
    }
    // The real program begins like this. Without it, free memory stays in the process.
    bareapk_mem::prepare_process();
    let (mut failed, mut lives) = (Vec::new(), Vec::new());
    for entry in std::fs::read_dir(root.join("tests/fixtures/apps")).unwrap() {
        let folder = entry.unwrap().path();
        // A few apps are about the first process itself, and say what is another way beside it.
        let beside = folder.join("expected-beside.txt");
        let file = if way == Way::Beside && beside.exists() { beside } else { folder.join("expected.txt") };
        let Ok(expected) = std::fs::read_to_string(file) else { continue };
        let name = folder.file_name().unwrap().to_string_lossy().into_owned();
        if only.as_ref().is_some_and(|only| *only != name) {
            continue;
        }
        let expected: Vec<&str> = expected.lines().collect();
        let phone = std::fs::read(folder.join("device.json")).ok().map(|json| {
            let phone = Phone::read(&serde_json::from_slice(&json).unwrap());
            phone.unwrap_or_else(|error| panic!("{name}: {error}"))
        });
        // An app with C code has a package for each processor type.
        let kinds: &[&str] = if folder.join("jni").is_dir() { &["", "x86_64", SMALL] } else { &[""] };
        for kind in kinds.iter().filter(|k| only_kind.as_ref().is_none_or(|only| only == *k)) {
            let abi = if kind.is_empty() { "arm64-v8a" } else { kind };
            let name = if kind.is_empty() { name.clone() } else { format!("{name}-{kind}") };
            // There can be only one process with addresses of 32 bits.
            if *kind == SMALL && way == Way::Beside {
                continue;
            }
            if *kind == SMALL
                && let Ok(why) = std::fs::read_to_string(folder.join("jni/ONLY_64"))
            {
                eprintln!("skipped: {name}, because {}", why.trim());
                continue;
            }
            if folder.join("jni").is_dir() && !image.join("lib").join(abi).is_dir() {
                eprintln!("skipped: {name}, because the image has no libraries for {abi}");
                continue;
            }
            let apk = target.join("fixtures/apps").join(format!("{name}.apk"));
            assert!(apk.exists(), "run `cargo xtask app-fixtures` first: {}", apk.display());
            if *kind == SMALL && only_kind.is_none() {
                if !succeeds_alone(test, &folder.file_name().unwrap().to_string_lossy()) {
                    failed.push(name);
                }
                continue;
            }
            let run = run(&image, &apk, phone.clone(), &expected, way);
            lives.push((name.clone(), run.life));
            if run.lines == expected {
                continue;
            }
            let at = expected.iter().zip(&run.lines).take_while(|(a, b)| *a == *b).count();
            eprintln!("{name}: line {} differs", at + 1);
            eprintln!("  expected {:?}\n  logged   {:?}", expected.get(at), run.lines.get(at));
            // Whoever works on one app wants to see everything.
            let most = if only.is_some() { usize::MAX } else { 8 };
            for line in run.lines.iter().skip(at + 1).take(most) {
                eprintln!("  then     {line:?}");
            }
            eprintln!("  end: {}", run.end);
            if only.is_some() {
                run.warnings.iter().for_each(|line| eprintln!("  warning  {line}"));
            }
            failed.push(name);
        }
    }
    // A thread that waits for ever would keep the whole runtime of an app that has ended.
    let start = Instant::now();
    while !lives.is_empty() && start.elapsed() < PATIENCE {
        lives.retain(|(_, life)| life.iter().any(|part| part.strong_count() > 0));
        std::thread::sleep(Duration::from_millis(20));
    }
    failed.extend(lives.into_iter().map(|(name, life)| {
        say_who_keeps(&name, &life);
        format!("{name} stays in memory")
    }));
    // Free memory goes back to the system a moment later. Only Linux says exactly which pages a process has changed.
    let changed = || bareapk_mem::parts().iter().map(|part| part.dirty).sum::<u64>() >> 20;
    let start = Instant::now();
    while cfg!(target_os = "linux") && changed() > MOST_AT_END && start.elapsed() < PATIENCE {
        std::thread::sleep(Duration::from_millis(100));
    }
    eprintln!("{} MB are changed after the end of all apps", changed());
    if cfg!(target_os = "linux") && changed() > MOST_AT_END {
        let parts = bareapk_mem::parts();
        parts.iter().take(8).for_each(|p| eprintln!("  {} MB {}", p.dirty >> 20, p.name));
        failed.push("the memory at the end".into());
    }
    let start = Instant::now();
    let too_often = || most_mapped().filter(|(times, _)| *times > MOST_MAPPED);
    while too_often().is_some() && start.elapsed() < PATIENCE {
        std::thread::sleep(Duration::from_millis(100));
    }
    if let Some((times, line)) = too_often() {
        failed.push(format!("{line} is mapped {times} times after the end of all apps"));
    }
    assert!(failed.is_empty(), "failed: {failed:?}");
}

/// What the program itself keeps is mapped once or twice.
const MOST_MAPPED: usize = 8;

/// The file that is mapped most often. Only Linux tells a program what it has mapped. Fonts do not count, because the cache for texts
/// keeps those that it has used last.
fn most_mapped() -> Option<(usize, String)> {
    let maps = std::fs::read_to_string("/proc/self/maps").ok()?;
    let mut all = BTreeMap::<&str, usize>::new();
    let files = maps.lines().filter_map(|line| line.find('/').map(|at| &line[at..]));
    for file in files.filter(|file| !file.starts_with("/memfd:") && !file.contains("/fonts/")) {
        *all.entry(file).or_default() += 1;
    }
    all.into_iter().map(|(file, times)| (times, file.to_owned())).max()
}
