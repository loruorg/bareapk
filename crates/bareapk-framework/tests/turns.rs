//! A session that lives long: it turns its screen, opens and closes activities, and starts its app again. After all that it
//! has the threads, the open files and the memory that it had before, and nothing wakes it up.
//!
//! `TURNS=500` makes a long run of it, and tells which code has the memory that stays at the end.

use std::any::Any;
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use bareapk_control::{EngineHost, Event, FrameView, Orientation, Reply, Request, SessionOptions};
use bareapk_framework::App;

/// Turns before the first look, in which everything that is made once is made.
const FIRST: usize = 12;
const TURNS: usize = 48;
/// Every so many turns the app starts again in another process of the device.
const RESTART: usize = 4;

/// As the program has it.
#[global_allocator]
static ALLOCATOR: bareapk_mem::Allocator = bareapk_mem::Allocator;

/// A session sleeps less than 4 seconds after its last picture. Until then its memory stands still, too.
const STILL: Duration = Duration::from_secs(6);

struct Nobody;

impl EngineHost for Nobody {
    fn event(&self, event: Event) {
        assert!(!matches!(event, Event::Ended(bareapk_control::ExitReason::Crashed { .. })), "{event:?}");
    }

    fn present(&self, _frame: FrameView<'_>) {}
}

/// What the process of the host has.
#[derive(Clone, Copy, Debug)]
struct Use {
    threads: usize,
    files: usize,
    megabytes: usize,
}

impl Use {
    /// The numbers of the Linux kernel.
    fn now() -> Self {
        let count = |folder: &str| std::fs::read_dir(folder).unwrap().count();
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let kilobytes = |name: &str| -> usize {
            let line = status.lines().find_map(|line| line.strip_prefix(name)).unwrap();
            line.trim().trim_end_matches(" kB").parse().unwrap()
        };
        Self {
            threads: count("/proc/self/task"),
            files: count("/proc/self/fd"),
            megabytes: (kilobytes("RssAnon:") + kilobytes("RssShmem:")) >> 10,
        }
    }

    /// The use after the last old process has ended and the session has come to rest.
    fn at_rest() -> Self {
        let (start, mut last) = (Instant::now(), Self::now());
        let mut still = start;
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let now = Self::now();
            if now.threads != last.threads || now.megabytes.abs_diff(last.megabytes) >= 2 {
                (still, last) = (Instant::now(), now);
            }
            if still.elapsed() > STILL || start.elapsed() > Duration::from_secs(60) {
                return now;
            }
        }
    }
}

/// How often files are mapped. They cost little, but a program that maps them again and again has no room one day. Fonts do not count,
/// because they come and go with the texts on the screen.
fn mapped() -> usize {
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
    let counts = |line: &&str| line.contains('/') && !line.contains("/memfd:") && !line.contains("/fonts/");
    maps.lines().filter(counts).count()
}

/// What the open files of the process are, for the message of a failed test.
fn open_files() -> Vec<String> {
    let files = std::fs::read_dir("/proc/self/fd").unwrap().flatten();
    let mut names: Vec<String> = files
        .filter_map(|file| std::fs::read_link(file.path()).ok())
        .map(|to| to.to_string_lossy().into_owned())
        .collect();
    names.sort_unstable();
    names
}

/// How often the threads of the process gave their processor away, by their numbers, with their names.
fn switches() -> HashMap<OsString, (String, u64)> {
    let mut out = HashMap::new();
    for thread in std::fs::read_dir("/proc/self/task").unwrap().flatten() {
        // A thread can end meanwhile.
        let Ok(status) = std::fs::read_to_string(thread.path().join("status")) else { continue };
        let value = |name: &str| status.lines().find_map(|line| line.strip_prefix(name)).unwrap_or_default();
        let count = value("voluntary_ctxt_switches:").trim().parse().unwrap_or(0);
        out.insert(thread.file_name(), (value("Name:").trim().to_owned(), count));
    }
    out
}

/// The threads that wake up while nothing happens, with the number of times.
fn wake_ups(time: Duration) -> Vec<(String, u64)> {
    let before = switches();
    std::thread::sleep(time);
    let own = std::fs::read_link("/proc/thread-self").unwrap();
    let own = own.file_name().unwrap().to_owned();
    let new = switches().into_iter().filter(|(id, _)| *id != own);
    let new = new.map(|(id, (name, count))| (name, count - before.get(&id).map_or(0, |(_, count)| *count)));
    new.filter(|(_, count)| *count > 0).collect()
}

fn ask(app: &App, request: Request) -> Reply {
    use bareapk_control::Engine;
    // The app needs a moment until it can take the first one. On a computer that is busy with its disk, all its threads can
    // stand still for many seconds.
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        match app.handle(request.clone()) {
            Err(_) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            Ok((reply, _)) => return reply,
            Err(e) => {
                let (pause, time) = (Duration::from_micros(300), Duration::from_secs(2));
                let mut seen: Vec<_> = app.runtime().sample_main(pause, time).unwrap().into_iter().collect();
                seen.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
                for (stack, count) in seen.iter().take(25) {
                    eprintln!("{count} times: {}", stack.join(" > "));
                }
                panic!("{request:?}: {}", e.message);
            }
        }
    }
}

fn shell(app: &App, command: &str) -> String {
    match ask(app, Request::Shell { command: command.into() }) {
        Reply::Shell { code: 0, output } => output,
        other => panic!("{command}: {other:?}"),
    }
}

/// What ends with a process of the device.
type Life = Weak<dyn Any + Send + Sync>;

fn turn(app: &App, number: usize, lives: &mut Vec<Life>) {
    let turned = if number.is_multiple_of(2) { Orientation::Landscape } else { Orientation::Portrait };
    ask(app, Request::Rotate { orientation: turned });
    // The new activity takes the place of the old one, which is destroyed.
    shell(app, "am start -W --activity-clear-task -n com.bareapk.tested/.Tested");
    if number.is_multiple_of(RESTART) {
        lives.extend(app.runtime().life());
        shell(app, &format!("echo {number} > /data/local/tmp/note"));
        assert_eq!(shell(app, "pm install -r $(pm path com.bareapk.tested | cut -d: -f2)"), "Success\n");
        assert_eq!(shell(app, "cat /data/local/tmp/note"), format!("{number}\n"), "files of the shell stay");
    }
    ask(app, Request::WaitForIdle { quiet_ms: 20, timeout_ms: 5000 });
}

#[test]
fn a_long_session_does_not_grow() {
    if !cfg!(target_os = "linux") {
        eprintln!("skipped: only Linux tells a process by files how many threads and descriptors it has");
        return;
    }
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let apk = target.join("fixtures/apps/tested.apk");
    assert!(apk.exists(), "run `cargo xtask app-fixtures` first: {}", apk.display());
    let profile = std::env::temp_dir().join(format!("bareapk-test-turns-{}", std::process::id()));
    let wanted = std::env::var("TURNS").ok().and_then(|n| n.parse().ok());
    let turns = wanted.unwrap_or(TURNS);

    let empty = Use::now();
    let app = App::start(SessionOptions::new(image, &apk, &profile), Arc::new(Nobody)).unwrap();
    let mut lives = Vec::new();
    (1..=FIRST).for_each(|n| turn(&app, n, &mut lives));
    let before = Use::at_rest();
    let mapped_before = mapped();
    if wanted.is_some() {
        bareapk_mem::trace_allocations();
    }
    let start = Instant::now();
    (1..=turns).for_each(|n| turn(&app, n, &mut lives));
    let time = start.elapsed();
    let after = Use::at_rest();
    let mapped_after = mapped();
    let files = open_files();
    // The platform watches each finalizer for 10 seconds.
    std::thread::sleep(Duration::from_secs(12));
    let awake = wake_ups(Duration::from_secs(8));
    let old: Vec<usize> = lives.iter().map(Weak::strong_count).filter(|owners| *owners > 0).collect();
    drop(app);
    let gone = Use::at_rest();
    let mapped_at_end = mapped();
    eprintln!(
        "{turns} turns in {time:.1?}: empty {empty:?}, before {before:?}, after {after:?}, gone {gone:?}, awake {awake:?}, mapped \
         files {mapped_before}, {mapped_after}, {mapped_at_end}"
    );
    for site in bareapk_mem::sites().iter().take(30) {
        eprintln!("{} KB, {} notes: {}", site.bytes >> 10, site.notes, site.functions.join(" < "));
    }
    // The folder is in the temporary one, and the session has no file of it open any more.
    std::fs::remove_dir_all(&profile).unwrap();

    assert!(old.is_empty(), "somebody still has a process that was replaced: {old:?} owners");
    assert!(after.threads <= before.threads + 2, "threads: {before:?}, then {after:?}");
    assert!(after.files <= before.files + 2, "open files: {before:?}, then {after:?}: {files:#?}");
    assert!(after.megabytes <= before.megabytes + 12, "memory: {before:?}, then {after:?}");
    assert!(mapped_after <= mapped_before + 8, "mapped files: {mapped_before}, then {mapped_after}");
    assert!(awake.iter().map(|(_, count)| count).sum::<u64>() <= 2, "an idle session wakes up: {awake:?}");
    // Without the app only what the whole program shares stays.
    assert!(gone.threads <= empty.threads + 4, "threads: {empty:?}, then {gone:?}");
    assert!(gone.files <= empty.files + 4, "open files: {empty:?}, then {gone:?}: {:#?}", open_files());
}
