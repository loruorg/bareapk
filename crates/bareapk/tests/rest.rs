//! What an app costs while nobody uses it, and that nobody notices its rests. It needs the platform and the small apps of
//! `cargo xtask app-fixtures`.

mod common;

use std::time::{Duration, Instant};

use bareapk::{App, LogLevel, MemoryPart, MemoryReport};
use common::{PATIENCE, Session, start, until};

/// A name, the most that a small app may have after its rest in MB, and where the report says it. The numbers are for a platform
/// without a start image. With one, an app has about half of the first.
type Limit = (&'static str, f64, fn(&MemoryPart) -> u64);

#[cfg(target_os = "linux")]
const LIMITS: [Limit; 2] = [("changed", 9.0, |p| p.dirty), ("resident", 17.0, |p| p.resident)];
/// Windows has one limit for the memory that all processes may use, also when they do not touch it.
#[cfg(windows)]
const LIMITS: [Limit; 2] = [("promised", 60.0, |p| p.promised), ("resident", 30.0, |p| p.resident)];
/// The system decides what it counts as resident.
#[cfg(not(any(target_os = "linux", windows)))]
const LIMITS: [Limit; 1] = [("changed", 30.0, |p| p.dirty)];

/// The report says that the app rests or sleeps before all of the work for it is done.
const WORK: Duration = Duration::from_millis(500);

fn wait_for_rest(app: &App) {
    let before = app.memory().unwrap().rests;
    until("the app rests", || app.memory().unwrap().rests > before);
    std::thread::sleep(WORK);
}

/// What is over its limit.
fn too_much(report: &MemoryReport) -> Vec<String> {
    let mut over = Vec::new();
    for (name, limit, of) in LIMITS {
        let megabytes = report.parts.iter().map(of).sum::<u64>() as f64 / f64::from(1 << 20);
        if megabytes > limit {
            over.push(format!("{megabytes:.1} MB {name}, and {limit} are allowed"));
        }
    }
    over
}

#[test]
fn a_still_app_is_small() {
    let Some(Session { app, _folder }) = start("hello", "id=open") else { return };
    let clock = Instant::now();
    loop {
        // It sleeps first, and then the pages of files go. On a busy computer there is time between the two.
        let report = app.memory().unwrap();
        let over = too_much(&report);
        if report.asleep && over.is_empty() {
            return;
        }
        let largest: Vec<_> = report.parts.iter().take(12).collect();
        assert!(clock.elapsed() < PATIENCE, "asleep: {}, {over:?}: {largest:#?}", report.asleep);
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn nobody_notices_a_rest() {
    // Its text field has a cursor that blinks, so it draws between two rests.
    let Some(Session { app, _folder }) = start("views", "id=press") else { return };
    let before = app.view_tree().unwrap();
    wait_for_rest(&app);
    assert!(app.view_tree().unwrap() == before, "the views are others after the rest");
    app.find("id=press").unwrap().expect("the button is there").tap().unwrap();
    until("the button does something", || {
        app.logs(LogLevel::Info, 200).unwrap().iter().any(|line| line.message.starts_with("pressed"))
    });
}

#[test]
fn a_pause_packs_too() {
    let Some(Session { app, _folder }) = start("views", "id=press") else { return };
    app.pause().unwrap();
    until("the paused runtime is packed", || app.memory().unwrap().asleep);
    app.resume().unwrap();
    app.find("id=press").unwrap().expect("the button is there").tap().unwrap();
    until("the button does something", || {
        app.logs(LogLevel::Info, 200).unwrap().iter().any(|line| line.message.starts_with("pressed"))
    });
    assert!(!app.memory().unwrap().asleep);
}

#[test]
fn a_picture_comes_back() {
    let Some(Session { app, _folder }) = start("hello", "id=open") else { return };
    let before = app.screenshot().unwrap();
    until("the runtime sleeps", || app.memory().unwrap().asleep);
    assert!(app.screenshot().unwrap() == before, "the picture is another one after the rest");
    wait_for_rest(&app);
    assert!(app.screenshot().unwrap() == before, "the picture is another one after two rests");
}

/// Only Unix has a signal that lets a process stand still.
#[cfg(unix)]
mod standstill {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::common::begin;

    /// Each clock of the app beats every 50 ms. This is enough for a computer with much other work.
    const LATE: Duration = Duration::from_secs(3);

    /// The process of an app stands still when the computer sleeps, or when it has too little memory.
    #[test]
    fn all_clocks_go_on_after_a_standstill() {
        const CLOCKS: [&str; 8] = ["frame", "message", "plan", "sleep", "park", "wait", "give", "take"];
        let Some(Session { app, _folder }) = begin("beats") else { return };
        until("the app draws", || app.stats().unwrap().frames > 10);
        let send = |signal| {
            // SAFETY: the process is the one of the app, which lives as long as `app`.
            assert_eq!(unsafe { libc::kill(app.process_id().cast_signed(), signal) }, 0);
        };
        for round in 1..=12 {
            std::thread::sleep(Duration::from_millis(round * 37 % 100));
            send(libc::SIGSTOP);
            std::thread::sleep(Duration::from_millis(round * 211 % 700));
            let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
            send(libc::SIGCONT);
            let (start, frames) = (Instant::now(), app.stats().unwrap().frames);
            loop {
                let log = app.logs(LogLevel::Info, 400).unwrap();
                let beats = |clock: &&str| log.iter().any(|l| l.time_ms >= since && l.message == *clock);
                let still: Vec<_> = CLOCKS.iter().filter(|clock| !beats(clock)).collect();
                if still.is_empty() && app.stats().unwrap().frames > frames {
                    break;
                }
                assert!(start.elapsed() < LATE, "stop {round}: no beat of {still:?}, or no new picture");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}
