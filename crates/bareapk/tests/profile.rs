//! A profile has one session at a time.

use std::{
    process::Command,
    sync::Barrier,
    thread,
    time::{Duration, Instant},
};

use bareapk::{App, FailureKind, Request, Result, Runtime};

struct Fixture {
    folder: tempfile::TempDir,
    runtime: Runtime,
}

impl Fixture {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("test.apk"), "").unwrap();
        let runtime = Runtime::in_folder(folder.path())
            .unwrap()
            .with_image(folder.path())
            .with_program(env!("CARGO_BIN_EXE_bareapk-test-session"));
        Self { folder, runtime }
    }

    fn start(&self, profile: &str) -> Result<App> {
        self.runtime.app(self.folder.path().join("test.apk")).profile(profile).start()
    }
}

fn is_in_use(start: Result<App>) -> bool {
    let Err(failure) = start else { return false };
    assert_eq!(failure.kind, FailureKind::InvalidRequest, "{failure}");
    let text = "this profile is in use by another session. A second copy of the app needs a profile of its own, for example \
                `profile: \"two\"`";
    assert_eq!(failure.message, text);
    true
}

#[test]
fn a_second_session_is_refused() {
    let fixture = Fixture::new();
    let first = fixture.start("work").unwrap();
    let begin = Instant::now();
    assert!(is_in_use(fixture.start("work")));
    assert!(begin.elapsed() < Duration::from_secs(10), "{:?}", begin.elapsed());
    // Neither the first session nor another profile notices anything.
    first.info().unwrap();
    fixture.start("home").unwrap().info().unwrap();
    first.stop().unwrap();
    fixture.start("work").unwrap().info().unwrap();
}

#[test]
fn of_two_starts_at_the_same_moment_one_wins() {
    let fixture = Fixture::new();
    for _ in 0..3 {
        let together = Barrier::new(2);
        let start = || {
            together.wait();
            fixture.start("work")
        };
        let (one, two) = thread::scope(|scope| {
            let (one, two) = (scope.spawn(start), scope.spawn(start));
            (one.join().unwrap(), two.join().unwrap())
        });
        let (app, refused) = if one.is_ok() { (one, two) } else { (two, one) };
        app.unwrap().info().unwrap();
        assert!(is_in_use(refused));
    }
}

#[test]
fn a_killed_session_leaves_the_profile_free() {
    let fixture = Fixture::new();
    for _ in 0..5 {
        let app = fixture.start("work").unwrap();
        let id = app.process_id().to_string();
        let mut kill = if cfg!(windows) { Command::new("taskkill") } else { Command::new("kill") };
        kill.args(if cfg!(windows) { ["/F", "/PID"].as_slice() } else { &["-9"] }).arg(id);
        assert!(kill.output().unwrap().status.success());
        // Nobody waits for the end of the old process.
        fixture.start("work").unwrap().info().unwrap();
    }
}

#[test]
fn fifty_starts_in_a_row() {
    let fixture = Fixture::new();
    let mut app = fixture.start("work").unwrap();
    for number in 1..50 {
        // The new session starts while the old one ends.
        app = thread::scope(|scope| {
            let old = scope.spawn(|| app.stop().unwrap());
            let new = fixture.start("work");
            old.join().unwrap();
            new.unwrap_or_else(|failure| panic!("start {number}: {failure}"))
        });
    }
    app.info().unwrap();
}

#[test]
fn the_next_session_waits_for_a_slow_end() {
    let fixture = Fixture::new();
    let app = fixture.start("work").unwrap();
    app.request(Request::Shell { command: "end slowly".into() }).unwrap();
    let begin = Instant::now();
    thread::scope(|scope| {
        let old = scope.spawn(|| app.stop().unwrap());
        // The order to stop must be there first.
        thread::sleep(Duration::from_millis(300));
        fixture.start("work").unwrap().info().unwrap();
        old.join().unwrap();
    });
    assert!(begin.elapsed() > Duration::from_secs(3), "the old session ended at once");
    // The mark of the old session says nothing about the new one.
    let app = fixture.start("work").unwrap();
    assert!(is_in_use(fixture.start("work")));
    app.info().unwrap();
}
