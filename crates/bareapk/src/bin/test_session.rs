//! A session with a small built-in app, for tests of the control layer and of the language bindings.
//!
//! The app has a title, a text field and a button that counts its taps. It needs no platform folder and reads no APK. With the
//! file name `keeps.apk` it keeps its density while it runs.

use std::{
    process::ExitCode,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use bareapk::{
    Bounds, Event, ExitReason, Failure, FailureKind, LogLevel, LogLine, NextStart, NotificationInfo,
    PointerAction, Reply, Request, SessionInfo, SessionOptions, ShortcutInfo, Stats, ViewNode,
};
use bareapk_control::{Engine, EngineHost, FrameView};

struct TestApp {
    host: Arc<dyn EngineHost>,
    begin: Instant,
    state: Mutex<State>,
}

struct State {
    options: SessionOptions,
    taps: u32,
    text: String,
    clipboard: Option<String>,
    paused: bool,
    down: Option<(f32, f32)>,
    log: Vec<LogLine>,
    frames: u64,
    is_slow_to_end: bool,
    /// How many looks at the views it takes until the line of the menu is at its place. `None` without a menu.
    menu: Option<i32>,
}

const TITLE: Bounds = Bounds { left: 40, top: 40, right: 680, bottom: 140 };
const FIELD: Bounds = Bounds { left: 40, top: 200, right: 680, bottom: 300 };
const BUTTON: Bounds = Bounds { left: 40, top: 360, right: 680, bottom: 480 };
/// The name of an app that would be made again for another density.
const KEEPS: &str = "keeps";
const LINE: Bounds = Bounds { left: 40, top: 700, right: 680, bottom: 760 };

fn start(mut options: SessionOptions, host: Arc<dyn EngineHost>) -> Result<Arc<dyn Engine>, Failure> {
    if options.apks[0].extension().is_none_or(|kind| kind != "apk") {
        return Err(Failure::new(FailureKind::InvalidRequest, "the file is not an APK"));
    }
    let window = host.window();
    if let Some(window) = &window {
        let display = &mut options.display;
        (display.width, display.height, display.density) = (window.width, window.height, window.density);
    }
    let density = options.display.density;
    let state = State {
        options,
        taps: 0,
        text: String::new(),
        clipboard: None,
        paused: false,
        down: None,
        log: Vec::new(),
        frames: 0,
        is_slow_to_end: false,
        menu: None,
    };
    let app = Arc::new(TestApp { host, begin: Instant::now(), state: Mutex::new(state) });
    app.host.event(Event::Started { package: "com.bareapk.test".into() });
    app.host.event(Event::Activity { name: "com.bareapk.test.MainActivity".into() });
    app.log("started");
    // The tests of the languages count the lines of an app without a window.
    if window.is_some() {
        app.log(&format!("density {density}"));
    }
    app.draw();
    app.host.event(Event::FirstFrame { after_ms: 0 });
    Ok(app)
}

fn inside(bounds: Bounds, (x, y): (f32, f32)) -> bool {
    x >= bounds.left as f32 && x < bounds.right as f32 && y >= bounds.top as f32 && y < bounds.bottom as f32
}

impl TestApp {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn log(&self, message: &str) {
        let time_ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_millis() as u64);
        let line = LogLine {
            time_ms,
            level: LogLevel::Info,
            tag: "TestApp".into(),
            message: message.into(),
            thread: 1,
        };
        self.state().log.push(line.clone());
        self.host.event(Event::Log(line));
    }

    fn resize(&self, width: u32, height: u32, density: u32) {
        let before = {
            let display = &mut self.state().options.display;
            let before = display.density;
            (display.width, display.height, display.density) = (width, height, density);
            before
        };
        if before != density {
            self.log(&format!("density {density}"));
        }
        self.host.event(Event::Resized { width, height });
        self.draw();
    }

    /// The density that this app has for a window that wants another one.
    fn density_for(&self, wanted: u32) -> u32 {
        let state = self.state();
        let keeps = state.options.apks[0].file_stem().is_some_and(|name| name == KEEPS);
        if keeps { state.options.display.density } else { wanted }
    }

    fn picture(&self) -> (u32, u32, Vec<u8>) {
        let state = self.state();
        let (width, height) = (state.options.display.width, state.options.display.height);
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let button = inside(BUTTON, (x as f32, y as f32));
                pixels.extend(if button {
                    [11, 59, 46 + state.taps as u8, 255]
                } else {
                    [255, 246, 243, 255]
                });
            }
        }
        (width, height, pixels)
    }

    fn draw(&self) {
        let (width, height, pixels) = self.picture();
        self.state().frames += 1;
        self.host.present(FrameView::new(width, height, width as usize * 4, &pixels));
    }

    fn views(&self) -> ViewNode {
        let mut state = self.state();
        let line = state.menu.as_mut().map(|looks| {
            let up = *looks * 70;
            *looks = (*looks - 1).max(0);
            Bounds { top: LINE.top - up, bottom: LINE.bottom - up, ..LINE }
        });
        let view = |class: &str, id: &str, bounds| ViewNode {
            class: class.into(),
            id: Some(format!("com.bareapk.test:id/{id}")),
            bounds,
            enabled: true,
            ..ViewNode::default()
        };
        let line = line.map(|at| ViewNode {
            text: Some("Line".into()),
            clickable: true,
            ..view("android.widget.TextView", "line", at)
        });
        let children = [
            ViewNode { text: Some("Test app".into()), ..view("android.widget.TextView", "title", TITLE) },
            ViewNode {
                text: (!state.text.is_empty()).then(|| state.text.clone()),
                hint: Some("Type here".into()),
                editable: true,
                focused: true,
                ..view("android.widget.EditText", "field", FIELD)
            },
            ViewNode {
                text: Some(format!("Taps: {}", state.taps)),
                clickable: true,
                ..view("android.widget.Button", "count", BUTTON)
            },
        ];
        ViewNode {
            children: children.into_iter().chain(line).collect(),
            ..view("android.widget.FrameLayout", "root", Bounds { left: 0, top: 0, right: 720, bottom: 1280 })
        }
    }

    fn pointer(&self, action: PointerAction, at: (f32, f32)) {
        let mut state = self.state();
        match action {
            PointerAction::Down => state.down = Some(at),
            PointerAction::Up => {
                let down = state.down.take();
                if down.is_some_and(|down| inside(BUTTON, down)) && inside(BUTTON, at) {
                    state.taps += 1;
                }
                if state.menu.is_some() && inside(LINE, at) {
                    state.menu = None;
                }
            }
            PointerAction::Move | PointerAction::Cancel => {}
        }
    }
}

impl Engine for TestApp {
    fn handle(&self, request: Request) -> Result<(Reply, Vec<u8>), Failure> {
        let reply = match request {
            Request::Info => {
                let state = self.state();
                Reply::Info(SessionInfo {
                    package: "com.bareapk.test".into(),
                    label: "Test app".into(),
                    version_name: "1.0".into(),
                    version_code: 1,
                    activity: Some("com.bareapk.test.MainActivity".into()),
                    width: state.options.display.width,
                    height: state.options.display.height,
                    density: state.options.display.density,
                    orientation: state.options.orientation,
                    paused: state.paused,
                    abi: None,
                    api_level: 34,
                    adb: None,
                    is_secure: false,
                    open_ports: vec![],
                    start_image: false,
                    app_image: false,
                    next_start: NextStart::Open,
                })
            }
            Request::Stats => Reply::Stats(Stats {
                memory_bytes: 1 << 20,
                uptime_ms: self.begin.elapsed().as_millis() as u64,
                frames: self.state().frames,
                threads: 1,
                ..Stats::default()
            }),
            Request::Pointer { action, x, y, .. } => {
                self.pointer(action, (x, y));
                self.draw();
                Reply::Done
            }
            Request::Text { text } => {
                self.state().text.push_str(&text);
                Reply::Done
            }
            Request::Key { code: 67, .. } => {
                self.state().text.pop();
                Reply::Done
            }
            Request::Key { code: 82, .. } => {
                self.state().menu = Some(4);
                Reply::Done
            }
            Request::Keyboard { down: true, text: Some(text), .. } => {
                self.state().text.push_str(&text);
                Reply::Done
            }
            Request::Resize { width, height, density } => {
                self.resize(width, height, density);
                Reply::Done
            }
            Request::FitWindow { width, height, density } => {
                let own = self.density_for(density);
                self.resize(width * own / density, height * own / density, own);
                Reply::Done
            }
            Request::Key { .. }
            | Request::Keyboard { .. }
            | Request::Compose { .. }
            | Request::Hover { .. }
            | Request::Focus { .. }
            | Request::Visible { .. }
            | Request::Scroll { .. }
            | Request::CapturedMouse { .. }
            | Request::Rotate { .. }
            | Request::Tilt { .. }
            | Request::SetAcceleration { .. }
            | Request::SetTheme { .. } => Reply::Done,
            Request::Stop => {
                if self.state().is_slow_to_end {
                    std::thread::sleep(Duration::from_secs(4));
                }
                self.host.event(Event::Ended(ExitReason::Stopped));
                Reply::Done
            }
            Request::Redraw => {
                self.draw();
                Reply::Done
            }
            Request::Screenshot { raw, .. } => {
                let (width, height, pixels) = self.picture();
                return Ok((
                    Reply::Screenshot { width, height, is_secure: false },
                    if raw { pixels } else { png(width, height, &pixels)? },
                ));
            }
            // The size tells a test whether it asked for the app or for a shortcut.
            Request::Icon { size, shortcut } => {
                let side = if shortcut.is_some() { size / 2 } else { size };
                let pixels = [11, 59, 46, 255].repeat((side * side) as usize);
                return Ok((Reply::Screenshot { width: side, height: side, is_secure: false }, pixels));
            }
            Request::ViewTree => Reply::ViewTree { windows: vec![self.views()] },
            Request::WaitForIdle { quiet_ms, .. } => {
                std::thread::sleep(Duration::from_millis(quiet_ms));
                Reply::Done
            }
            Request::GetClipboard => Reply::Clipboard { text: self.state().clipboard.clone() },
            Request::SetClipboard { text } => {
                self.state().clipboard = Some(text);
                Reply::Done
            }
            Request::Logs { level, limit } => {
                let lines: Vec<_> =
                    self.state().log.iter().filter(|line| line.level >= level).cloned().collect();
                Reply::Logs { lines: lines[lines.len().saturating_sub(limit as usize)..].to_vec() }
            }
            Request::Notifications => Reply::Notifications {
                items: vec![NotificationInfo {
                    actions: Vec::new(),
                    ongoing: false,
                    id: 1,
                    tag: None,
                    channel: Some("test".into()),
                    title: "Hello".into(),
                    text: "World".into(),
                }],
            },
            Request::Shortcuts => Reply::Shortcuts {
                items: vec![ShortcutInfo { id: "new".into(), label: "New note".into(), long_label: None }],
            },
            Request::OpenShortcut { id } if id == "new" => Reply::Done,
            Request::Shell { command } => match command.as_str() {
                // Commands that let a test see how a crash and an exit look from outside.
                "crash" => {
                    eprintln!("java.lang.IllegalStateException: asked to crash");
                    std::process::abort();
                }
                // As one whose files a busy disk does not take.
                "end slowly" => {
                    self.state().is_slow_to_end = true;
                    Reply::Done
                }
                "exit" => {
                    self.host.event(Event::Ended(ExitReason::Finished { code: 7 }));
                    return Err(Failure::new(FailureKind::Ended, "the app has ended"));
                }
                _ => Reply::Shell { code: 0, output: format!("{command}\n") },
            },
            Request::Pause | Request::Resume => {
                self.state().paused = matches!(request, Request::Pause);
                Reply::Done
            }
            _ => return Err(Failure::new(FailureKind::Unsupported, "the test app cannot do this")),
        };
        Ok((reply, Vec::new()))
    }
}

fn png(width: u32, height: u32, pixels: &[u8]) -> Result<Vec<u8>, Failure> {
    let fail = |error: png::EncodingError| {
        Failure::new(FailureKind::Internal, format!("cannot make the PNG: {error}"))
    };
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header().map_err(fail)?;
    writer.write_image_data(pixels).map_err(fail)?;
    writer.finish().map_err(fail)?;
    Ok(bytes)
}

fn main() -> ExitCode {
    // A setup asks the program of the sessions for a start image. This app needs none.
    if std::env::args().nth(1).is_some_and(|command| command == "prepare") {
        return ExitCode::SUCCESS;
    }
    match bareapk::session::serve(std::io::stdin(), std::io::stdout(), start) {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            eprintln!("{failure}");
            ExitCode::FAILURE
        }
    }
}
