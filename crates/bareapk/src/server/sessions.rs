use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
};

use bareapk_control::{Failure, FailureKind, Network, OpenPorts, Phone, SessionInfo, Theme};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{App, AppBuilder, Result, Runtime};

/// What to start.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StartApp {
    /// Path of an APK, or of an archive with split APKs (`.apks`, `.xapk`, `.apkm`).
    apk: PathBuf,
    /// Split APKs of the same app.
    #[serde(default)]
    splits: Vec<PathBuf>,
    /// Name of the profile. Each profile has its own data.
    profile: Option<String>,
    /// The phone that the app sees: model, screen, battery, place, network and more. Without it, the app sees the phone of BareAPK.
    /// `bareapk actions` has all fields under `device`.
    device: Option<Map<String, Value>>,
    /// Width of the screen in pixels. Without it 1080.
    width: Option<u32>,
    /// Height of the screen in pixels. Without it 2400.
    height: Option<u32>,
    /// Dots per inch. Without it 420.
    density: Option<u32>,
    /// Show the bars of a phone: time and battery above, the buttons for back and home below.
    #[serde(default)]
    system_bars: bool,
    /// Language tag such as `de-DE`.
    locale: Option<String>,
    /// Time zone such as `Europe/Berlin`.
    time_zone: Option<String>,
    /// Dark theme.
    #[serde(default)]
    dark: bool,
    /// Proxy for all connections: `http://host:port` or `socks5://user:password@host:port`.
    proxy: Option<String>,
    /// Start without a network.
    #[serde(default)]
    offline: bool,
    /// Who reaches the servers of the app: `off` nobody, `computer` the programs on this computer through 127.0.0.1, `network`
    /// all computers in the network. `open_ports` in the information about the app has their ports.
    #[serde(default)]
    open_ports: Reach,
    /// Activity to open in place of the main one.
    activity: Option<String>,
    /// ID of a shortcut to open instead of the main activity.
    shortcut: Option<String>,
    /// Folder of this computer that the app sees as `/sdcard/Computer`.
    shared_folder: Option<PathBuf>,
    /// Port on 127.0.0.1 where `adb` can connect to the device. 0 takes a free one, and `adb` in the information about the
    /// app has the address.
    adb_port: Option<u16>,
    /// Show a window. Without it the app is headless.
    #[serde(default)]
    window: bool,
    /// Title of the window in place of the name of the app. This needs a window.
    title: Option<String>,
    /// Keep the size and density of the screen in a window, and scale the picture. Without it the screen follows the window.
    #[serde(default)]
    fixed_screen: bool,
    /// Change between light and dark together with this computer. This needs a window.
    #[serde(default)]
    follow_theme: bool,
    /// Show the notifications of the app as notifications of this computer. This needs a window.
    #[serde(default)]
    host_notifications: bool,
    /// Draw OpenGL on the processor, also when the computer has a graphics card.
    #[serde(default)]
    software_graphics: bool,
    /// Play the sound of the app on this computer. Without it, an app in a window has sound and a headless one is silent.
    sound: Option<bool>,
    /// Let the app hear the microphone of this computer. Without it the app records silence.
    #[serde(default)]
    microphone: bool,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Reach {
    Off,
    #[default]
    Computer,
    Network,
}

impl StartApp {
    /// The app with these options, not started.
    pub(super) fn prepare(self, runtime: &Runtime) -> Result<AppBuilder> {
        let mut app = runtime
            .app(self.apk)
            .size(self.width, self.height, self.density)
            .system_bars(self.system_bars)
            .theme(if self.dark { Theme::Dark } else { Theme::Light })
            .window(self.window)
            .fixed_screen(self.fixed_screen)
            .follow_theme(self.follow_theme)
            .host_notifications(self.host_notifications)
            .software_graphics(self.software_graphics)
            .microphone(self.microphone)
            .network(match (self.offline, self.proxy) {
                (true, _) => Network::Off,
                (false, Some(url)) => Network::Proxy { url },
                (false, None) => Network::Host,
            })
            .open_ports(match self.open_ports {
                Reach::Off => OpenPorts::Off,
                Reach::Computer => OpenPorts::Computer,
                Reach::Network => OpenPorts::Network,
            });
        for split in self.splits {
            app = app.split(split);
        }
        if let Some(profile) = self.profile {
            app = app.profile(profile);
        }
        if let Some(locale) = self.locale {
            app = app.locale(locale);
        }
        if let Some(zone) = self.time_zone {
            app = app.time_zone(zone);
        }
        if let Some(activity) = self.activity {
            app = app.activity(activity);
        }
        if let Some(id) = self.shortcut {
            app = app.shortcut(id);
        }
        if let Some(title) = self.title {
            app = app.title(title);
        }
        if let Some(sound) = self.sound {
            app = app.sound(sound);
        }
        if let Some(folder) = self.shared_folder {
            app = app.shared_folder(folder);
        }
        if let Some(port) = self.adb_port {
            app = app.adb(port);
        }
        if let Some(device) = self.device {
            app = app.device(Phone::read(&Value::Object(device))?);
        }
        Ok(app)
    }
}

/// A running app with its number.
#[derive(Clone, Debug, Serialize)]
pub struct Running {
    /// Number of the app, as text.
    pub id: String,
    /// Its state.
    #[serde(flatten)]
    pub info: SessionInfo,
}

/// The apps that a server has started.
#[derive(Debug)]
pub struct Sessions {
    runtime: Runtime,
    state: Arc<Mutex<State>>,
}

#[derive(Debug, Default)]
struct State {
    last: u64,
    /// One that has ended stays here for a moment.
    apps: BTreeMap<u64, App>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Sessions {
    /// No apps yet.
    pub fn new(runtime: Runtime) -> Self {
        Self { runtime, state: Arc::default() }
    }

    /// The runtime of the apps.
    pub(super) fn runtime(&self) -> &Runtime {
        &self.runtime
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// Starts an app. It is forgotten when it ends, also when nobody asks again: its picture needs memory, and its process and
    /// its streams need places in the tables of the system.
    pub fn start(&self, what: StartApp) -> Result<Running> {
        let app = what.prepare(&self.runtime)?.start()?;
        let info = app.info()?;
        let mut state = self.state();
        state.last += 1;
        let id = state.last;
        let end = app.end();
        state.apps.insert(id, app);
        drop(state);
        let state = Arc::clone(&self.state);
        thread::spawn(move || {
            end.wait();
            // Nobody waits long for this lock, because nothing of the app is left to wait for.
            drop(lock(&state).apps.remove(&id));
        });
        Ok(Running { id: id.to_string(), info })
    }

    /// The app with this number.
    pub fn get(&self, id: &str) -> Result<App> {
        let app = id.parse().ok().and_then(|id| self.state().apps.get(&id).cloned());
        let app = app.filter(|app| app.exit_reason().is_none());
        app.ok_or_else(|| Failure::new(FailureKind::NotFound, format!("no running app has the id `{id}`")))
    }

    /// All running apps.
    pub fn list(&self) -> Vec<Running> {
        let apps: Vec<_> = self.state().apps.iter().map(|(id, app)| (*id, app.clone())).collect();
        apps.into_iter()
            .filter_map(|(id, app)| Some(Running { id: id.to_string(), info: app.info().ok()? }))
            .collect()
    }

    /// Ends every app at the same time.
    pub fn stop_all(&self) {
        let apps = std::mem::take(&mut self.state().apps);
        std::thread::scope(|scope| {
            for app in apps.into_values() {
                scope.spawn(move || app.stop());
            }
        });
    }

    /// Ends an app.
    pub fn stop(&self, id: &str) -> Result<()> {
        self.get(id)?.stop()?;
        // The process is gone, but its last words can still be on the way. Nobody finds the app from now on.
        if let Ok(id) = id.parse() {
            self.state().apps.remove(&id);
        }
        Ok(())
    }
}
