//! Other apps on the phone. Each one is an entry: others find it by its name, its version, its icon and the intents that it takes, and
//! nothing of it runs here. Packages that somebody has really installed beside the app are in [`beside`](crate::beside), and one of those
//! takes the place of an entry with its name.

mod describe;
mod file;
mod known;
mod pages;
mod visible;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use bareapk_apk::manifest::{Element, Manifest};
use bareapk_apk::sign::Signature;
use bareapk_apk::write::Signer;
use bareapk_control::phone::{Change, OtherApp};
use bareapk_control::{Failure, FailureKind, LogLevel, Phone};
use bareapk_vm::{Env, Thrown, Vm};
use parking_lot::{Mutex, RwLock};

use super::{Part, features};
use crate::app::{InstalledApp, folder_text};
use crate::beside::is_name;
use crate::natives::os::binder::is_from_shell;
use crate::services::launcher;
use crate::services::package::{news, platform};
use crate::services::telephony::has_modem_in;
use crate::session::{self, Session};
use crate::system;
use known::{KNOWN, Known, User, Usual};
pub(crate) use known::{Role, WEB_VIEW};

pub(super) const APPS: Part =
    Part { works: &["apps"], fill, only_shown, heard, announce, ..Part::new("apps") };

/// The date of each file in a system image, 2009-01-01.
const BUILT: i64 = 1_230_768_000_000;
/// The first user of an app that belongs to the system and has no user of the platform.
const FIRST_OF_SYSTEM: i32 = 10_030;
/// The version of an app of the system that somebody lists without one: that of its Android.
const RELEASE: &str = "14";
const SDK: u32 = 34;

/// What an entry has beside what each installed app has.
pub(crate) struct Listed {
    /// As somebody gave it, with all values that were not there.
    source: OtherApp,
    pub uid: i32,
    pub role: Role,
    pub is_system: bool,
    /// It came with the system and has a newer version now.
    pub is_updated: bool,
    /// Milliseconds since 1970.
    pub updated_at: i64,
    /// All apps see it, whatever their manifest says.
    is_open: bool,
    pub has_platform_key: bool,
    /// The class that opens it, and the name of the user that it shares with others.
    main: Option<&'static str>,
    shared: Option<&'static str>,
    file: OnceLock<Vec<u8>>,
    /// Nobody has given the web view a version, so it has that of the browser that shows its pages.
    follows_browser: bool,
}

impl Listed {
    pub fn installer(&self) -> Option<&str> {
        self.source.installer.as_deref()
    }

    /// Its `AndroidManifest.xml`. It is large for the settings, so only what an app asks for stays in memory.
    fn describe(&self) -> Element {
        let app = &self.source;
        describe::describe(&describe::Facts {
            package: &app.package,
            label: app.name.as_deref().unwrap_or_default(),
            role: self.role,
            main: self.main,
            shared_user: self.shared,
            version_name: app.version_name.as_deref().unwrap_or_default(),
            version_code: app.version_code.unwrap_or_default(),
            target_sdk: app.target_sdk.unwrap_or_default().min(SDK.into()) as i32,
            permissions: app.permissions.as_deref().unwrap_or_default(),
        })
    }

    /// Its APK, which the first who opens it makes.
    fn file(&self, app: &InstalledApp) -> &[u8] {
        let icon = self.source.icon.as_deref().map(Path::new);
        let signs = !self.has_platform_key;
        self.file.get_or_init(|| file::contents(app.package(), &app.label, &self.describe(), icon, signs))
    }
}

type All = Arc<[Arc<InstalledApp>]>;

struct Made {
    phone: Arc<Phone>,
    all: All,
}

/// The entries of a session. They are made when somebody first asks for other apps, and again after a change.
#[derive(Default)]
pub(crate) struct Apps {
    made: RwLock<Option<Made>>,
    /// The users that the phone has given out. An app keeps its one as long as the session lasts.
    users: Mutex<BTreeMap<String, i32>>,
    /// Packages that the system has shown to the app, which sees them from then on.
    shown: Mutex<BTreeSet<String>>,
    /// Keys that somebody has asked for.
    signatures: Mutex<BTreeMap<String, Signature>>,
}

/// If a phone has other apps: one with a name of its own, or one for which somebody has listed some.
pub(crate) fn exist_in(phone: &Phone) -> bool {
    phone.is_named() || phone.apps.is_some()
}

pub(crate) fn exist(session: &Session) -> bool {
    exist_in(&session.device.phone())
}

/// The apps that somebody has listed.
fn given(phone: &Phone) -> impl Iterator<Item = &OtherApp> {
    phone.apps.iter().flatten()
}

/// The package and the class of the keyboard of a phone. None for a device without other apps.
pub(crate) fn keyboard(phone: &Phone) -> Option<(&'static str, &'static str)> {
    let of = |known: &&'static Known| known.role == Role::Keyboard;
    let mut named = given(phone).filter_map(|app| known::known(&app.package)).filter(of);
    let keyboard = exist_in(phone).then(|| named.next().or_else(|| KNOWN.iter().find(of))).flatten()?;
    Some((keyboard.package, keyboard.main))
}

/// If a phone has one of the usual apps of Android without an entry for it.
fn is_usual(known: &Known, phone: &Phone) -> bool {
    let alone = || !given(phone).any(|app| known::known(&app.package).is_some_and(|k| k.role == known.role));
    match known.usual {
        // A device without web pages has no web view.
        Usual::Always => cfg!(feature = "pages") || known.package != WEB_VIEW,
        Usual::Alone => alone(),
        Usual::AloneWithModem => has_modem_in(phone) && alone(),
        Usual::WithModem => has_modem_in(phone),
        Usual::WithBluetooth => super::bluetooth::exists_in(phone),
        Usual::WithNfc => features::plain(phone).contains_key("android.hardware.nfc"),
        Usual::Never => false,
    }
}

/// An entry for each app of a phone, the given ones first. The package of the platform and that of its shell are not among them.
fn entries(phone: &Phone) -> Vec<(OtherApp, Option<&'static Known>)> {
    if !exist_in(phone) {
        return Vec::new();
    }
    let listed = given(phone).filter(|app| app.package != platform::SHELL);
    let mut all: Vec<_> = listed.map(|app| (app.clone(), known::known(&app.package))).collect();
    for known in KNOWN.iter().filter(|known| is_usual(known, phone)) {
        if !all.iter().any(|(app, _)| app.package == known.package) {
            let package = known.package.to_owned();
            all.push((OtherApp { package, ..OtherApp::default() }, Some(known)));
        }
    }
    all
}

/// Puts in what nobody has said about an app.
fn complete(app: &mut OtherApp, known: Option<&Known>, installed_at: i64) {
    let is_system = *app.is_system.get_or_insert(known.is_some_and(|known| !known.folder.is_empty()));
    let name = || known.map_or_else(|| app.package.clone(), |known| known.label.to_owned());
    app.name.get_or_insert_with(name);
    app.version_name.get_or_insert_with(|| if is_system { RELEASE } else { "1.0" }.to_owned());
    app.version_code.get_or_insert(if is_system { SDK.into() } else { 1 });
    let installed_at = if is_system { BUILT } else { installed_at };
    let installed_at = *app.installed_at.get_or_insert(installed_at.max(0) as u64);
    app.updated_at.get_or_insert(installed_at);
    app.target_sdk.get_or_insert(SDK.into());
}

/// The folder of an app of the system that no table names.
fn folder_of(app: &OtherApp) -> String {
    let last = app.package.rsplit('.').next().unwrap_or_default();
    let name: String =
        app.name.as_deref().unwrap_or(last).chars().filter(char::is_ascii_alphanumeric).collect();
    format!("/product/app/{}", if name.is_empty() { last } else { &name })
}

impl Apps {
    /// The entry of a package at this moment.
    fn now(&self, package: &str) -> Option<Arc<InstalledApp>> {
        let made = self.made.read();
        made.as_ref().and_then(|made| made.all.iter().find(|app| app.package() == package).cloned())
    }

    fn user(&self, package: &str, is_system: bool, own: i32) -> i32 {
        let mut users = self.users.lock();
        if let Some(known) = users.get(package) {
            return *known;
        }
        let first = if is_system { FIRST_OF_SYSTEM } else { own + 1 };
        let is_free = |uid: &i32| *uid != own && !users.values().any(|other| other == uid);
        let new = (first..).find(is_free).unwrap_or(first);
        users.insert(package.to_owned(), new);
        new
    }

    fn make(&self, session: &Session, phone: &Phone) -> Vec<Arc<InstalledApp>> {
        let entries = entries(phone);
        let real = entries.into_iter().filter(|(app, _)| session.package(&app.package).is_none());
        real.filter_map(|(app, known)| self.entry(session, app, known)).collect()
    }

    /// None for an app that cannot be described, which [`check`] has refused before.
    fn entry(
        &self,
        session: &Session,
        mut app: OtherApp,
        known: Option<&Known>,
    ) -> Option<Arc<InstalledApp>> {
        let own = session.user() as i32;
        let follows_browser =
            app.package == WEB_VIEW && app.version_name.is_none() && app.version_code.is_none();
        complete(&mut app, known, session.app.installed_at);
        let is_system = app.is_system.unwrap_or_default();
        let (shared, uid) = match known.map(|known| known.user).filter(|_| is_system) {
            Some(User::Shared(name, uid)) => (Some(name), uid),
            _ => (None, self.user(&app.package, is_system, own)),
        };
        if let Some(old) = self.now(&app.package).filter(|old| is_same(old, &app, uid, follows_browser)) {
            return Some(old);
        }
        let user = known.map_or(User::Own, |known| known.user);
        let role = known.map_or_else(
            // A part of Android that no table names has nothing to open.
            || {
                if is_system && app.package.starts_with("com.android.") {
                    Role::Part(&[])
                } else {
                    Role::Other
                }
            },
            |known| known.role,
        );
        let main = match known {
            Some(known) => Some(known.main).filter(|main| !main.is_empty()),
            None => (role == Role::Other).then_some(".MainActivity"),
        };
        let label = app.name.clone().unwrap_or_default();
        let (installed_at, updated_at) =
            (app.installed_at.unwrap_or_default(), app.updated_at.unwrap_or_default());
        let is_updated = is_system && updated_at > installed_at;
        let (dir, name) = if is_system && !is_updated {
            let known = known.map(|known| known.folder).filter(|folder| !folder.is_empty());
            let dir = known.map_or_else(|| folder_of(&app), str::to_owned);
            let name = dir.rsplit('/').next().unwrap_or_default().to_owned();
            (dir, name)
        } else {
            let version = format!("{}/{}", app.package, app.version_code.unwrap_or_default());
            let (first, second) = (folder_text(&app.package), folder_text(&version));
            (format!("/data/app/~~{first}/{}-{second}", app.package), "base".to_owned())
        };
        let listed = Listed {
            uid,
            role,
            is_system,
            is_updated,
            updated_at: updated_at as i64,
            is_open: user != User::Own,
            has_platform_key: matches!(user, User::Platform | User::Shared(..)),
            main,
            shared,
            follows_browser,
            file: OnceLock::new(),
            source: app,
        };
        let manifest = Manifest::from_element(&listed.describe()).ok()?;
        let path = format!("{dir}/{name}.apk");
        Some(Arc::new(InstalledApp::listed(manifest, label, dir, path, installed_at as i64, listed)))
    }

    fn all(&self, session: &Session) -> All {
        let phone = session.device.phone();
        let is_real = |all: &All| all.iter().any(|app| session.package(app.package()).is_some());
        let known = self.made.read().as_ref().map(|made| (made.phone.clone(), made.all.clone()));
        let all: All = match known.filter(|(_, all)| !is_real(all)) {
            Some((old, all)) if Arc::ptr_eq(&old, &phone) => return all,
            Some((old, all)) if is_alike(&old, &phone) => all,
            _ => self.make(session, &phone).into(),
        };
        *self.made.write() = Some(Made { phone, all: all.clone() });
        all
    }
}

/// If two phones have the same apps.
fn is_alike(one: &Phone, other: &Phone) -> bool {
    one.apps == other.apps
        && one.sim == other.sim
        && one.bluetooth == other.bluetooth
        && one.features == other.features
}

fn is_same(old: &InstalledApp, new: &OtherApp, uid: i32, follows: bool) -> bool {
    let is_same = |own: &Listed| own.source == *new && own.uid == uid && own.follows_browser == follows;
    old.listed.as_deref().is_some_and(is_same)
}

/// All entries, for the system itself. None for a session without a phone, or without apps in it.
pub(crate) fn all(session: &Session) -> All {
    if exist(session) { session.state::<Apps>().all(session) } else { All::default() }
}

/// The package of the shell, which each phone has without an entry. The package manager knows it from the platform.
pub(crate) fn shell(session: &Session) -> Option<Arc<InstalledApp>> {
    let app = OtherApp { package: platform::SHELL.to_owned(), ..OtherApp::default() };
    session.state::<Apps>().entry(session, app, known::known(platform::SHELL))
}

/// The files of entries that this runtime has in its tree.
#[derive(Default)]
struct Placed(Mutex<BTreeSet<String>>);

/// Shows the files of the entries to this runtime.
fn place(env: &Env, session: &Session, all: &All) {
    let placed = env.vm().extension::<Placed>();
    let mut placed = placed.0.lock();
    for app in all.iter() {
        let path = &app.apks[0].path;
        if placed.contains(path) {
            continue;
        }
        let apps = session.state::<Apps>();
        let file = file::AppFile { apps, package: app.package().to_owned(), path: path.clone() };
        if let Err(error) = env.vm().os().add_made_file(path, Arc::new(file)) {
            let text = format!("{path} cannot be shown: {}", error.message());
            session.log.write(0, LogLevel::Warn, "BareAPK".into(), text);
        }
        placed.insert(path.clone());
    }
}

/// The entries that the caller sees.
pub(crate) fn seen(env: &Env) -> Vec<Arc<InstalledApp>> {
    let session = session::session(env);
    let all = all(&session);
    if all.is_empty() {
        return Vec::new();
    }
    place(env, &session, &all);
    let sees_all = is_from_shell(env);
    all.iter().filter(|app| sees_all || sees(&session, app)).cloned().collect()
}

/// The entry of a package, if the caller sees it.
pub(crate) fn find(env: &Env, package: &str) -> Option<Arc<InstalledApp>> {
    let session = session::session(env);
    if !exist(&session) || session.package(package).is_some() {
        return None;
    }
    seen(env).into_iter().find(|app| app.package() == package)
}

/// The app of the phone that has a role, whoever sees it.
pub(crate) fn with_role(env: &Env, role: Role) -> Option<Arc<InstalledApp>> {
    let session = session::session(env);
    let all = all(&session);
    place(env, &session, &all);
    all.iter().find(|app| app.listed.as_deref().is_some_and(|listed| listed.role == role)).cloned()
}

/// If an app of the session sees an entry. All of them share a user, and so what they see.
fn sees(session: &Session, app: &InstalledApp) -> bool {
    let Some(listed) = app.listed.as_deref() else { return true };
    session.packages().iter().any(|own| visible::sees(&own.manifest, app, listed))
        || session.state::<Apps>().shown.lock().contains(app.package())
}

/// Lets the app see a package from now on, because the system has given it to the app.
pub(crate) fn show(env: &Env, package: &str) {
    session::session(env).state::<Apps>().shown.lock().insert(package.to_owned());
}

/// Who has signed an entry: the maker of the platform, or a key that its name makes. No key of a real company is here.
pub(crate) fn signature(env: &Env, app: &InstalledApp) -> Option<Signature> {
    let listed = app.listed.as_deref()?;
    if listed.has_platform_key {
        return platform::platform(env)?.signature.clone();
    }
    let apps = session::session(env).state::<Apps>();
    let mut known = apps.signatures.lock();
    Some(
        known
            .entry(app.package().to_owned())
            .or_insert_with(|| Signer::of(app.package()).signature())
            .clone(),
    )
}

/// The version of an entry that follows the browser of this computer, as a name and a number. The first look for it takes time.
pub(crate) fn version_of_browser(session: &Session, app: &InstalledApp) -> Option<(String, i32)> {
    let follows = app.listed.as_deref().is_some_and(|listed| listed.follows_browser);
    follows.then(|| crate::web::package_version(session))
}

fn fill(_: &Arc<Vm>, session: &Session, phone: &mut Phone) {
    let all = all(session);
    if all.is_empty() {
        return;
    }
    let seen = |app: &Arc<InstalledApp>| {
        let mut seen = app.listed.as_deref()?.source.clone();
        if let Some((name, code)) = version_of_browser(session, app) {
            (seen.version_name, seen.version_code) = (Some(name), Some(code as u64));
        }
        Some(seen)
    };
    phone.apps = Some(all.iter().chain(&shell(session)).filter_map(seen).collect());
}

/// Entries that do not reach the app, because a package with their name is really there.
fn only_shown(vm: &Arc<Vm>, phone: &Phone) -> Vec<String> {
    let Some(session) = session::of(vm) else { return Vec::new() };
    let real = given(phone).filter(|app| session.package(&app.package).is_some());
    real.map(|app| format!("apps[\"{}\"]", app.package)).collect()
}

/// What happened to a package.
enum News {
    Added,
    Removed,
    Replaced,
}

/// What a change does to the apps that the app sees.
fn news(env: &Env, change: &Change) -> Vec<(News, Arc<InstalledApp>)> {
    let session = session::session(env);
    let apps = session.state::<Apps>();
    let (before, after) = (apps.make(&session, &change.before), apps.make(&session, &change.phone));
    let find =
        |all: &[Arc<InstalledApp>], package: &str| all.iter().find(|app| app.package() == package).cloned();
    let source = |app: &InstalledApp| app.listed.as_deref().map(|listed| listed.source.clone());
    let gone = before.iter().filter(|app| find(&after, app.package()).is_none());
    let mut all: Vec<_> = gone.map(|app| (News::Removed, app.clone())).collect();
    for app in &after {
        match find(&before, app.package()) {
            None => all.push((News::Added, app.clone())),
            Some(old) if source(&old) != source(app) => all.push((News::Replaced, app.clone())),
            Some(_) => {}
        }
    }
    all.retain(|(_, app)| sees(&session, app));
    all
}

/// Tells the listeners of `LauncherApps` in this process.
fn heard(env: &Env, change: &Change) -> Result<(), Thrown> {
    for (news, app) in news(env, change) {
        let method = match news {
            News::Added => "onPackageAdded",
            News::Removed => "onPackageRemoved",
            News::Replaced => "onPackageChanged",
        };
        launcher::tell(env, method, app.package())?;
    }
    Ok(())
}

fn announce(env: &Env, change: &Change) -> Result<(), Thrown> {
    for (news, app) in news(env, change) {
        let uid = app.listed.as_deref().map_or(0, |listed| listed.uid);
        match news {
            News::Added => news::added(env, app.package(), uid, false)?,
            News::Removed => news::removed(env, app.package(), uid)?,
            News::Replaced => news::added(env, app.package(), uid, true)?,
        }
    }
    Ok(())
}

/// What is wrong in the list. The checks of the schema come before.
pub(super) fn check(phone: &Phone) -> Result<(), Failure> {
    let refuse = |n: usize, field: &str, what: &str| {
        let text = format!("device.apps[{n}]{field} {what}");
        Err(Failure::new(FailureKind::InvalidRequest, text))
    };
    for (n, app) in given(phone).enumerate() {
        let package = &app.package;
        if package == system::PACKAGE {
            return refuse(n, ".package", "is android, the platform itself, which each phone has.");
        }
        if !is_name(package) || !package.contains('.') {
            return refuse(
                n,
                ".package",
                &format!("is {package:?}. It must be the name of a package, such as com.example.app."),
            );
        }
        if let Some(first) = given(phone).take(n).position(|other| other.package == *package) {
            return refuse(n, ".package", &format!("is {package}, which device.apps[{first}] is already."));
        }
        if let (Some(installed), Some(updated)) = (app.installed_at, app.updated_at)
            && updated < installed
        {
            return refuse(
                n,
                ".updated_at",
                &format!("is {updated}, which is before installed_at ({installed})."),
            );
        }
        if let Some(icon) = &app.icon
            && let Err(error) = file::picture(&PathBuf::from(icon))
        {
            return refuse(n, ".icon", &format!("is {icon:?}, which cannot be used: {error}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn phone(json: serde_json::Value) -> Phone {
        Phone::read(&json).unwrap()
    }

    fn names(phone: &Phone) -> Vec<String> {
        entries(phone).into_iter().map(|(app, _)| app.package).collect()
    }

    #[test]
    fn a_device_without_a_name_has_no_other_apps() {
        assert!(names(&Phone::default()).is_empty());
        assert!(names(&phone(json!({"battery": {"percent": 50}}))).is_empty());
    }

    #[test]
    fn a_phone_has_the_usual_apps_once() {
        let all = names(&phone(json!({"apps": [
            {"package": "com.google.android.inputmethod.latin"}, {"package": "com.android.shell"},
            {"package": "com.android.settings", "version_name": "14.1"}, {"package": "org.example.notes"},
        ]})));
        let has = |name: &str| all.iter().filter(|own| *own == name).count();
        assert_eq!(
            (has("com.android.settings"), has("org.example.notes"), has("com.android.documentsui")),
            (1, 1, 1)
        );
        // The phone has a keyboard already, and the shell is there without an entry.
        assert_eq!((has("com.android.inputmethod.latin"), has("com.android.shell")), (0, 0));
        assert_eq!((has("com.android.camera2"), has("com.android.chrome")), (1, 1));
    }

    #[test]
    fn what_nobody_said_is_that_of_a_phone() {
        let mut app = OtherApp { package: "org.example.notes".into(), ..OtherApp::default() };
        complete(&mut app, None, 5);
        assert_eq!((app.is_system, app.name.as_deref()), (Some(false), Some("org.example.notes")));
        assert_eq!((app.installed_at, app.updated_at, app.target_sdk), (Some(5), Some(5), Some(34)));
        let mut app = OtherApp { package: "com.android.settings".into(), ..OtherApp::default() };
        complete(&mut app, known::known("com.android.settings"), 5);
        assert_eq!(
            (app.is_system, app.name.as_deref(), app.version_code),
            (Some(true), Some("Settings"), Some(34))
        );
        assert_eq!(app.installed_at, Some(BUILT as u64));
    }

    #[test]
    fn a_wrong_list_is_refused_with_its_place() {
        let error = |apps: serde_json::Value| {
            check(&phone(json!({"apps": apps}))).map_err(|failure| failure.message).unwrap_err()
        };
        assert!(error(json!([{"package": "a"}])).starts_with("device.apps[0].package is \"a\""));
        assert!(error(json!([{"package": "android.."}])).contains("apps[0].package"));
        assert!(
            error(json!([{"package": "a.b"}, {"package": "a.b"}]))
                .contains("apps[1].package is a.b, which device.apps[0]")
        );
        assert!(
            error(json!([{"package": "a.b", "installed_at": 5, "updated_at": 4}]))
                .contains("updated_at is 4")
        );
        assert!(error(json!([{"package": "a.b", "icon": "/nowhere.png"}])).contains("apps[0].icon"));
    }
}
