use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{Bounds, OpenPort};

/// Priority of a log line, with the letters of `logcat`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum LogLevel {
    Verbose,
    Debug,
    Info,
    Warn,
    Error,
    Fatal,
}

impl LogLevel {
    /// The letter that `logcat` prints.
    pub fn letter(self) -> char {
        match self {
            Self::Verbose => 'V',
            Self::Debug => 'D',
            Self::Info => 'I',
            Self::Warn => 'W',
            Self::Error => 'E',
            Self::Fatal => 'F',
        }
    }
}

/// One line of the app's log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLine {
    /// Milliseconds since 1970.
    pub time_ms: u64,
    /// Priority.
    pub level: LogLevel,
    /// Tag of the caller.
    pub tag: String,
    /// The text, which can have several lines.
    pub message: String,
    /// Thread that wrote it.
    pub thread: u32,
}

/// Why a session ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "reason")]
pub enum ExitReason {
    /// The controller asked for it, or a person closed the window.
    Stopped,
    /// The app ended itself.
    Finished {
        /// The exit code of the app.
        code: i32,
    },
    /// An exception that nobody caught.
    Crashed {
        /// Stack trace.
        trace: String,
    },
}

/// What the mouse looks like above a view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum PointerShape {
    Hidden,
    #[default]
    Arrow,
    ContextMenu,
    Hand,
    Help,
    Wait,
    Cell,
    Cross,
    Text,
    VerticalText,
    Alias,
    Copy,
    NoDrop,
    AllScroll,
    LeftRight,
    UpDown,
    TopRight,
    TopLeft,
    ZoomIn,
    ZoomOut,
    Grab,
    Grabbing,
}

/// What became of the window of the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowState {
    /// The user has minimized it, or hidden the program.
    Minimized,
    /// It can be seen, for the first time or again. It can still lie behind others.
    Shown,
    /// It is gone, and the app ends.
    Closed,
}

/// What an app needs and this computer or this device does not have.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Need {
    /// A browser that shows web pages. A setup can get one.
    Browser,
    /// The services that Google adds to Android.
    GoogleServices,
    /// Google's check of the device, also the older SafetyNet.
    PlayIntegrity,
    /// A proof that a key is in the hardware of a phone.
    KeyAttestation,
    /// Another app of the phone, which the option `device` lists and which is not here. An app wants to open it.
    OtherApp,
}

/// Something that happened in a session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "event")]
#[non_exhaustive]
pub enum Event {
    /// The app process exists and its code runs.
    Started {
        /// Package name.
        package: String,
    },
    /// The first complete picture of the app is on the screen.
    FirstFrame {
        /// Milliseconds since somebody asked for the app, see [`SessionOptions::asked_at`](crate::SessionOptions::asked_at).
        after_ms: u64,
    },
    /// The visible activity changed.
    Activity {
        /// Full class name.
        name: String,
    },
    /// The app wrote to its log.
    Log(LogLine),
    /// The app showed a toast.
    Toast {
        /// Its text.
        text: String,
    },
    /// The app posted, changed or removed notifications. The list can be read with a request.
    Notifications {
        /// How many there are now.
        count: u32,
    },
    /// The app offers other shortcuts now. The list can be read with a request.
    Shortcuts {
        /// How many there are now.
        count: u32,
    },
    /// The app wants another program to open an address.
    OpenUrl {
        /// The address.
        url: String,
    },
    /// The user dropped an app on the window, to open it.
    OpenApp {
        /// An APK, or an archive with split APKs.
        path: PathBuf,
    },
    /// The app installs another app, and a person has agreed. Each session runs one app, so the host starts another session, or
    /// does what it wants with the files. It answers with [`Request::InstallAnswer`](crate::Request::InstallAnswer).
    InstallApp {
        /// Names the question in the answer.
        number: u32,
        /// The base APK, followed by its split APKs. They are copies, which belong to the host now.
        files: Vec<PathBuf>,
        /// Package name.
        package: String,
        /// Name that a person sees.
        label: String,
    },
    /// The screen has another size now.
    Resized {
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
    },
    /// The app wrote to the clipboard. The text can be read with a request.
    Clipboard,
    /// The app wants the screen to stay on, or no longer.
    KeepAwake {
        /// Whether it wants that.
        on: bool,
    },
    /// The user went back from the first screen of the app, or the app put itself behind the others. It still runs. While a
    /// client of `adb` is connected, or a tool such as the server of Appium runs, the app goes behind the home screen of the
    /// device, and this does not come.
    Background,
    /// The window of the app has another state now. A Wayland compositor does not tell a program that its window is minimized.
    Window {
        /// The new state.
        state: WindowState,
    },
    /// The mouse has another shape now.
    Pointer {
        /// The new shape.
        shape: PointerShape,
    },
    /// The app wants the mouse alone, or no longer: all its movements, and no pointer on the screen. Until it ends, the mouse goes
    /// to the app with [`Request::CapturedMouse`](crate::Request::CapturedMouse).
    PointerCapture {
        /// Whether it has it now.
        on: bool,
    },
    /// The view that has the focus takes text, or no longer.
    Editor {
        /// Where the text goes on the screen.
        area: Option<Bounds>,
    },
    /// A server of the app came or went.
    OpenPorts {
        /// All servers that others reach now.
        ports: Vec<OpenPort>,
    },
    /// The app does not answer input.
    NotResponding {
        /// What the main thread does.
        trace: String,
    },
    /// The app needs something that is not here, so a part of it does not work. A session says it once for each thing.
    Needs {
        /// The thing.
        what: Need,
        /// The package of the other app, for [`Need::OtherApp`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        package: Option<String>,
        /// The same for people, with what they can do.
        message: String,
    },
    /// The session has ended. Nothing comes after this.
    Ended(ExitReason),
}
