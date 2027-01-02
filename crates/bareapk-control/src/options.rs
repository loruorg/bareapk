use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::Phone;

/// The screen of a session.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Display {
    /// Width in pixels when the device is held upright.
    pub width: u32,
    /// Height in pixels when the device is held upright.
    pub height: u32,
    /// Density in dots per inch.
    pub density: u32,
    /// Frames per second at most.
    pub refresh_rate: f32,
}

impl Default for Display {
    fn default() -> Self {
        Self { width: 1080, height: 2400, density: 420, refresh_rate: 60.0 }
    }
}

/// How the app reaches the network.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "mode")]
pub enum Network {
    /// Through the host, like any other program.
    #[default]
    Host,
    /// The device is offline.
    Off,
    /// Every connection goes through a proxy: `http://`, `socks5://`, with optional user and password.
    Proxy {
        /// Address of the proxy.
        url: String,
    },
}

/// Who reaches the servers of the app that listen on more than the loopback address. While the device is offline, only the
/// app itself does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenPorts {
    /// Only the app itself.
    Off,
    /// Programs on this computer, through 127.0.0.1.
    #[default]
    Computer,
    /// All computers in the network, as on a phone.
    Network,
}

/// Light or dark system theme.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    /// Light theme.
    #[default]
    Light,
    /// Dark theme.
    Dark,
}

/// How the device is held.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    /// Upright.
    #[default]
    Portrait,
    /// Turned a quarter to the left.
    Landscape,
    /// Upside down.
    ReversePortrait,
    /// Turned a quarter to the right.
    ReverseLandscape,
}

/// Everything that a session needs to start.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionOptions {
    /// Platform folder made by `bareapk-image`.
    pub image: PathBuf,
    /// The APK, followed by its split APKs. An archive (`.apks`, `.xapk`, `.apkm`) is one entry.
    pub apks: Vec<PathBuf>,
    /// Folder for the data of the app. It is made when it does not exist.
    pub profile: PathBuf,
    /// Folder for what sessions make out of the files of apps: unpacked code, libraries, machine code and images. The sessions
    /// of all profiles share it, and each app has a folder of its own in it. Without it, these files lie in the profile.
    #[serde(default)]
    pub made_files: Option<PathBuf>,
    /// The library with Vulkan for apps. Without it, that of the system.
    #[serde(default)]
    pub vulkan: Option<PathBuf>,
    /// The phone that the app sees. Without it, it sees the one of BareAPK.
    #[serde(default)]
    pub device: Option<Box<Phone>>,
    /// The screen.
    #[serde(default)]
    pub display: Display,
    /// Show the bars of a phone: time and battery above, the buttons for back and home below. Without them the app has the
    /// whole screen.
    #[serde(default)]
    pub system_bars: bool,
    /// How the device is held at the start.
    #[serde(default)]
    pub orientation: Orientation,
    /// Light or dark.
    #[serde(default)]
    pub theme: Theme,
    /// Language tag such as `en-US`. The host decides when it is absent.
    #[serde(default)]
    pub locale: Option<String>,
    /// Time zone such as `Europe/Berlin`. The host decides when it is absent.
    #[serde(default)]
    pub time_zone: Option<String>,
    /// Network access.
    #[serde(default)]
    pub network: Network,
    /// Who reaches the servers of the app. [`SessionInfo`](crate::SessionInfo) has their ports.
    #[serde(default)]
    pub open_ports: OpenPorts,
    /// Activity to open instead of the main one, as a full class name.
    #[serde(default)]
    pub activity: Option<String>,
    /// ID of a shortcut to open instead of the main activity. Without such a shortcut the main activity opens.
    #[serde(default)]
    pub shortcut: Option<String>,
    /// Show a window on the host. Without it the session is headless.
    #[serde(default)]
    pub window: bool,
    /// Title of the window. Without it the window has the name of the app.
    #[serde(default)]
    pub title: Option<String>,
    /// Keep the size and density of the screen in a window, and scale its picture. Without it the screen gets the size and
    /// density of the window, so that each pixel of the app is one of the host.
    #[serde(default)]
    pub fixed_screen: bool,
    /// Take the light or dark theme of the host, now and when it changes. This needs a window.
    #[serde(default)]
    pub follow_theme: bool,
    /// Show the notifications of the app as notifications of the host. This needs a window.
    #[serde(default)]
    pub host_notifications: bool,
    /// Draw OpenGL on the processor, also when the computer has a graphics card.
    #[serde(default)]
    pub software_graphics: bool,
    /// Play the sound of the app on the host. When it is absent, a session with a window has sound and a headless one is
    /// silent.
    #[serde(default)]
    pub sound: Option<bool>,
    /// Let the app hear the microphone of the host, when it has the permission for one. Without it the app records silence.
    #[serde(default)]
    pub microphone: bool,
    /// Grant every permission that the app asks for in its manifest.
    #[serde(default = "yes")]
    pub grant_permissions: bool,
    /// Host folder that the app sees as `/sdcard/Computer`.
    #[serde(default)]
    pub shared_folder: Option<PathBuf>,
    /// Note which code asks for memory, for [`Request::Memory`](crate::Request::Memory). It makes the session slower.
    #[serde(default)]
    pub trace_memory: bool,
    /// Port on 127.0.0.1 where `adb` can connect to the device. 0 takes a free one, and [`SessionInfo`](crate::SessionInfo)
    /// has the address. Only the `adb` keys of the current user may connect.
    #[serde(default)]
    pub adb_port: Option<u16>,
    /// The person in front of the app can use the commands of BareAPK, so a text in its window can name one.
    #[serde(default)]
    pub has_commands: bool,
    /// A browser for the web pages of the app when the computer has none of its own.
    #[serde(default)]
    pub browser: Option<PathBuf>,
    /// Folder by which links from the browser of the computer find a session with a window. Without it they do not come back to
    /// the app.
    #[serde(default)]
    pub links: Option<PathBuf>,
    /// When somebody asked for the app, in microseconds since 1970. The time of the first picture counts from it. Without it
    /// the time counts from the first step of the session.
    #[serde(default)]
    pub asked_at: Option<u64>,
}

fn yes() -> bool {
    true
}

impl SessionOptions {
    /// Options with defaults for everything except the three paths.
    pub fn new(image: impl Into<PathBuf>, apk: impl Into<PathBuf>, profile: impl Into<PathBuf>) -> Self {
        Self {
            image: image.into(),
            apks: vec![apk.into()],
            profile: profile.into(),
            made_files: None,
            vulkan: None,
            device: None,
            display: Display::default(),
            system_bars: false,
            orientation: Orientation::default(),
            theme: Theme::default(),
            locale: None,
            time_zone: None,
            network: Network::default(),
            open_ports: OpenPorts::default(),
            activity: None,
            shortcut: None,
            window: false,
            title: None,
            fixed_screen: false,
            follow_theme: false,
            host_notifications: false,
            software_graphics: false,
            sound: None,
            microphone: false,
            grant_permissions: true,
            shared_folder: None,
            trace_memory: false,
            adb_port: None,
            has_commands: false,
            browser: None,
            links: None,
            asked_at: None,
        }
    }
}
