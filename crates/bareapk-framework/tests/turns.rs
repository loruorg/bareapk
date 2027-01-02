//! A session that lives long: it turns its screen, opens and closes activities, and starts its app again. After all that it
//! has the threads, the open files and the memory that it had before, and nothing wakes it up.
//!
//! `TURNS=500` makes a long run of it, and tells which code has the memory that stays at the end.

mod long;

use std::collections::HashMap;
use std::ffi::OsString;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use bareapk_control::{Orientation, Request, SessionOptions};
use bareapk_framework::App;
use long::{Life, Nobody, Use, ask, mapped, open_files, places, shell};

/// Turns before the first look, in which everything that is made once is made.
const FIRST: usize = 12;
const TURNS: usize = 48;
/// Every so many turns the app starts again in another process of the device.
const RESTART: usize = 4;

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
    let Some((image, apps)) = places() else { return };
    let profile = std::env::temp_dir().join(format!("bareapk-test-turns-{}", std::process::id()));
    let wanted = std::env::var("TURNS").ok().and_then(|n| n.parse().ok());
    let turns = wanted.unwrap_or(TURNS);

    let empty = Use::now();
    let app =
        App::start(SessionOptions::new(&image, apps.join("tested.apk"), &profile), Arc::new(Nobody)).unwrap();
    let mut lives = Vec::new();
    (1..=FIRST).for_each(|n| turn(&app, n, &mut lives));
    let before = Use::at_rest();
    let mapped_before = mapped(&image);
    if wanted.is_some() {
        bareapk_mem::trace_allocations();
    }
    let start = Instant::now();
    (1..=turns).for_each(|n| turn(&app, n, &mut lives));
    let time = start.elapsed();
    let after = Use::at_rest();
    let mapped_after = mapped(&image);
    let files = open_files();
    // The platform watches each finalizer for 10 seconds.
    std::thread::sleep(Duration::from_secs(12));
    let awake = wake_ups(Duration::from_secs(8));
    let old: Vec<usize> = lives.iter().map(Weak::strong_count).filter(|owners| *owners > 0).collect();
    drop(app);
    let gone = Use::at_rest();
    let mapped_at_end = mapped(&image);
    eprintln!(
        "{turns} turns in {time:.1?}: empty {empty:?}, before {before:?}, after {after:?}, gone {gone:?}, awake {awake:?}, files of \
         the platform {mapped_before}, {mapped_after}, {mapped_at_end}"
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
