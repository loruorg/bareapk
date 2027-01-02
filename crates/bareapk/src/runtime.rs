use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use bareapk_control::{Failure, FailureKind, Network, OpenPorts, Orientation, Phone, SessionOptions, Theme};

use crate::{App, Result, host, package};

/// Where BareAPK keeps its platform folders and profiles, and which program runs the sessions.
#[derive(Clone, Debug)]
pub struct Runtime {
    data: PathBuf,
    image: Option<PathBuf>,
    program: PathBuf,
}

impl Runtime {
    /// Uses the data folder of the current user and the `bareapk` program beside this program or on the `PATH`.
    pub fn open() -> Result<Self> {
        Self::in_folder(usual_folder().ok_or_else(|| {
            Failure::new(FailureKind::NotFound, "this user has no home folder. Use `Runtime::in_folder`.")
        })?)
    }

    /// Uses another data folder.
    pub fn in_folder(data: impl Into<PathBuf>) -> Result<Self> {
        Ok(Self { data: data.into(), image: None, program: find_program() })
    }

    /// Uses another `bareapk` program.
    #[must_use]
    pub fn with_program(mut self, program: impl Into<PathBuf>) -> Self {
        self.program = program.into();
        self
    }

    /// Uses this platform folder in place of an installed one.
    #[must_use]
    pub fn with_image(mut self, image: impl Into<PathBuf>) -> Self {
        self.image = Some(image.into());
        self
    }

    /// The data folder.
    pub fn data_folder(&self) -> &Path {
        &self.data
    }

    /// The platform folder of [`with_image`](Self::with_image).
    pub(crate) fn given_image(&self) -> Option<&Path> {
        self.image.as_deref()
    }

    /// The program that runs the sessions.
    pub fn program(&self) -> &Path {
        &self.program
    }

    /// Folder for what sessions make out of the files of apps.
    fn made_files(&self) -> PathBuf {
        self.data.join("apps")
    }

    /// Removes what sessions have made out of an APK: unpacked code, machine code and images. The next start makes them again. Call it
    /// when the user removes the app. The file itself can be gone already, and the profiles stay.
    ///
    /// Returns whether there was something. Fails while the app runs.
    pub fn forget(&self, apk: impl AsRef<Path>) -> Result<bool> {
        bareapk_framework::forget(&self.made_files(), apk.as_ref())
    }

    /// Folder that holds one platform folder for each installed Android version.
    pub fn platforms_folder(&self) -> PathBuf {
        self.data.join("platforms")
    }

    /// The platform folder: the given one, or the newest installed one.
    pub fn image(&self) -> Result<PathBuf> {
        if let Some(image) = &self.image {
            return Ok(image.clone());
        }
        let newest = self.platforms().into_iter().next();
        newest.map(|platform| platform.folder).ok_or_else(|| {
            Failure::new(
                FailureKind::SetupNeeded,
                "the Android platform files are not installed. Run `bareapk setup` once to get them.",
            )
        })
    }

    /// Prepares an app. The path is an APK or an archive with split APKs (`.apks`, `.xapk`, `.apkm`).
    pub fn app(&self, apk: impl Into<PathBuf>) -> AppBuilder {
        AppBuilder {
            runtime: self.clone(),
            options: SessionOptions::new("", apk, ""),
            profile: Profile::Named("default".into()),
            beside: Vec::new(),
        }
    }
}

/// The data folder of the current user.
pub(crate) fn usual_folder() -> Option<PathBuf> {
    Some(directories::ProjectDirs::from("", "", "bareapk")?.data_local_dir().to_owned())
}

/// The program beside the current one, else the name, which the system looks up on the `PATH`.
fn find_program() -> PathBuf {
    let name = format!("bareapk{}", std::env::consts::EXE_SUFFIX);
    let beside = std::env::current_exe().ok().and_then(|current| Some(current.parent()?.join(&name)));
    beside.filter(|path| path.is_file()).unwrap_or_else(|| name.into())
}

#[derive(Clone, Debug)]
enum Profile {
    Named(String),
    Folder(PathBuf),
}

/// An app that is about to start.
#[derive(Clone, Debug)]
pub struct AppBuilder {
    runtime: Runtime,
    options: SessionOptions,
    profile: Profile,
    /// What was said beside `device`, by the names of the options.
    beside: Vec<&'static str>,
}

/// Options that say the same as a field of `device`.
const TWICE: [(&str, &str); 5] = [
    ("width", "screen.width"),
    ("height", "screen.height"),
    ("density", "screen.density"),
    ("locale", "region.locale"),
    ("time_zone", "region.time_zone"),
];

impl AppBuilder {
    /// Adds a split APK of the same app.
    #[must_use]
    pub fn split(mut self, apk: impl Into<PathBuf>) -> Self {
        self.options.apks.push(apk.into());
        self
    }

    /// Name of the profile. Each profile of an app has its own data. The default is `default`.
    #[must_use]
    pub fn profile(mut self, name: impl Into<String>) -> Self {
        self.profile = Profile::Named(name.into());
        self
    }

    /// Keeps the data of the app in this folder.
    #[must_use]
    pub fn profile_folder(mut self, folder: impl Into<PathBuf>) -> Self {
        self.profile = Profile::Folder(folder.into());
        self
    }

    /// Size of the screen in pixels and its density in dots per inch.
    #[must_use]
    pub fn screen(self, width: u32, height: u32, density: u32) -> Self {
        self.size(Some(width), Some(height), Some(density))
    }

    /// Some parts of the screen: width and height in pixels, and the density in dots per inch. The others stay as they are.
    #[must_use]
    pub fn size(mut self, width: Option<u32>, height: Option<u32>, density: Option<u32>) -> Self {
        let display = &mut self.options.display;
        for (name, place, value) in [
            ("width", &mut display.width, width),
            ("height", &mut display.height, height),
            ("density", &mut display.density, density),
        ] {
            if let Some(value) = value {
                *place = value;
                self.beside.push(name);
            }
        }
        self
    }

    /// The phone that the app sees. Without it, the app sees the one of BareAPK.
    ///
    /// The size of the screen, the language and the time zone can be here or in [`screen`](Self::screen), [`locale`](Self::locale) and
    /// [`time_zone`](Self::time_zone), and not in both.
    #[must_use]
    pub fn device(mut self, phone: Phone) -> Self {
        self.options.device = Some(Box::new(phone));
        self
    }

    /// Frames per second at most.
    #[must_use]
    pub fn refresh_rate(mut self, rate: f32) -> Self {
        self.options.display.refresh_rate = rate;
        self
    }

    /// Shows the bars of a phone: time and battery above, the buttons for back and home below. Without them, which is the
    /// default, the app has the whole screen.
    #[must_use]
    pub fn system_bars(mut self, show: bool) -> Self {
        self.options.system_bars = show;
        self
    }

    /// How the device is held.
    #[must_use]
    pub fn orientation(mut self, orientation: Orientation) -> Self {
        self.options.orientation = orientation;
        self
    }

    /// Light or dark theme.
    #[must_use]
    pub fn theme(mut self, theme: Theme) -> Self {
        self.options.theme = theme;
        self
    }

    /// Language, for example `de-DE`.
    #[must_use]
    pub fn locale(mut self, locale: impl Into<String>) -> Self {
        self.options.locale = Some(locale.into());
        self.beside.push("locale");
        self
    }

    /// Time zone, for example `Europe/Berlin`.
    #[must_use]
    pub fn time_zone(mut self, zone: impl Into<String>) -> Self {
        self.options.time_zone = Some(zone.into());
        self.beside.push("time_zone");
        self
    }

    /// Network access.
    #[must_use]
    pub fn network(mut self, network: Network) -> Self {
        self.options.network = network;
        self
    }

    /// Says who reaches the servers of the app: without this, the programs on this computer. [`App::info`] has their ports.
    #[must_use]
    pub fn open_ports(mut self, who: OpenPorts) -> Self {
        self.options.open_ports = who;
        self
    }

    /// Opens this activity in place of the main one.
    #[must_use]
    pub fn activity(mut self, name: impl Into<String>) -> Self {
        self.options.activity = Some(name.into());
        self
    }

    /// Opens a shortcut of the app instead of its main activity.
    #[must_use]
    pub fn shortcut(mut self, id: impl Into<String>) -> Self {
        self.options.shortcut = Some(id.into());
        self
    }

    /// Shows the app in a window of the host. Without this it is headless.
    #[must_use]
    pub fn window(mut self, window: bool) -> Self {
        self.options.window = window;
        self
    }

    /// Plays the sound of the app on the host, or keeps it silent. Without this, an app in a window has sound and a headless one
    /// has none. The time of a sound runs in both cases.
    #[must_use]
    pub fn sound(mut self, sound: bool) -> Self {
        self.options.sound = Some(sound);
        self
    }

    /// Lets the app hear the microphone of the host, when it has the permission for one. Without this it records silence.
    #[must_use]
    pub fn microphone(mut self, microphone: bool) -> Self {
        self.options.microphone = microphone;
        self
    }

    /// Title of the window in place of the name of the app, for example to tell two copies of one app apart. Task bars on Linux
    /// and Windows show it too.
    #[must_use]
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.options.title = Some(title.into());
        self
    }

    /// Keeps the size and density of the screen in a window and scales the picture. Without this the screen follows the
    /// window, so that each pixel of the app is one of the host.
    #[must_use]
    pub fn fixed_screen(mut self, fixed: bool) -> Self {
        self.options.fixed_screen = fixed;
        self
    }

    /// Shows the notifications of the app as notifications of the host. This needs a window.
    #[must_use]
    pub fn host_notifications(mut self, show: bool) -> Self {
        self.options.host_notifications = show;
        self
    }

    /// Changes between light and dark together with the host. This needs a window.
    #[must_use]
    pub fn follow_theme(mut self, follow: bool) -> Self {
        self.options.follow_theme = follow;
        self
    }

    /// Draws OpenGL on the processor, also when the computer has a graphics card. Many apps at once can be faster with it, and
    /// each computer gives the same picture.
    #[must_use]
    pub fn software_graphics(mut self, software: bool) -> Self {
        self.options.software_graphics = software;
        self
    }

    /// Host folder that the app sees as `/sdcard/Computer`.
    #[must_use]
    pub fn shared_folder(mut self, folder: impl Into<PathBuf>) -> Self {
        self.options.shared_folder = Some(folder.into());
        self
    }

    /// Says that the person in front of the app can use the commands of BareAPK. Then a text in its window can name one, such as
    /// the command that gets a browser for web pages.
    #[must_use]
    pub fn commands(mut self, known: bool) -> Self {
        self.options.has_commands = known;
        self
    }

    /// Notes which code asks for memory, so that [`App::memory`] can name it. The app gets slower.
    #[must_use]
    pub fn trace_memory(mut self, trace: bool) -> Self {
        self.options.trace_memory = trace;
        self
    }

    /// Lets `adb` connect to the device on this port of 127.0.0.1. 0 takes a free one, and [`App::info`] has the address.
    /// Only the `adb` keys of the current user may connect.
    #[must_use]
    pub fn adb(mut self, port: u16) -> Self {
        self.options.adb_port = Some(port);
        self
    }

    /// The options that [`start`](Self::start) uses.
    pub fn options(&self) -> Result<SessionOptions> {
        let mut options = self.options.clone();
        if let Some(phone) = &options.device {
            let fields = phone.fields()?;
            let is_twice = |(beside, inside): &&(&str, &str)| {
                self.beside.contains(beside) && fields.iter().any(|field| field == inside)
            };
            if let Some((beside, inside)) = TWICE.iter().find(is_twice) {
                let text =
                    format!("`{beside}` and device.{inside} say the same thing. Give only one of them.");
                return Err(Failure::new(FailureKind::InvalidRequest, text));
            }
        }
        options.take_screen();
        options.image = self.runtime.image()?;
        options.apks = options.apks.iter().map(|apk| absolute(apk)).collect::<Result<_>>()?;
        options.made_files = Some(self.runtime.made_files());
        options.vulkan = self.runtime.vulkan();
        let data = std::path::absolute(&self.runtime.data).unwrap_or_else(|_| self.runtime.data.clone());
        options.links = Some(crate::links::folder(&data));
        options.browser = options.browser.or_else(|| self.runtime.spare_browser());
        options.locale = options.locale.or_else(host::locale);
        options.time_zone = options.time_zone.or_else(host::time_zone);
        options.profile = match &self.profile {
            Profile::Folder(folder) => folder.clone(),
            Profile::Named(name) => {
                let plain =
                    !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\', ':', '\0']);
                if !plain {
                    let text = format!(
                        "`{name}` cannot be the name of a profile: it is empty, starts with a dot or has a / \\ or :"
                    );
                    return Err(Failure::new(FailureKind::InvalidRequest, text));
                }
                // Two apps with a profile of the same name stay apart. A file that is no app gets no folder: the session
                // refuses it and says why.
                let package = package::name(&options.apks).unwrap_or_else(|_| "unknown".to_owned());
                self.runtime.data.join("profiles").join(package).join(name)
            }
        };
        Ok(options)
    }

    /// Makes the first start of the app as fast as the later ones, for a program that installs an app now and opens it later.
    ///
    /// The first starts leave files for the next ones, which the profiles of an app share. This runs the app up to three times
    /// for some seconds, without a window and a network, in profiles that are gone afterwards. The APK must stay where it is.
    /// On Windows it does nothing yet.
    pub fn prepare(&self) -> Result<()> {
        crate::prepare::run_before_first_start(&self.runtime.program, self.options()?)
    }

    /// Starts the app and returns when it answers requests.
    pub fn start(&self) -> Result<App> {
        let asked = UNIX_EPOCH.elapsed().ok().and_then(|t| u64::try_from(t.as_micros()).ok());
        App::start(&self.runtime.program, SessionOptions { asked_at: asked, ..self.options()? })
    }
}

fn absolute(path: &Path) -> Result<PathBuf> {
    let found = path.is_file().then(|| std::path::absolute(path).ok()).flatten();
    found.ok_or_else(|| Failure::new(FailureKind::NotFound, format!("there is no file `{}`", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_can_start_before_there_is_a_data_folder() {
        let folder = tempfile::tempdir().unwrap();
        let (apk, data) = (folder.path().join("a.apk"), folder.path().join("new"));
        std::fs::write(&apk, "").unwrap();
        let runtime = Runtime::in_folder(&data).unwrap().with_image(folder.path());
        let options = runtime.app(&apk).options().unwrap();
        assert_eq!(options.links, Some(data.join("links")));
    }

    #[test]
    fn nobody_says_the_same_thing_twice() {
        let folder = tempfile::tempdir().unwrap();
        let apk = folder.path().join("a.apk");
        std::fs::write(&apk, "").unwrap();
        let runtime = Runtime::in_folder(folder.path()).unwrap().with_image(folder.path());
        let phone = |json| Phone::read(&json).unwrap();
        let app = || runtime.app(&apk).device(phone(serde_json::json!({ "screen": { "density": 440 } })));
        assert!(app().locale("de-DE").size(Some(1080), Some(2400), None).options().is_ok());
        let refused = app().screen(1080, 2400, 420).options().unwrap_err();
        assert_eq!(
            refused.message,
            "`density` and device.screen.density say the same thing. Give only one of them."
        );
        let app = runtime.app(&apk).device(phone(serde_json::json!({ "region": { "locale": "de-DE" } })));
        assert!(
            app.time_zone("Europe/Berlin")
                .locale("de-DE")
                .options()
                .unwrap_err()
                .message
                .starts_with("`locale`")
        );
    }
}
