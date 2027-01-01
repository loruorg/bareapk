//! A running app, seen from the program that controls it.

mod element;
mod gesture;
mod process;

use std::{
    path::Path,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use bareapk_control::{
    Bounds, Event, ExitReason, Failure, FailureKind, Frame, Intent, KeyAction, LogLevel, LogLine,
    MemoryReport, NotificationInfo, Orientation, Reply, Request, SessionInfo, SessionOptions, ShortcutInfo,
    Stats, Theme, ViewNode,
};

pub use self::element::Element;
use self::process::{End, Process};
use crate::{Key, Result, Selector, picture};

/// How long a view may move before it counts as one that always moves.
const MOVING: Duration = Duration::from_secs(1);
/// The pause between two looks at a view that moves: longer than a frame.
const LOOK: Duration = Duration::from_millis(60);

/// A running app. Clones refer to the same app. The app ends when the last one is dropped.
#[derive(Clone, Debug)]
pub struct App {
    process: Arc<Process>,
}

/// Events of an app, from the moment of the subscription. It ends when the app ends.
#[derive(Debug)]
pub struct Events(mpsc::Receiver<Event>);

impl Iterator for Events {
    type Item = Event;

    fn next(&mut self) -> Option<Event> {
        self.0.recv().ok()
    }
}

impl Events {
    /// The next event, or `None` when none comes in this time or the app has ended.
    pub fn next_within(&self, time: Duration) -> Option<Event> {
        self.0.recv_timeout(time).ok()
    }
}

fn unexpected(reply: &Reply) -> Failure {
    Failure::new(FailureKind::Internal, format!("the session gave an answer to another question: {reply:?}"))
}

macro_rules! ask {
    ($app:expr, $request:expr, $pattern:pat => $value:expr) => {
        match $app.request($request)?.0 {
            $pattern => Ok($value),
            other => Err(unexpected(&other)),
        }
    };
}

impl App {
    /// Starts an app with a given `bareapk` program. [`Runtime::app`](crate::Runtime::app) is the usual way.
    pub fn start(program: &Path, options: SessionOptions) -> Result<Self> {
        Ok(Self { process: Arc::new(Process::start(program, options)?) })
    }

    /// Sends a request and waits for the answer. The other methods are shortcuts for this.
    pub fn request(&self, request: Request) -> Result<(Reply, Vec<u8>)> {
        self.process.request(request)
    }

    fn order(&self, request: Request) -> Result<()> {
        ask!(self, request, Reply::Done => ())
    }

    /// Events from now on.
    pub fn events(&self) -> Events {
        Events(self.process.subscribe())
    }

    /// Number of the process on the host.
    pub fn process_id(&self) -> u32 {
        self.process.id()
    }

    /// Why the app ended, or `None` while it runs.
    pub fn exit_reason(&self) -> Option<ExitReason> {
        self.process.exit_reason()
    }

    /// Waits until the app ends.
    pub fn wait(&self) -> ExitReason {
        self.process.wait()
    }

    /// Tells when the app has ended and nothing of it is left. Unlike a clone, it does not keep the app.
    pub(crate) fn end(&self) -> End {
        self.process.end()
    }

    /// Package, version, visible activity and screen.
    pub fn info(&self) -> Result<SessionInfo> {
        ask!(self, Request::Info, Reply::Info(info) => info)
    }

    /// Memory, processor time and frames.
    pub fn stats(&self) -> Result<Stats> {
        ask!(self, Request::Stats, Reply::Stats(stats) => stats)
    }

    /// What the memory of the session is used for.
    pub fn memory(&self) -> Result<MemoryReport> {
        ask!(self, Request::Memory, Reply::Memory(report) => report)
    }

    /// Answers [`Event::InstallApp`]: the other app is installed, or the reason why not.
    pub fn answer_install(&self, number: u32, error: Option<String>) -> Result<()> {
        self.order(Request::InstallAnswer { number, error })
    }

    /// The present picture as a PNG file. It also shows windows of which the app wants no pictures. `is_secure` in
    /// [`info`](Self::info) says that there is one.
    pub fn screenshot(&self) -> Result<Vec<u8>> {
        self.marked_screenshot().map(|(png, _)| png)
    }

    /// The picture, and whether the app wants none of what it shows.
    pub(crate) fn marked_screenshot(&self) -> Result<(Vec<u8>, bool)> {
        match self.request(Request::Screenshot { raw: false, hide_secure: false })? {
            (Reply::Screenshot { is_secure, .. }, png) => Ok((png, is_secure)),
            (other, _) => Err(unexpected(&other)),
        }
    }

    /// The icon of the app, or of the shortcut with this ID, as a PNG file. A shortcut without an icon has that of the app.
    pub fn icon(&self, size: u32, shortcut: Option<String>) -> Result<Vec<u8>> {
        match self.request(Request::Icon { size, shortcut })? {
            (Reply::Screenshot { width, height, .. }, pixels) => picture::png(width, height, &pixels),
            (other, _) => Err(unexpected(&other)),
        }
    }

    /// The last picture that the app drew. Only the first call after some time asks the app for it, so this is fast enough for a
    /// live view.
    pub fn frame(&self) -> Option<Frame> {
        self.process.frame()
    }

    /// Number of the last picture. When it has not changed, [`frame`](Self::frame) gives the same picture again.
    pub fn frame_sequence(&self) -> u64 {
        self.process.frame_sequence()
    }

    /// The views on the screen: one root for each window, the top window last.
    pub fn view_tree(&self) -> Result<Vec<ViewNode>> {
        ask!(self, Request::ViewTree, Reply::ViewTree { windows } => windows)
    }

    /// The first view that fits, or `None`.
    pub fn find(&self, selector: &str) -> Result<Option<Element>> {
        let selector: Selector = selector.parse()?;
        Ok(selector.find(&self.view_tree()?).map(|node| Element::new(self, node)))
    }

    /// All views that fit.
    pub fn find_all(&self, selector: &str) -> Result<Vec<Element>> {
        let selector: Selector = selector.parse()?;
        Ok(selector.find_all(&self.view_tree()?).into_iter().map(|node| Element::new(self, node)).collect())
    }

    /// Waits until a view fits and stands still. The lines of a menu that opens move, and a tap would hit another one. A
    /// view that always moves is taken where it is after a second.
    pub fn wait_for(&self, selector: &str, timeout: Duration) -> Result<Element> {
        let parsed: Selector = selector.parse()?;
        let end = Instant::now() + timeout;
        let mut seen: Option<(Bounds, Instant)> = None;
        loop {
            if let Some(node) = parsed.find(&self.view_tree()?) {
                let since = seen.map_or_else(Instant::now, |(_, since)| since);
                let rests = seen.is_some_and(|(before, _)| before == node.bounds);
                if rests || since.elapsed() >= MOVING || Instant::now() >= end {
                    return Ok(Element::new(self, node));
                }
                seen = Some((node.bounds, since));
                // It returns at once when the app already rests. An app that never does is no error here.
                let _ = self.wait_for_idle(LOOK / 3, LOOK);
                continue;
            }
            if Instant::now() >= end {
                return Err(Failure::new(
                    FailureKind::Timeout,
                    format!(
                        "no view fits `{parsed}` after {} ms. Read the view tree to see what is there.",
                        timeout.as_millis()
                    ),
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Waits until the app has been quiet for `quiet`.
    pub fn wait_for_idle(&self, quiet: Duration, timeout: Duration) -> Result<()> {
        self.order(Request::WaitForIdle { quiet_ms: millis(quiet), timeout_ms: millis(timeout) })
    }

    /// Types into the view that has the focus.
    pub fn type_text(&self, text: impl Into<String>) -> Result<()> {
        self.order(Request::Text { text: text.into() })
    }

    /// Presses a key.
    pub fn press(&self, key: Key) -> Result<()> {
        self.order(Request::Key { action: KeyAction::Press, code: key.0, meta: 0 })
    }

    /// Sends an intent.
    pub fn send(&self, intent: Intent) -> Result<()> {
        self.order(Request::Send(intent))
    }

    /// Opens an address in the app, as a tapped link would.
    pub fn open_url(&self, url: impl Into<String>) -> Result<()> {
        self.send(crate::links::intent(url.into()))
    }

    /// Holds the device in another way.
    pub fn rotate(&self, orientation: Orientation) -> Result<()> {
        self.order(Request::Rotate { orientation })
    }

    /// Tilts the device, for games that are steered this way: how many degrees the right side and the upper side of the screen go
    /// down. It stays like this until the next tilt, and with zeros it lies flat.
    pub fn tilt(&self, right: f32, forward: f32) -> Result<()> {
        self.order(Request::Tilt { right, forward })
    }

    /// Switches between the light and the dark theme.
    pub fn set_theme(&self, theme: Theme) -> Result<()> {
        self.order(Request::SetTheme { theme })
    }

    /// Changes the phone that the app sees, in the form of the option `device`. Objects are merged field by field, lists are replaced as a
    /// whole, and `null` takes a field back to its value without `device`. The app hears of it as on a phone.
    ///
    /// What only the next start can change is an error of the kind [`NeedsRestart`](crate::FailureKind::NeedsRestart).
    pub fn set_device(&self, change: serde_json::Value) -> Result<()> {
        self.order(Request::SetDevice { device: change })
    }

    /// The phone that the app sees now, in the form of the option `device`, and the fields that the app sees and that do nothing.
    pub fn device(&self) -> Result<(serde_json::Value, Vec<String>)> {
        ask!(self, Request::GetDevice, Reply::Device { device, not_supported } => (device, not_supported))
    }

    /// Lines of the log, oldest first.
    pub fn logs(&self, level: LogLevel, limit: u32) -> Result<Vec<LogLine>> {
        ask!(self, Request::Logs { level, limit }, Reply::Logs { lines } => lines)
    }

    /// Notifications that the app shows.
    pub fn notifications(&self) -> Result<Vec<NotificationInfo>> {
        ask!(self, Request::Notifications, Reply::Notifications { items } => items)
    }

    /// Taps a notification, or the button of it that has this label.
    pub fn tap_notification(&self, id: i32, tag: Option<String>, action: Option<String>) -> Result<()> {
        self.order(Request::TapNotification { id, tag, action })
    }

    /// Removes a notification, as a person does who swipes it away.
    pub fn dismiss_notification(&self, id: i32, tag: Option<String>) -> Result<()> {
        self.order(Request::DismissNotification { id, tag })
    }

    /// What the app offers to open from outside, as a phone shows it when a person presses the icon of the app.
    pub fn shortcuts(&self) -> Result<Vec<ShortcutInfo>> {
        ask!(self, Request::Shortcuts, Reply::Shortcuts { items } => items)
    }

    /// Opens a shortcut by its ID.
    pub fn open_shortcut(&self, id: impl Into<String>) -> Result<()> {
        self.order(Request::OpenShortcut { id: id.into() })
    }

    /// Text on the clipboard of the device.
    pub fn clipboard(&self) -> Result<Option<String>> {
        ask!(self, Request::GetClipboard, Reply::Clipboard { text } => text)
    }

    /// Runs a line in the shell of the device. Returns the exit code and the output.
    pub fn shell(&self, command: impl Into<String>) -> Result<(i32, String)> {
        ask!(self, Request::Shell { command: command.into() }, Reply::Shell { code, output } => (code, output))
    }

    /// Freezes the app.
    pub fn pause(&self) -> Result<()> {
        self.order(Request::Pause)
    }

    /// Goes on after [`pause`](Self::pause).
    pub fn resume(&self) -> Result<()> {
        self.order(Request::Resume)
    }

    /// Restores the window of the app when it is minimized, and brings it to the front.
    ///
    /// An app without a window answers [`FailureKind::Unsupported`](crate::FailureKind::Unsupported). So does one whose system
    /// keeps another window in front. A Wayland compositor does that unless it gets an XDG activation token of the window that
    /// the user works with. The other systems need no token.
    pub fn show_window(&self, activation_token: Option<String>) -> Result<()> {
        self.order(Request::ShowWindow { activation_token })
    }

    /// Lets the app save its state and ends it.
    pub fn stop(&self) -> Result<()> {
        self.process.stop()
    }
}

fn millis(time: Duration) -> u64 {
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}
