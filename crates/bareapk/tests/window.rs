//! The window of a session with the built-in test app, on each desk of this computer: pictures, mouse, keys, size and close.

use std::{
    fmt::Display,
    io::Write as _,
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    time::Duration,
};

use bareapk_control::{
    Channel, Event, ExitReason, Failure, FailureKind, FromController, FromSession, LogLevel, Receiver, Reply,
    Request, Sender, SessionInfo, SessionOptions, ViewNode, WindowState,
};
use bareapk_desk::{Away, Desk, Window};

/// Where a click hits the button of the test app, a point of the button that the pointer does not hide then, and one of the
/// background.
const CLICK: (i32, i32) = (100, 400);
const BUTTON: (u32, u32) = (300, 380);
const GROUND: (u32, u32) = (20, 20);
/// Each tap adds one to the blue part of the button.
const BUTTON_COLOR: [u8; 3] = [11, 59, 46];
const GROUND_COLOR: [u8; 3] = [255, 246, 243];

/// Stops a process when the test ends in any way.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // It can have ended by itself.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Leaves a picture of the screen in `target/tmp` when the test fails.
struct Witness<'a>(&'a dyn Desk);

impl Drop for Witness<'_> {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("window-{}.png", self.0.name()));
        let saved = self.0.screen().ok_or_else(|| "there is no picture of it".to_owned());
        match saved.and_then(|screen| screen.save(&path)) {
            Ok(()) => eprintln!("the screen is in {}", path.display()),
            Err(error) => eprintln!("the screen is not known: {error}"),
        }
    }
}

/// Also shown when the test is good, as the output of a good test is not.
fn skipped(what: &str, why: &dyn Display) {
    let _ = writeln!(std::io::stderr(), "skipped the window on {what}: {why}");
}

fn wait_for<T>(what: &str, attempt: impl FnMut() -> Option<T>) -> T {
    bareapk_desk::wait_for(what, attempt).unwrap()
}

struct Session {
    process: Running,
    sender: Sender<ChildStdin>,
    receiver: Receiver<ChildStdout>,
    /// All that the session has told about its window.
    states: Vec<WindowState>,
}

impl Session {
    /// None on a computer without the libraries that a window needs. The program names them.
    fn start(desk: &dyn Desk, profile: &Path, title: Option<&str>) -> Option<Self> {
        Self::start_app(desk, "test.apk", profile, title)
    }

    fn start_app(desk: &dyn Desk, apk: &str, profile: &Path, title: Option<&str>) -> Option<Self> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_bareapk-test-session"));
        desk.aim(&mut command);
        let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let streams = (child.stdout.take().unwrap(), child.stdin.take().unwrap());
        let Channel { receiver, mut sender } = Channel::new(streams.0, streams.1);
        let mut options = SessionOptions::new(profile, apk, profile);
        (options.window, options.title) = (true, title.map(str::to_owned));
        sender.send(&FromController::Start { options: Box::new(options), frames: None }, &[]).unwrap();
        let mut out = Self { process: Running(child), sender, receiver, states: Vec::new() };
        let started = out.until(|message| match message {
            FromSession::Ready => Some(Ok(())),
            FromSession::Refused { failure } => Some(Err(failure)),
            _ => None,
        });
        match started {
            Ok(()) => Some(out),
            Err(failure) if failure.message.contains("libraries are missing") => {
                skipped(desk.name(), &failure);
                None
            }
            Err(failure) => panic!("{failure}"),
        }
    }

    /// Reads messages until one has what is wanted.
    fn until<T>(&mut self, wanted: impl Fn(FromSession) -> Option<T>) -> T {
        loop {
            let (message, _) = self.receiver.receive::<FromSession>().unwrap().expect("the session runs");
            if let FromSession::Happened { event: Event::Window { state } } = &message {
                self.states.push(*state);
            }
            if let Some(found) = wanted(message) {
                return found;
            }
        }
    }

    fn try_to(&mut self, body: Request) -> Result<Reply, Failure> {
        self.sender.send(&FromController::Ask { id: 1, body }, &[]).unwrap();
        self.until(|message| match message {
            FromSession::Answer { body, .. } => Some(body),
            _ => None,
        })
    }

    fn ask(&mut self, body: Request) -> Reply {
        self.try_to(body).unwrap()
    }

    /// Waits until the session has told these states of its window, and no others.
    fn wait_for_states(&mut self, states: &[WindowState]) {
        wait_for(&format!("the states {states:?}"), || {
            self.info();
            (self.states == states).then_some(())
        });
    }

    fn info(&mut self) -> SessionInfo {
        match self.ask(Request::Info) {
            Reply::Info(info) => info,
            other => panic!("{other:?}"),
        }
    }

    /// All densities that the app has had, from its start on.
    fn densities(&mut self) -> Vec<String> {
        let Reply::Logs { lines } = self.ask(Request::Logs { level: LogLevel::Info, limit: 100 }) else {
            panic!("no log")
        };
        lines.iter().filter_map(|line| line.message.strip_prefix("density ")).map(str::to_owned).collect()
    }

    /// The texts of the field and of the button.
    fn texts(&mut self) -> [String; 2] {
        let Reply::ViewTree { windows } = self.ask(Request::ViewTree) else { panic!("no views") };
        [|view: &ViewNode| view.editable, |view: &ViewNode| view.clickable].map(|is_wanted| {
            windows[0].iter().find(|view| is_wanted(view)).unwrap().text.clone().unwrap_or_default()
        })
    }
}

fn wait_for_color(desk: &dyn Desk, window: &dyn Window, (x, y): (u32, u32), color: [u8; 3]) {
    wait_for(&format!("{color:?} at {x}, {y} on {}", desk.name()), || {
        let shown = window.picture()?.color(x, y)?;
        shown.iter().zip(color).all(|(a, b)| a.abs_diff(b) <= desk.tolerance()).then_some(())
    });
}

/// Waits until the screen of the app is the inside of the window.
fn wait_for_size(session: &mut Session, window: &dyn Window) -> SessionInfo {
    wait_for("a screen as large as the window", || {
        let (info, size) = (session.info(), window.size()?);
        ((info.width, info.height) == size).then_some(info)
    })
}

fn use_app(desk: &dyn Desk) {
    let profile = tempfile::tempdir().unwrap();
    let Some(mut session) = Session::start(desk, profile.path(), None) else { return };
    let _witness = Witness(desk);
    let window = wait_for("the window", || desk.window("Test app"));
    let window = &*window;

    let info = wait_for_size(&mut session, window);
    wait_for_color(desk, window, BUTTON, BUTTON_COLOR);
    wait_for_color(desk, window, GROUND, GROUND_COLOR);
    let is_exact = matches!(desk.name(), "X11" | "openbox");
    if is_exact {
        assert_eq!((info.width, info.density), (411, 160));
    }

    window.click(CLICK.0, CLICK.1);
    wait_for("the tap", || (session.texts()[1] == "Taps: 1").then_some(()));
    let [red, green, blue] = BUTTON_COLOR;
    wait_for_color(desk, window, BUTTON, [red, green, blue + 1]);
    window.type_letters("ab");
    wait_for("the letters", || (session.texts()[0] == "ab").then_some(()));

    window.resize(600, 500);
    wait_for("the new size", || {
        let (width, height) = window.size()?;
        // A corner that a mouse pulls stops only near the wanted place.
        (width.abs_diff(600) <= 8 && height.abs_diff(500) <= 8).then_some(())
    });
    let resized = wait_for_size(&mut session, window);
    assert_eq!(resized.density, info.density);
    wait_for_color(desk, window, (550, 400), [red, green, blue + 1]);

    come_to_the_front(desk, &mut session, window);

    window.close();
    let reason = session.until(|message| match message {
        FromSession::Happened { event: Event::Ended(reason) } => Some(reason),
        _ => None,
    });
    assert_eq!(reason, ExitReason::Stopped);
    assert_eq!(session.states.last(), Some(&WindowState::Closed));
    assert!(session.process.0.wait().unwrap().success());
    if is_exact {
        // The next window has the same size.
        let saved = std::fs::read_to_string(profile.path().join("window.json")).unwrap();
        assert!(saved.contains("\"size\":[600.0,500.0]"), "{saved}");
    }
}

fn come_to_the_front(desk: &dyn Desk, session: &mut Session, window: &dyn Window) {
    use WindowState::{Minimized, Shown};

    session.wait_for_states(&[Shown]);
    let away = window.put_away();
    wait_for("the window out of sight", || (!window.is_in_front()).then_some(()));
    if away == Away::Minimized {
        session.wait_for_states(&[Shown, Minimized]);
    }
    let mut answer = session.try_to(Request::ShowWindow { activation_token: None });
    if away == Away::OtherWorkspace {
        let failure = answer.unwrap_err();
        assert!(failure.kind == FailureKind::Unsupported && failure.message.contains("token"), "{failure}");
        assert!(!window.is_in_front());
        let Some(token) = desk.activation_token() else {
            return skipped(desk.name(), &"this version gives no token that brings a window to the front");
        };
        answer = session.try_to(Request::ShowWindow { activation_token: Some(token) });
    }
    assert_eq!(answer, Ok(Reply::Done), "the desk has it in front: {}", window.is_in_front());
    wait_for("the window in front", || window.is_in_front().then_some(()));
    session.wait_for_states(if away == Away::Minimized { &[Shown, Minimized, Shown] } else { &[Shown] });
}

/// Other apps open and close their windows over one that starts. It must not hear that its own window was away: some apps end
/// when they come back.
fn start_in_a_crowd(desk: &dyn Desk) {
    let Some(crowd) = desk.crowd() else { return };
    for _ in 0..5 {
        let profile = tempfile::tempdir().unwrap();
        let Some(mut session) = Session::start(desk, profile.path(), None) else { return };
        session.wait_for_states(&[WindowState::Shown]);
        // Long enough for events that are on their way.
        std::thread::sleep(Duration::from_millis(100));
        session.wait_for_states(&[WindowState::Shown]);
    }
    let profile = tempfile::tempdir().unwrap();
    let Some(mut session) = Session::start(desk, profile.path(), None) else { return };
    drop(crowd);
    let window = wait_for("the window after all others", || desk.window("Test app"));
    wait_for_color(desk, &*window, BUTTON, BUTTON_COLOR);
    session.wait_for_states(&[WindowState::Shown]);
}

/// The name that a person has given to a copy of an app stays, and has one line.
fn use_title(desk: &dyn Desk) {
    let profile = tempfile::tempdir().unwrap();
    let Some(mut session) = Session::start(desk, profile.path(), Some(" Notes\nof Ada ")) else { return };
    let _witness = Witness(desk);
    let window = wait_for("the window with a given title", || desk.window("Notes of Ada"));
    // The app has told its own name before it answers.
    wait_for_size(&mut session, &*window);
    assert!(desk.window("Test app").is_none() && desk.window("Notes of Ada").is_some());
}

/// Some apps end when they get another density, so an app starts with the right one. Later it changes only for an app that can
/// take it. The window scales the picture of the others.
fn use_scales(desk: &dyn Desk) {
    for (apk, last) in [("test.apk", 160), ("keeps.apk", 320)] {
        if !desk.set_scale(2) {
            return;
        }
        let profile = tempfile::tempdir().unwrap();
        let Some(mut session) = Session::start_app(desk, apk, profile.path(), None) else { return };
        let _witness = Witness(desk);
        let window = wait_for("the window on a screen with small pixels", || desk.window("Test app"));
        let size = wait_for_size(&mut session, &*window);
        wait_for_color(desk, &*window, BUTTON, BUTTON_COLOR);
        // The window has heard its scale by now.
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!(session.densities(), ["320"], "{apk} has started with a guess");

        // Changes that follow each other quickly are one for the app.
        for scale in [1, 2, 1] {
            desk.set_scale(scale);
        }
        let info = wait_for("the screen of the app for large pixels", || {
            let info = session.info();
            ((info.width, info.density) == (size.width * last / 160, last)).then_some(info)
        });
        let ratio = info.density / 160;
        wait_for_color(desk, &*window, (BUTTON.0 / ratio, BUTTON.1 / ratio), BUTTON_COLOR);
        window.click(CLICK.0 / ratio as i32, CLICK.1 / ratio as i32);
        wait_for("a tap on the scaled picture", || (session.texts()[1] == "Taps: 1").then_some(()));
        let expected: &[&str] = if last == 160 { &["320", "160"] } else { &["320"] };
        assert_eq!(session.densities(), expected, "{apk}");
    }
}

#[test]
fn an_app_in_a_window() {
    for desk in bareapk_desk::desks() {
        match desk {
            Ok(desk) => {
                use_app(&*desk);
                use_title(&*desk);
                start_in_a_crowd(&*desk);
                use_scales(&*desk);
            }
            Err(reason) => skipped("a desk", &reason),
        }
    }
}
