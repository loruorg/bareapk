//! The window of a session with the built-in test app, in an X server of its own: pictures, mouse, keys, size and close.
#![cfg(target_os = "linux")]

use std::{
    io::{BufRead, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    time::{Duration, Instant},
};

use bareapk_control::{
    Channel, Event, ExitReason, FromController, FromSession, Receiver, Reply, Request, Sender, SessionInfo,
    SessionOptions,
};
use x11rb::{
    connection::Connection,
    protocol::{
        xproto::{
            AtomEnum, BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, ClientMessageEvent, ConfigureWindowAux,
            ConnectionExt as _, EventMask, ImageFormat, InputFocus, KEY_PRESS_EVENT, KEY_RELEASE_EVENT,
            MOTION_NOTIFY_EVENT, MapState, Window,
        },
        xtest::ConnectionExt as _,
    },
    rust_connection::RustConnection,
};

/// Far more than a window needs, also on a computer with much other work.
const PATIENCE: Duration = Duration::from_secs(30);
/// A point on the button of the test app, and one on its background.
const BUTTON: (i16, i16) = (100, 400);
const GROUND: (i16, i16) = (20, 20);
/// `0x00RRGGBB`. Each tap adds one to the blue part of the button.
const BUTTON_COLOR: u32 = 0x0b_3b2e;
const GROUND_COLOR: u32 = 0xff_f6f3;
/// The key of the letter A on every keyboard of a PC.
const KEY_A: u8 = 38;

/// Stops a process when the test ends in any way.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // It can have ended by itself.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// An X server without a screen, and its name. None on a computer that has none.
fn server() -> Option<(Running, String)> {
    let mut command = Command::new("Xvfb");
    command.args(["-displayfd", "1", "-screen", "0", "1280x1024x24", "-nolisten", "tcp"]);
    let mut child = command.stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut number = String::new();
    BufReader::new(child.stdout.take()?).read_line(&mut number).ok()?;
    Some((Running(child), format!(":{}", number.trim())))
}

/// Tries until the answer is there.
fn wait_for<T>(what: &str, mut attempt: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + PATIENCE;
    loop {
        if let Some(answer) = attempt() {
            return answer;
        }
        assert!(Instant::now() < end, "waited in vain for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Session {
    process: Running,
    sender: Sender<ChildStdin>,
    receiver: Receiver<ChildStdout>,
}

impl Session {
    /// None on a computer without the libraries that a window needs. The program names them.
    fn start(display: &str, profile: &std::path::Path) -> Option<Self> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_bareapk-test-session"));
        command.env("DISPLAY", display).env_remove("WAYLAND_DISPLAY").env_remove("WAYLAND_SOCKET");
        let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let streams = (child.stdout.take().unwrap(), child.stdin.take().unwrap());
        let Channel { receiver, mut sender } = Channel::new(streams.0, streams.1);
        let options = SessionOptions { window: true, ..SessionOptions::new(profile, "test.apk", profile) };
        sender.send(&FromController::Start { options: Box::new(options), frames: None }, &[]).unwrap();
        let mut out = Self { process: Running(child), sender, receiver };
        loop {
            match out.receiver.receive::<FromSession>().unwrap().expect("the session starts").0 {
                FromSession::Ready => return Some(out),
                FromSession::Refused { failure } if failure.message.contains("libraries are missing") => {
                    eprintln!("skipped: {failure}");
                    return None;
                }
                FromSession::Refused { failure } => panic!("{failure}"),
                _ => {}
            }
        }
    }

    /// Reads messages until one has what is wanted.
    fn until<T>(&mut self, wanted: impl Fn(FromSession) -> Option<T>) -> T {
        loop {
            let (message, _) = self.receiver.receive::<FromSession>().unwrap().expect("the session runs");
            if let FromSession::Refused { failure } = &message {
                panic!("{failure}");
            }
            if let Some(found) = wanted(message) {
                return found;
            }
        }
    }

    fn ask(&mut self, body: Request) -> Reply {
        self.sender.send(&FromController::Ask { id: 1, body }, &[]).unwrap();
        self.until(|message| match message {
            FromSession::Answer { body, .. } => Some(body.unwrap()),
            _ => None,
        })
    }

    fn info(&mut self) -> SessionInfo {
        match self.ask(Request::Info) {
            Reply::Info(info) => info,
            other => panic!("{other:?}"),
        }
    }

    fn text(&mut self) -> String {
        let Reply::ViewTree { windows } = self.ask(Request::ViewTree) else { panic!("no views") };
        let field = windows[0].iter().find(|view| view.editable).unwrap();
        field.text.clone().unwrap_or_default()
    }
}

struct Desk {
    x: RustConnection,
    root: Window,
    window: Window,
}

impl Desk {
    /// Waits for the window of the app.
    fn new(display: &str) -> Self {
        let (x, screen) = x11rb::connect(Some(display)).unwrap();
        let root = x.setup().roots[screen].root;
        let window = wait_for("the window", || {
            let all = x.query_tree(root).unwrap().reply().unwrap().children;
            all.into_iter().find(|window| {
                let look = x.get_window_attributes(*window).unwrap().reply();
                let name = x.get_property(false, *window, AtomEnum::WM_NAME, AtomEnum::ANY, 0, 64);
                let name = name.unwrap().reply();
                look.is_ok_and(|l| l.map_state == MapState::VIEWABLE)
                    && name.is_ok_and(|n| n.value == b"Test app")
            })
        });
        Self { x, root, window }
    }

    fn color(&self, (x, y): (i16, i16)) -> Option<u32> {
        let image =
            self.x.get_image(ImageFormat::Z_PIXMAP, self.window, x, y, 1, 1, !0).unwrap().reply().ok()?;
        let bytes: [u8; 4] = image.data.get(..4)?.try_into().ok()?;
        Some(u32::from_le_bytes(bytes) & 0xff_ffff)
    }

    fn wait_for_color(&self, at: (i16, i16), color: u32) {
        wait_for(&format!("{color:06x} at {at:?}"), || (self.color(at) == Some(color)).then_some(()));
    }

    fn input(&self, kind: u8, detail: u8, (x, y): (i16, i16)) {
        self.x.xtest_fake_input(kind, detail, 0, self.root, x, y, 0).unwrap();
        self.x.flush().unwrap();
    }

    fn click(&self, (x, y): (i16, i16)) {
        let place = self.x.translate_coordinates(self.window, self.root, x, y).unwrap().reply().unwrap();
        self.input(MOTION_NOTIFY_EVENT, 0, (place.dst_x, place.dst_y));
        self.input(BUTTON_PRESS_EVENT, 1, (0, 0));
        self.input(BUTTON_RELEASE_EVENT, 1, (0, 0));
    }

    fn key(&self, code: u8) {
        self.input(KEY_PRESS_EVENT, code, (0, 0));
        self.input(KEY_RELEASE_EVENT, code, (0, 0));
    }

    /// What the button in the title bar does.
    fn close(&self) {
        let atom = |name: &[u8]| self.x.intern_atom(false, name).unwrap().reply().unwrap().atom;
        let (protocols, delete) = (atom(b"WM_PROTOCOLS"), atom(b"WM_DELETE_WINDOW"));
        let event = ClientMessageEvent::new(32, self.window, protocols, [delete, 0, 0, 0, 0]);
        self.x.send_event(false, self.window, EventMask::NO_EVENT, event).unwrap();
        self.x.flush().unwrap();
    }
}

#[test]
fn an_app_in_a_window() {
    let Some((_server, display)) = server() else {
        eprintln!("skipped: this computer has no Xvfb");
        return;
    };
    let profile = tempfile::tempdir().unwrap();
    let Some(mut session) = Session::start(&display, profile.path()) else { return };
    let desk = Desk::new(&display);

    // The screen of the app is the inside of the window.
    desk.wait_for_color(BUTTON, BUTTON_COLOR);
    desk.wait_for_color(GROUND, GROUND_COLOR);
    let size = desk.x.get_geometry(desk.window).unwrap().reply().unwrap();
    let info = session.info();
    assert_eq!((info.width, info.height), (size.width.into(), size.height.into()));
    assert_eq!((info.width, info.density), (411, 160));

    desk.click(BUTTON);
    desk.wait_for_color(BUTTON, BUTTON_COLOR + 1);
    desk.x.set_input_focus(InputFocus::PARENT, desk.window, x11rb::CURRENT_TIME).unwrap();
    desk.key(KEY_A);
    desk.key(KEY_A);
    wait_for("the letters", || (session.text() == "aa").then_some(()));

    let wide = ConfigureWindowAux::new().width(600).height(500);
    desk.x.configure_window(desk.window, &wide).unwrap();
    desk.x.flush().unwrap();
    desk.wait_for_color((550, 400), BUTTON_COLOR + 1);
    let info = session.info();
    assert_eq!((info.width, info.height, info.density), (600, 500, 160));

    desk.close();
    let reason = session.until(|message| match message {
        FromSession::Happened { event: Event::Ended(reason) } => Some(reason),
        _ => None,
    });
    assert_eq!(reason, ExitReason::Stopped);
    assert!(session.process.0.wait().unwrap().success());
    // The next window has the same size.
    let saved = std::fs::read_to_string(profile.path().join("window.json")).unwrap();
    assert!(saved.contains("\"size\":[600.0,500.0]"), "{saved}");
}
