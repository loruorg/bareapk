use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{LogLevel, LogLine, Network, Orientation, Theme};

/// What a finger does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum PointerAction {
    Down,
    Move,
    Up,
    Cancel,
}

/// What a key does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyAction {
    /// Down, then up.
    Press,
    /// Down only.
    Down,
    /// Up only.
    Up,
}

/// How an intent is delivered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum IntentKind {
    #[default]
    Activity,
    Service,
    Broadcast,
}

/// A value among the extras of an intent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum IntentValue {
    String(String),
    Bool(bool),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    /// An address, which the app gets as a `Uri`.
    Uri(String),
    /// Package and class with a slash between them, which the app gets as a `ComponentName`.
    Component(String),
    Strings(Vec<String>),
    Ints(Vec<i32>),
    Longs(Vec<i64>),
    Floats(Vec<f32>),
    Doubles(Vec<f64>),
    /// An `ArrayList`.
    List(Vec<IntentValue>),
}

/// An Android intent.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[allow(missing_docs)]
pub struct Intent {
    pub kind: IntentKind,
    pub action: Option<String>,
    pub data: Option<String>,
    pub mime_type: Option<String>,
    /// Full class name, or `.Name` below the package.
    pub component: Option<String>,
    pub categories: Vec<String>,
    pub flags: u32,
    pub extras: BTreeMap<String, IntentValue>,
}

/// A question or an order for a session. Coordinates are pixels of the screen as it is held now.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "request")]
#[non_exhaustive]
pub enum Request {
    /// State of the session.
    Info,
    /// Memory, processor time and frames.
    Stats,
    /// What the memory is used for.
    Memory,
    /// Answers [`Event::InstallApp`](crate::Event::InstallApp).
    InstallAnswer {
        /// Number of the question.
        number: u32,
        /// Why the other app is not installed. Without it, it is.
        #[serde(default)]
        error: Option<String>,
    },
    /// One finger.
    Pointer {
        /// Down, move, up or cancel.
        action: PointerAction,
        /// Number of the finger, from 0.
        id: u32,
        /// Pixels from the left.
        x: f32,
        /// Pixels from the top.
        y: f32,
        /// 0 to 1.
        #[serde(default = "one")]
        pressure: f32,
    },
    /// The wheel of a mouse at a place.
    Scroll {
        /// Pixels from the left.
        x: f32,
        /// Pixels from the top.
        y: f32,
        /// Wheel steps, positive to the right.
        dx: f32,
        /// Wheel steps, positive away from the user.
        dy: f32,
    },
    /// The mouse of an app that has it alone, see [`Event::PointerCapture`](crate::Event::PointerCapture).
    CapturedMouse {
        /// Movement to the right.
        #[serde(default)]
        dx: f32,
        /// Movement down.
        #[serde(default)]
        dy: f32,
        /// The buttons that are down: 1 left, 2 right, 4 middle, 8 back, 16 forward, added.
        #[serde(default)]
        buttons: i32,
        /// Wheel steps, positive away from the user.
        #[serde(default)]
        scroll: f32,
    },
    /// A key with a number from `android.view.KeyEvent`.
    Key {
        /// Press, down or up.
        action: KeyAction,
        /// Key code.
        code: i32,
        /// Meta state, for example 1 for Shift.
        #[serde(default)]
        meta: i32,
    },
    /// Types text into the view that has the focus.
    Text {
        /// The text.
        text: String,
    },
    /// A key of the host's keyboard. A text field that has the focus gets the text, everything else gets the key.
    Keyboard {
        /// Down or up.
        down: bool,
        /// Key code, or 0 when Android has no number for the key.
        code: i32,
        /// Meta state.
        #[serde(default)]
        meta: i32,
        /// What the key writes with the keyboard layout of the host.
        #[serde(default)]
        text: Option<String>,
    },
    /// Text that an input method of the host has not finished. It replaces the one before. `Text` finishes it.
    Compose {
        /// The text. An empty one takes the unfinished text away.
        text: String,
    },
    /// The mouse is above the screen with no button down, or has left it.
    Hover {
        /// Pixels from the left and from the top.
        at: Option<(f32, f32)>,
    },
    /// The host gives the input focus to the app or takes it away.
    Focus {
        /// Whether the app has it.
        focused: bool,
    },
    /// Somebody can see the screen, or nobody can. The app stops in the second case, as behind another app.
    Visible {
        /// Whether somebody sees it.
        visible: bool,
    },
    /// Gives the present picture to the host once more.
    Redraw,
    /// The icon of the app. The answer is a `Screenshot` with raw pixels.
    Icon {
        /// Width and height in pixels.
        size: u32,
        /// The ID of a shortcut, for its icon. One without an icon has that of the app.
        #[serde(default)]
        shortcut: Option<String>,
    },
    /// The present picture. The reply has PNG bytes as its payload, or RGBA pixels.
    Screenshot {
        /// Raw RGBA in place of PNG.
        #[serde(default)]
        raw: bool,
        /// Black in the place of windows with `FLAG_SECURE`, as in the pictures that a phone takes of its screen.
        #[serde(default)]
        hide_secure: bool,
    },
    /// The views on the screen, as assistive technology sees them.
    ViewTree,
    /// Waits until the main thread and the screen have been quiet for a while.
    WaitForIdle {
        /// How long it has to be quiet, in milliseconds.
        quiet_ms: u64,
        /// When to give up, in milliseconds.
        timeout_ms: u64,
    },
    /// Sends an intent to the app.
    Send(Intent),
    /// Holds the device in another way.
    Rotate {
        /// The new way.
        orientation: Orientation,
    },
    /// Tilts the device away from its position on a table, for games that are steered this way. It stays like this until the next
    /// order.
    Tilt {
        /// How far the right side of the screen goes down, in degrees. Negative for the left side.
        right: f32,
        /// How far the upper side of the screen goes down, in degrees. Negative for the lower side.
        forward: f32,
    },
    /// Sets what the accelerometer says, in meters per second squared and in the directions of the device.
    SetAcceleration {
        /// To the right side.
        x: f32,
        /// To the upper side.
        y: f32,
        /// Out of the screen.
        z: f32,
    },
    /// Changes the screen.
    Resize {
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
        /// Density in dots per inch.
        density: u32,
    },
    /// The window of the host has this size and density now. The app gets both, and its activities are made again when they do not
    /// take another density by themselves. But a game that would be made again keeps its density, and the window scales the
    /// picture: many games end then.
    FitWindow {
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
        /// Density in dots per inch.
        density: u32,
    },
    /// Changes the system theme.
    SetTheme {
        /// Light or dark.
        theme: Theme,
    },
    /// Changes the language, for example to `de-DE`.
    SetLocale {
        /// Language tag.
        locale: String,
    },
    /// Changes the network access.
    SetNetwork {
        /// The new access.
        network: Network,
    },
    /// Sets the position that the app reads.
    SetLocation {
        /// Degrees north.
        latitude: f64,
        /// Degrees east.
        longitude: f64,
        /// Metres above the sea.
        #[serde(default)]
        altitude: f64,
        /// Radius of the error in metres.
        #[serde(default = "accuracy")]
        accuracy: f32,
    },
    /// Sets the battery that the app reads.
    SetBattery {
        /// 0 to 100.
        percent: u8,
        /// Connected to power.
        charging: bool,
    },
    /// Changes the phone that the app sees.
    SetDevice {
        /// The fields that change, see [`Phone::change`](crate::Phone::change).
        device: Value,
    },
    /// The phone that the app sees now.
    GetDevice,
    /// Grants or takes back a permission.
    SetPermission {
        /// Full name, such as `android.permission.CAMERA`.
        permission: String,
        /// Granted or not.
        granted: bool,
    },
    /// Reads the clipboard.
    GetClipboard,
    /// Writes the clipboard.
    SetClipboard {
        /// The text.
        text: String,
    },
    /// The last lines of the log.
    Logs {
        /// Least important level to return.
        level: LogLevel,
        /// How many lines at most.
        limit: u32,
    },
    /// Notifications that the app shows.
    Notifications,
    /// Taps a notification, or a button of it.
    TapNotification {
        /// Its number.
        id: i32,
        /// Its tag, when it has one.
        #[serde(default)]
        tag: Option<String>,
        /// The label of the button. Without it, the notification itself is tapped.
        #[serde(default)]
        action: Option<String>,
    },
    /// Removes a notification, as a person does who swipes it away.
    DismissNotification {
        /// Its number.
        id: i32,
        /// Its tag, when it has one.
        #[serde(default)]
        tag: Option<String>,
    },
    /// What the app offers to open from outside, as a phone shows it when a person presses the icon of the app.
    Shortcuts,
    /// Opens a shortcut.
    OpenShortcut {
        /// Its ID.
        id: String,
    },
    /// Runs a line in the shell of the device.
    Shell {
        /// The command line.
        command: String,
    },
    /// Stops drawing and all threads of the app, and keeps the state.
    Pause,
    /// Goes on after a pause.
    Resume,
    /// Restores the window of the app when it is minimized, and brings it to the front. The host answers this, not the engine.
    ShowWindow {
        /// An XDG activation token of the window that the user works with. Wayland lets a window take the place of another one
        /// only with it. The other systems need none.
        #[serde(default)]
        activation_token: Option<String>,
    },
    /// Lets the app save its state, then ends the session.
    Stop,
}

impl Request {
    /// Whether a person does this with the screen, the mouse or the keyboard. Such requests must keep their order, and all others
    /// can wait without holding them back.
    pub fn is_input(&self) -> bool {
        matches!(
            self,
            Self::Pointer { .. }
                | Self::Scroll { .. }
                | Self::CapturedMouse { .. }
                | Self::Key { .. }
                | Self::Text { .. }
                | Self::Keyboard { .. }
                | Self::Compose { .. }
                | Self::Hover { .. }
                | Self::Focus { .. }
        )
    }
}

fn one() -> f32 {
    1.0
}

fn accuracy() -> f32 {
    10.0
}

/// A rectangle in pixels of the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[allow(missing_docs)]
pub struct Bounds {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Bounds {
    /// The middle, where a tap goes.
    pub fn center(&self) -> (f32, f32) {
        ((self.left + self.right) as f32 / 2.0, (self.top + self.bottom) as f32 / 2.0)
    }

    /// The smallest rectangle around both. An empty one adds nothing.
    pub fn union(self, other: Self) -> Self {
        match (self.is_empty(), other.is_empty()) {
            (true, _) => other,
            (_, true) => self,
            _ => Self {
                left: self.left.min(other.left),
                top: self.top.min(other.top),
                right: self.right.max(other.right),
                bottom: self.bottom.max(other.bottom),
            },
        }
    }

    /// Whether it covers no pixel.
    pub fn is_empty(&self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }
}

/// One view on the screen.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[allow(missing_docs)]
pub struct ViewNode {
    /// Class name, such as `android.widget.Button`.
    pub class: String,
    /// Resource name, such as `com.example:id/save`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// Content description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub bounds: Bounds,
    pub clickable: bool,
    pub focusable: bool,
    pub focused: bool,
    pub enabled: bool,
    pub checkable: bool,
    pub checked: bool,
    pub selected: bool,
    pub scrollable: bool,
    pub editable: bool,
    pub password: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<ViewNode>,
}

impl ViewNode {
    /// This node and all nodes below it, parents first.
    pub fn iter(&self) -> impl Iterator<Item = &ViewNode> {
        let mut stack = vec![self];
        std::iter::from_fn(move || {
            let node = stack.pop()?;
            stack.extend(node.children.iter().rev());
            Some(node)
        })
    }
}

/// State of a session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(missing_docs)]
pub struct SessionInfo {
    pub package: String,
    pub label: String,
    pub version_name: String,
    pub version_code: i64,
    /// Full class name of the visible activity.
    pub activity: Option<String>,
    pub width: u32,
    pub height: u32,
    pub density: u32,
    pub orientation: Orientation,
    pub paused: bool,
    /// A window on the screen has `FLAG_SECURE`: the app wants no pictures of it.
    #[serde(default)]
    pub is_secure: bool,
    /// ABI of the app's machine code, when it has some.
    pub abi: Option<String>,
    /// Android API level of the platform.
    pub api_level: u32,
    /// Address for `adb connect`, when the session was started with a port for it.
    #[serde(default)]
    pub adb: Option<String>,
    /// The session began with the start image of the platform, which makes its start faster.
    #[serde(default)]
    pub start_image: bool,
    /// The app got its classes from the image that an earlier session of it left.
    #[serde(default)]
    pub app_image: bool,
    /// What this session has done for the next start of the app.
    #[serde(default)]
    pub next_start: NextStart,
    /// The servers of the app that others reach now.
    #[serde(default)]
    pub open_ports: Vec<OpenPort>,
}

/// How the next start of an app compares with this one. A session leaves files for it, such as images.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NextStart {
    /// The session is not done with its start, or it makes these files now.
    #[default]
    Open,
    /// The next start has files that this one did not have.
    Faster,
    /// This start had everything already.
    Same,
}

/// A server of the app and its port on the computer. That is another one than in the app when a program has it already.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenPort {
    /// Port in the app.
    pub app: u16,
    /// Port on the computer.
    pub computer: u16,
}

/// What a session uses.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[allow(missing_docs)]
pub struct Stats {
    /// Memory of the process that only it uses, in bytes.
    pub memory_bytes: u64,
    /// All memory of the process, with the parts of files that other processes also use, in bytes.
    pub resident_bytes: u64,
    /// Java heap in use, in bytes.
    pub java_heap_bytes: u64,
    /// Processor time since the start, in milliseconds.
    pub cpu_ms: u64,
    pub uptime_ms: u64,
    pub frames: u64,
    /// Frames that came too late.
    pub janky_frames: u64,
    pub threads: u32,
    /// How often the sound broke off and went on, because the app or this computer was late.
    #[serde(default)]
    pub sound_gaps: u64,
    /// The parts of the start until the first picture, in their order.
    #[serde(default)]
    pub start: Vec<StartPart>,
}

/// A part of the start of an app.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[allow(missing_docs)]
pub struct StartPart {
    pub name: String,
    /// How long it took, in milliseconds.
    pub ms: f64,
    /// Processor time of all threads in that time, in milliseconds.
    pub cpu_ms: f64,
    /// How often a page of memory was not there when a thread touched it.
    pub page_faults: u64,
}

/// The memory of a session by purpose. All numbers are bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryReport {
    /// Mappings of the process by name, the most dirty first.
    pub parts: Vec<MemoryPart>,
    /// Objects of the allocator that are in use.
    pub heap_objects: u64,
    /// Room of the allocator between objects.
    pub heap_gaps: u64,
    /// Free pages of the allocator that did not go back to the system yet.
    pub heap_free: u64,
    /// Pictures and buffers of OpenGL that the graphics card has, the largest first, without what its driver adds. Only the name and
    /// the size are set. On a computer whose card has no memory of its own they are a part of the whole.
    pub card: Vec<MemoryPart>,
    /// How often the session has given its memory up because nothing happened.
    pub rests: u32,
    /// The memory of Java is packed until the app has something to do.
    pub asleep: bool,
    /// How often a session that works has only given the pages of files back.
    pub releases: u32,
    /// Code that has memory of the allocator, the most first. Empty without [`SessionOptions::trace_memory`].
    ///
    /// [`SessionOptions::trace_memory`]: crate::SessionOptions::trace_memory
    pub sites: Vec<MemorySite>,
}

/// The memory of one purpose, in bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryPart {
    /// A file, or what the memory is for.
    pub name: String,
    /// Addresses in use.
    pub size: u64,
    /// In the memory of the computer. Files can share this with other sessions.
    pub resident: u64,
    /// Changed pages that only this session has.
    pub dirty: u64,
    /// What the system has to have for the session, also when nobody has touched it. Windows has a limit for the sum of all
    /// processes. macOS does not say it.
    pub promised: u64,
}

/// Code that has memory of the allocator.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MemorySite {
    /// The function that asked for it, then its callers.
    pub functions: Vec<String>,
    /// An estimate from samples.
    pub bytes: u64,
    /// How many samples there are.
    pub samples: u64,
}

/// A notification of the app.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(missing_docs)]
pub struct NotificationInfo {
    pub id: i32,
    pub tag: Option<String>,
    pub channel: Option<String>,
    pub title: String,
    pub text: String,
    /// Labels of its buttons.
    #[serde(default)]
    pub actions: Vec<String>,
    /// It stays until the app removes it. A person cannot dismiss it.
    #[serde(default)]
    pub ongoing: bool,
}

/// A shortcut of an app.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShortcutInfo {
    /// Names it in requests.
    pub id: String,
    /// Its name.
    pub label: String,
    /// A longer name, for a place with more room.
    pub long_label: Option<String>,
}

/// The answer to a request.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "reply")]
#[non_exhaustive]
pub enum Reply {
    /// It is done.
    Done,
    /// Answer to [`Request::Info`].
    Info(SessionInfo),
    /// Answer to [`Request::Stats`].
    Stats(Stats),
    /// Answer to [`Request::Memory`].
    Memory(MemoryReport),
    /// Answer to [`Request::Screenshot`]. The bytes are the payload of the message.
    Screenshot {
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
        /// A window on the screen has `FLAG_SECURE`: the app wants no pictures of it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        is_secure: bool,
    },
    /// Answer to [`Request::ViewTree`]: one root for each window, the lowest first.
    ViewTree {
        /// Roots of the windows.
        windows: Vec<ViewNode>,
    },
    /// Answer to [`Request::GetDevice`].
    Device {
        /// All values, in the form of the option `device`.
        device: Value,
        /// The fields that the app sees and that do nothing, each with its path.
        not_supported: Vec<String>,
    },
    /// Answer to [`Request::GetClipboard`].
    Clipboard {
        /// The text, when there is one.
        text: Option<String>,
    },
    /// Answer to [`Request::Logs`].
    Logs {
        /// Oldest first.
        lines: Vec<LogLine>,
    },
    /// Answer to [`Request::Notifications`].
    Notifications {
        /// Newest first.
        items: Vec<NotificationInfo>,
    },
    /// Answer to [`Request::Shortcuts`].
    Shortcuts {
        /// In the order in which a person sees them.
        items: Vec<ShortcutInfo>,
    },
    /// Answer to [`Request::Shell`].
    Shell {
        /// Exit code of the command.
        code: i32,
        /// Standard output and error together.
        output: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_keeps_its_order() {
        let text = || String::from("a");
        let typing = [
            Request::Keyboard { down: true, code: 29, meta: 0, text: Some(text()) },
            Request::Compose { text: text() },
            Request::Text { text: text() },
            Request::Hover { at: None },
            Request::Focus { focused: true },
        ];
        assert!(typing.iter().all(Request::is_input));
        assert!(![Request::Info, Request::Redraw, Request::Stop].iter().any(Request::is_input));
    }
}
