//! The control layer against the built-in test app: start, input, views, screens, events and every kind of end.

use std::{path::Path, time::Duration};

use bareapk::{Event, ExitReason, FailureKind, Key, LogLevel, Request, Runtime};

const SECOND: Duration = Duration::from_secs(1);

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

    fn start(&self) -> bareapk::App {
        self.runtime.app(self.folder.path().join("test.apk")).screen(720, 1280, 320).start().unwrap()
    }
}

#[test]
fn an_app_without_a_window_says_so() {
    let fixture = Fixture::new();
    let failure = fixture.start().show_window(None).unwrap_err();
    assert_eq!(failure.kind, FailureKind::Unsupported);
    assert!(failure.message.contains("runs without a window"), "{failure}");
}

#[test]
fn views_and_input() {
    let fixture = Fixture::new();
    let app = fixture.start();
    let button = app.wait_for("id=count", SECOND).unwrap();
    assert_eq!(button.text.as_deref(), Some("Taps: 0"));
    button.tap().unwrap();
    app.find("class=Button & text~=taps").unwrap().unwrap().tap().unwrap();
    assert!(app.find("text=Taps: 2").unwrap().is_some());
    app.type_text("guavas").unwrap();
    app.press(Key::DELETE).unwrap();
    assert_eq!(app.find("id=field").unwrap().unwrap().text.as_deref(), Some("guava"));
    assert_eq!(app.find_all("class=android.widget.Button").unwrap().len(), 1);
    let missing = app.wait_for("text=Nothing", Duration::from_millis(120)).unwrap_err();
    assert_eq!(missing.kind, FailureKind::Timeout);
}

#[test]
fn a_tap_waits_for_a_line_that_moves() {
    let fixture = Fixture::new();
    let app = fixture.start();
    app.press(Key::MENU).unwrap();
    app.wait_for("text=Line", SECOND).unwrap().tap().unwrap();
    assert!(app.find("text=Line").unwrap().is_none(), "the tap went to the place of another line");
    app.press(Key::MENU).unwrap();
    let first = app.wait_for("text=Line", Duration::ZERO).unwrap();
    assert_eq!(first.bounds.top, 420, "without time it is taken where it is");
}

#[test]
fn screens() {
    let fixture = Fixture::new();
    let app = fixture.start();
    let first = app.frame().unwrap();
    assert_eq!((first.width, first.height, first.pixels.len()), (720, 1280, 720 * 1280 * 4));
    let at = (400 * 720 + 100) * 4;
    assert_eq!(first.pixels[at..at + 4], [11, 59, 46, 255]);
    app.tap(100.0, 400.0).unwrap();
    assert!(app.frame_sequence() > first.sequence);
    assert_eq!(app.frame().unwrap().pixels[at + 2], 47);
    assert!(app.screenshot().unwrap().starts_with(b"\x89PNG"));
}

#[test]
fn events_logs_and_the_rest() {
    let fixture = Fixture::new();
    let app = fixture.start();
    let events = app.events();
    assert_eq!(events.next_within(SECOND), Some(Event::Started { package: "com.bareapk.test".into() }));
    assert_eq!(app.logs(LogLevel::Info, 10).unwrap()[0].message, "started");
    assert_eq!(app.clipboard().unwrap(), None);
    app.request(Request::SetClipboard { text: "copied".into() }).unwrap();
    assert_eq!(app.clipboard().unwrap().as_deref(), Some("copied"));
    assert_eq!(app.shell("echo").unwrap(), (0, "echo\n".into()));
    assert_eq!(app.notifications().unwrap()[0].title, "Hello");
    let info = app.info().unwrap();
    assert_eq!((info.package.as_str(), info.width, info.density), ("com.bareapk.test", 720, 320));
    let unsupported = app.request(Request::SetLocale { locale: "de-DE".into() }).unwrap_err();
    assert_eq!(unsupported.kind, FailureKind::Unsupported);
    app.stop().unwrap();
    assert_eq!(app.wait(), ExitReason::Stopped);
    assert_eq!(events.last(), Some(Event::Ended(ExitReason::Stopped)));
    assert_eq!(app.info().unwrap_err().kind, FailureKind::Ended);
}

#[test]
fn a_crash_and_an_exit_are_told_apart() {
    let fixture = Fixture::new();
    let app = fixture.start();
    let failure = app.shell("crash").unwrap_err();
    assert_eq!(failure.kind, FailureKind::Ended);
    assert!(matches!(app.wait(), ExitReason::Crashed { trace } if trace.contains("asked to crash")));
    let app = fixture.start();
    // The engine only knows that the app is gone. The failure names the reason all the same.
    assert_eq!(app.shell("exit").unwrap_err().message, "the app has ended with code 7");
    assert_eq!(app.wait(), ExitReason::Finished { code: 7 });
}

/// Whether a group of processes has a member.
#[cfg(unix)]
fn is_alive(group: u32) -> bool {
    let ask = std::process::Command::new("kill").args(["-0", "--", &format!("-{group}")]).output();
    ask.unwrap().status.success()
}

/// A browser writes into the profile, so nobody may hear of the end before it is gone, also when the session was killed.
#[cfg(unix)]
#[test]
fn the_browser_of_a_killed_session_ends_with_it() {
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    let fixture = Fixture::new();
    let profile = fixture.folder.path().join("own");
    let app = fixture.runtime.app(fixture.folder.path().join("test.apk")).profile_folder(&profile);
    let app = app.start().unwrap();
    let events = app.events();
    let mut browser =
        Command::new("sh").args(["-c", "sleep 60 & sleep 60; true"]).process_group(0).spawn().unwrap();
    let group = browser.id();
    // The session of the test has no pages, so the test writes what it would write.
    std::fs::create_dir_all(profile.join("web")).unwrap();
    std::fs::write(profile.join("web/browser.pid"), format!("{group} {}", app.process_id())).unwrap();
    assert!(is_alive(group));
    // Somebody has to ask how it ended, before the system forgets it.
    let waiter = std::thread::spawn(move || browser.wait().unwrap());
    assert!(Command::new("kill").args(["-9", &app.process_id().to_string()]).status().unwrap().success());
    // A computer that has much to do needs longer than a person would wait.
    while !matches!(events.next_within(30 * SECOND).expect("the end is told"), Event::Ended(_)) {}
    waiter.join().unwrap();
    assert!(!is_alive(group));
    assert!(!profile.join("web/browser.pid").exists());
    assert!(matches!(app.wait(), ExitReason::Crashed { .. }));
}

#[test]
fn a_slow_request_does_not_hold_back_others() {
    let fixture = Fixture::new();
    let app = fixture.start();
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| app.wait_for_idle(SECOND, SECOND));
        std::thread::sleep(Duration::from_millis(50));
        let begin = std::time::Instant::now();
        app.info().unwrap();
        assert!(begin.elapsed() < SECOND / 2);
        waiting.join().unwrap().unwrap();
    });
}

#[test]
fn many_apps_at_the_same_time() {
    let fixture = Fixture::new();
    let start = |number: u32| {
        let app = fixture.runtime.app(fixture.folder.path().join("test.apk"));
        app.profile(format!("p{number}")).screen(720, 1280, 320).start().unwrap()
    };
    let apps: Vec<_> = (0..12).map(start).collect();
    for (taps, app) in apps.iter().enumerate() {
        for _ in 0..taps {
            app.tap(100.0, 400.0).unwrap();
        }
    }
    for (taps, app) in apps.iter().enumerate() {
        assert!(app.find(&format!("text=Taps: {taps}")).unwrap().is_some());
    }
}

#[test]
fn a_start_that_fails_says_why() {
    let fixture = Fixture::new();
    let path = fixture.folder.path().join("note.txt");
    std::fs::write(&path, "").unwrap();
    assert_eq!(fixture.runtime.app(&path).start().unwrap_err().message, "the file is not an APK");
    let missing = fixture.runtime.app("missing.apk").start().unwrap_err();
    assert!(missing.message.contains("missing.apk"));
    let named = fixture.runtime.app(&path).profile("../other").start().unwrap_err();
    assert_eq!(named.kind, FailureKind::InvalidRequest);
    let program = fixture.runtime.clone().with_program(Path::new("/no/such/program"));
    assert_eq!(program.app(&path).start().unwrap_err().kind, FailureKind::NotFound);
    let empty = Runtime::in_folder(fixture.folder.path().join("empty")).unwrap();
    assert!(empty.app(&path).start().unwrap_err().message.contains("bareapk setup"));
}
