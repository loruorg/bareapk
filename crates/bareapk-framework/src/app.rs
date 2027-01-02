//! The app of a session: its APKs, its description and where a device has its files.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bareapk_apk::bundle::{Bundle, Device as BundleDevice, Part};
use bareapk_apk::crc32_more;
use bareapk_apk::manifest::{Component, ComponentKind, Manifest, attr};
use bareapk_apk::native::{self, AbiChoice};
use bareapk_apk::res::{ApkAssets, AssetManager, Config, Usage};
use bareapk_apk::sign::{self, Signature};
use bareapk_control::{Failure, FailureKind};
use bareapk_os::patiently;
use parking_lot::RwLock;

use crate::image::{Image, Library};
use crate::kept;
use crate::made::{Made, keep};
use crate::permission;
use crate::phone::packages::Listed;
use crate::services::package::Filters;

/// An APK of the app: its name on the device and its file on the host.
pub(crate) struct InstalledApk {
    pub split: Option<String>,
    /// Guest path.
    pub path: String,
    pub file: PathBuf,
}

pub(crate) struct InstalledApp {
    pub manifest: Manifest,
    /// Where the files that sessions make out of the app are.
    pub made: Made,
    /// The base first.
    pub apks: Vec<InstalledApk>,
    /// Guest folder of the APKs.
    pub dir: String,
    /// Processor type of the machine code, when there is some.
    pub abi: Option<String>,
    /// Folder of the host with the libraries that cannot be used inside of the APK.
    pub unpacked: Option<PathBuf>,
    pub signature: Option<Signature>,
    pub label: String,
    /// Libraries of the platform that the app names, with those that they need.
    pub libraries: Vec<Library>,
    /// Permissions that the app has now.
    pub granted: RwLock<BTreeSet<String>>,
    decisions: RwLock<Decisions>,
    /// Components that the app has switched on or off, as `PackageManager.COMPONENT_ENABLED_STATE_*`.
    switches: RwLock<Switches>,
    pub filters: Filters,
    /// Milliseconds since 1970.
    pub installed_at: i64,
    /// What is special about an app that is only an entry in the list of a phone. None for one that runs here.
    pub listed: Option<Box<Listed>>,
    /// The resources that Java code opens next. As long as they are here, it does not read them again.
    _resources: Vec<Arc<ApkAssets>>,
}

/// `PackageManager.COMPONENT_ENABLED_STATE_ENABLED`.
const ENABLED: i32 = 1;
/// File in the profile with the components that the app has switched.
const SWITCHES: &str = "components.json";

/// File in the profile with the permissions that a person decided about.
const DECISIONS: &str = "permissions.json";
/// After this many refusals the app gets no more dialogs.
const MOST_REFUSALS: u32 = 2;

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
struct Decision {
    granted: bool,
    refusals: u32,
    /// `PackageManager.FLAG_PERMISSION_*`, once a tool has set some.
    #[serde(default)]
    flags: Option<i32>,
}

/// `PackageManager.FLAG_PERMISSION_*`: a person has answered, the app may not ask again, and what an app for an old version has
/// with a permission that nobody has looked at, or that came with another one.
const USER_SET: i32 = 1;
const USER_FIXED: i32 = 1 << 1;
const REVOKE_ON_UPGRADE: i32 = 1 << 3;
const REVIEW_REQUIRED: i32 = 1 << 6;
const REVOKE_WHEN_REQUESTED: i32 = 1 << 7;

impl Decision {
    fn answered(&self) -> i32 {
        match self.refusals {
            0 => 0,
            MOST_REFUSALS.. => USER_SET | USER_FIXED,
            _ => USER_SET,
        }
    }
}

/// What a person decided about permissions. It stays so when the app starts the next time.
struct Decisions {
    file: PathBuf,
    answers: BTreeMap<String, Decision>,
}

impl Decisions {
    fn read(profile: &Path) -> Self {
        let file = profile.join(DECISIONS);
        Self { answers: kept::read(&file), file }
    }

    fn save(&self) {
        kept::write(&self.file, &self.answers);
    }
}

/// Components that the app has switched. They stay so when it starts the next time.
struct Switches {
    file: PathBuf,
    states: BTreeMap<String, i32>,
}

impl Switches {
    fn read(profile: &Path) -> Self {
        let file = profile.join(SWITCHES);
        Self { states: kept::read(&file), file }
    }
}

fn refused(error: impl std::fmt::Display) -> Failure {
    Failure::new(FailureKind::InvalidRequest, format!("the app cannot be installed: {error}"))
}

/// The app is good, but not for this device.
fn unfit(error: impl std::fmt::Display) -> Failure {
    Failure { kind: FailureKind::Unsupported, ..refused(error) }
}

/// Text for the folder names that the installer of a device chooses at random. It is always the same for one app.
pub(crate) fn folder_text(seed: &str) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut state = 0xcbf2_9ce4_8422_2325_u64;
    let mut next = |salt: u64| {
        for byte in seed.bytes().chain(salt.to_le_bytes()) {
            state = (state ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
        char::from(LETTERS[(state >> 58) as usize])
    };
    let text: String = (0..22).map(&mut next).collect();
    text + "=="
}

/// The parts of an app for this device. That is all that the kernel of the session needs, so the runtime can start while the
/// rest of the app is read.
pub(crate) struct Chosen {
    parts: Vec<Part>,
    /// The files that the parts are in.
    files: Vec<PathBuf>,
    pub package: String,
    pub apks: Vec<InstalledApk>,
    pub dir: String,
    pub abi: Option<String>,
}

impl Chosen {
    /// Opens the files of an app and chooses the parts for this device. Parts of an archive go into the folder `made`.
    pub fn open(files: &[PathBuf], made: &Path, image: &Image, config: &Config) -> Result<Self, Failure> {
        let bundle = Bundle::open(files).map_err(refused)?;
        Self::choose(bundle, files.to_vec(), made, image, config)
    }

    /// The same for files that belong to somebody else. A build tool writes the app again while the one before runs, and a program
    /// ends when a file that it has mapped gets shorter. So such an app runs from copies.
    pub fn open_foreign(
        files: &[PathBuf],
        made: &Path,
        image: &Image,
        config: &Config,
    ) -> Result<Self, Failure> {
        let bundle = Bundle::open(files).map_err(refused)?;
        if !bundle.is_debuggable() {
            return Self::choose(bundle, files.to_vec(), made, image, config);
        }
        drop(bundle);
        Self::open(&keep(files, made).map_err(no_room(made))?, made, image, config)
    }

    fn choose(
        bundle: Bundle,
        files: Vec<PathBuf>,
        made: &Path,
        image: &Image,
        config: &Config,
    ) -> Result<Self, Failure> {
        let mut abis: Vec<&str> = image.abis.iter().map(String::as_str).collect();
        // The libraries for old 32-bit Arm processors run on newer ones.
        if abis.contains(&"armeabi-v7a") {
            abis.push("armeabi");
        }
        // All languages are installed, so the language can change while the app runs.
        let device =
            BundleDevice { abis: &abis, density: config.density, languages: &[], sdk: image.api as i32 };
        let parts = bundle.choose(&device).map_err(unfit)?;
        let abi = match native::choose_abi(parts.iter().map(|p| &p.archive), &abis) {
            AbiChoice::Any => None,
            AbiChoice::Use(abi) => Some(abi),
            AbiChoice::Nothing(has)
                if image.of_phone.as_ref().is_some_and(|own| !own.iter().any(|abi| has.contains(abi))) =>
            {
                let own = image.of_phone.as_ref().map(|own| own.join(", ")).unwrap_or_default();
                let text = format!(
                    "it has machine code for {}, and device.processor.abis has {own}",
                    has.join(", ")
                );
                return Err(Failure { kind: FailureKind::MissingAbi, ..refused(text) });
            }
            AbiChoice::Nothing(mut has) => {
                if let Some(own) = &image.of_phone {
                    has.retain(|abi| own.contains(abi));
                }
                let text = format!(
                    "it has machine code for {}, and this device runs {}",
                    has.join(", "),
                    abis.join(", ")
                );
                return Err(match crate::code::can_be_added(&has) {
                    Some(abi) => Failure::missing_abi(
                        abi,
                        format!(
                            "{}. Add the libraries for it with `bareapk setup --abi {abi}`",
                            refused(text)
                        ),
                    ),
                    None => unfit(text),
                });
            }
        };
        let (package, version) = (parts[0].package.clone(), parts[0].version_code as u32);
        let dir = format!(
            "/data/app/~~{}/{package}-{}",
            folder_text(&package),
            folder_text(&format!("{package}/{version}"))
        );
        let apks = place(&parts, &files, made, &dir)?;
        Ok(Self { parts, files, package, apks, dir, abi })
    }
}

impl InstalledApp {
    /// Reads and checks an app.
    pub fn install(
        chosen: Chosen,
        profile: &Path,
        made: Made,
        image: &Image,
        config: &Config,
        grant_all: bool,
    ) -> Result<Self, Failure> {
        let Chosen { parts, files, apks, dir, abi, .. } = chosen;
        let mut assets = AssetManager::new();
        let framework = ApkAssets::open(
            image.path("framework-res.apk"),
            None,
            Usage { system: true, ..Usage::default() },
        );
        let mut all = vec![Arc::new(framework.map_err(refused)?)];
        for part in &parts {
            let apk = match own_file(part, &files) {
                Some(file) => ApkAssets::open(file, None, Usage::default()),
                None => ApkAssets::from_archive(part.archive.clone(), None, Usage::default()),
            };
            all.push(Arc::new(apk.map_err(refused)?));
        }
        let resources = all.clone();
        assets.set_apks(all);
        assets.set_config(*config);
        let mut manifest = Manifest::read(&mut assets, 1).map_err(refused)?;
        for cookie in 2..=parts.len() {
            manifest.add_split(Manifest::read(&mut assets, cookie as u32).map_err(refused)?);
        }
        manifest.permissions =
            permission::of_device(&manifest, image.api as i32, |name| image.features.contains_key(name));
        let label = manifest.application.attributes.text(attr::LABEL);
        // An APK without a signature runs too: developers try their builds here. It has no certificates then.
        let signature = sign::signers(&parts[0].archive, image.api).ok();

        let extract = manifest.application.extract_native_libs.unwrap_or(true);
        let unpacked = match &abi {
            Some(abi) => unpack(&parts, abi, extract, &made.path)?,
            None => None,
        };
        let libraries = libraries(&manifest, image)?;
        let granted = manifest.permissions.iter().map(|p| p.name.clone());
        // Before Android 6 nobody was asked while an app ran.
        let grant_all = grant_all || manifest.target_sdk < 23;
        let mut granted: BTreeSet<String> =
            granted.filter(|name| permission::is_given(name, grant_all)).collect();
        let decisions = Decisions::read(profile);
        // A new version of the app may no longer ask for something.
        let asks = |name: &str| manifest.permissions.iter().any(|asked| asked.name == name);
        for (name, decision) in decisions.answers.iter().filter(|(name, _)| asks(name)) {
            if decision.granted {
                granted.insert(name.clone());
                // A new version of the app can ask for less in one name, and then it gets what came with that before.
                let brought = permission::brought_by(name, manifest.target_sdk);
                granted.extend(brought.into_iter().filter(|new| !decisions.answers.contains_key(new)));
            } else {
                granted.remove(name);
            }
        }
        let installed_at = std::fs::metadata(&files[0]).and_then(|m| m.modified()).ok();
        let installed_at = installed_at.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
        Ok(Self {
            label: label.unwrap_or_else(|| manifest.package.clone()),
            manifest,
            made,
            apks,
            dir,
            abi,
            unpacked,
            signature,
            libraries,
            granted: RwLock::new(granted),
            decisions: RwLock::new(decisions),
            switches: RwLock::new(Switches::read(profile)),
            filters: Filters::default(),
            installed_at: installed_at.map_or(0, |t| t.as_millis() as i64),
            listed: None,
            _resources: resources,
        })
    }

    /// An app of the phone that is only an entry. It has every permission that it asks for.
    pub fn listed(
        manifest: Manifest,
        label: String,
        dir: String,
        path: String,
        installed_at: i64,
        listed: Listed,
    ) -> Self {
        Self {
            granted: RwLock::new(manifest.permissions.iter().map(|p| p.name.clone()).collect()),
            manifest,
            made: Made::in_profile(Path::new("")),
            apks: vec![InstalledApk { split: None, path, file: PathBuf::new() }],
            dir,
            abi: None,
            unpacked: None,
            signature: None,
            label,
            libraries: Vec::new(),
            decisions: RwLock::new(Decisions { file: PathBuf::new(), answers: BTreeMap::new() }),
            switches: RwLock::new(Switches { file: PathBuf::new(), states: BTreeMap::new() }),
            filters: Filters::default(),
            installed_at,
            listed: Some(Box::new(listed)),
            _resources: Vec::new(),
        }
    }

    pub fn package(&self) -> &str {
        &self.manifest.package
    }

    /// Guest folder for unpacked libraries. An app can ask for it when it has none.
    pub fn library_dir(&self) -> String {
        let folder = match self.abi.as_deref() {
            Some("arm64-v8a") | None => "arm64",
            Some("armeabi-v7a" | "armeabi") => "arm",
            Some(other) => other,
        };
        format!("{}/lib/{folder}", self.dir)
    }

    pub fn data_dir(&self) -> String {
        format!("/data/user/0/{}", self.manifest.package)
    }

    pub fn component(&self, kind: ComponentKind, name: &str) -> Option<&Component> {
        let list = match kind {
            ComponentKind::Activity => &self.manifest.activities,
            ComponentKind::Service => &self.manifest.services,
            ComponentKind::Receiver => &self.manifest.receivers,
            ComponentKind::Provider => &self.manifest.providers,
        };
        list.iter().find(|c| c.name == name)
    }

    /// A class name of the manifest or of a request, which can begin with a dot for the package.
    pub fn full_name(&self, name: &str) -> String {
        if name.starts_with('.') { format!("{}{name}", self.package()) } else { name.to_owned() }
    }

    /// The state that the app gave a component, or 0 for the one of the manifest.
    pub fn switch(&self, class: &str) -> i32 {
        self.switches.read().states.get(class).copied().unwrap_or(0)
    }

    pub fn is_enabled(&self, component: &Component) -> bool {
        match self.switch(&component.name) {
            0 => component.enabled,
            state => state == ENABLED,
        }
    }

    /// Switches a component. It stays so when the app starts the next time.
    pub fn set_switch(&self, class: String, state: i32) {
        let mut all = self.switches.write();
        if state == 0 {
            all.states.remove(&class);
        } else {
            all.states.insert(class, state);
        }
        kept::write(&all.file, &all.states);
    }

    /// If the app sees the shared storage as it was before Android 10.
    pub fn has_old_storage(&self) -> bool {
        let (m, wish) = (&self.manifest, attr::REQUEST_LEGACY_EXTERNAL_STORAGE);
        m.target_sdk < 29 || m.target_sdk < 30 && m.application.attributes.bool(wish).unwrap_or(false)
    }

    pub fn has_permission(&self, name: &str) -> bool {
        self.granted.read().contains(name)
    }

    pub fn set_permission(&self, name: String, granted: bool) {
        {
            let mut all = self.granted.write();
            if granted {
                all.insert(name.clone());
            } else {
                all.remove(&name);
            }
        }
        let mut decisions = self.decisions.write();
        // A person who switches it may be asked again.
        let flags = decisions.answers.get(&name).and_then(|old| old.flags);
        decisions.answers.insert(name, Decision { granted, refusals: 0, flags });
        decisions.save();
    }

    /// Forgets what a person decided, as with the data of the app. It has to ask again.
    pub fn forget_permissions(&self) {
        let mut decisions = self.decisions.write();
        decisions.answers.clear();
        decisions.save();
        self.granted.write().retain(|name| !permission::is_dangerous(name) || self.manifest.target_sdk < 23);
    }

    /// `PackageManager.FLAG_PERMISSION_*` of a permission.
    pub fn permission_flags(&self, name: &str) -> i32 {
        let known = self.decisions.read().answers.get(name).copied();
        let answered = known.map_or(0, |d| d.answered());
        if let Some(flags) = known.and_then(|d| d.flags) {
            return flags | answered;
        }
        let asks = self.manifest.permissions.iter().find(|p| p.name == name);
        let Some(asks) = asks.filter(|_| permission::is_dangerous(name)) else { return answered };
        let old = if self.manifest.target_sdk < 23 { REVOKE_ON_UPGRADE | REVIEW_REQUIRED } else { 0 };
        answered | old | if asks.implied { REVOKE_WHEN_REQUESTED } else { 0 }
    }

    /// Changes those flags of a permission that are in `mask`.
    pub fn set_permission_flags(&self, name: &str, mask: i32, values: i32) {
        let flags = Some(self.permission_flags(name) & !mask | values & mask);
        let granted = self.has_permission(name);
        let mut decisions = self.decisions.write();
        // The flags say it all from now on.
        decisions.answers.insert(name.to_owned(), Decision { granted, refusals: 0, flags });
        decisions.save();
    }

    /// Keeps what a person answered when the app asked. The answer counts for the permissions that come with this one too.
    pub fn decide(&self, name: &str, granted: bool) {
        let refusals = self.decisions.read().answers.get(name).map_or(0, |d| d.refusals);
        self.set_permission(name.to_owned(), granted);
        if granted {
            let brought = permission::brought_by(name, self.manifest.target_sdk);
            brought.into_iter().for_each(|name| self.set_permission(name, true));
        }
        if !granted {
            let mut decisions = self.decisions.write();
            if let Some(decision) = decisions.answers.get_mut(name) {
                decision.refusals = refusals + 1;
            }
            decisions.save();
        }
    }

    /// If a person said no so often that the app cannot ask any more.
    pub fn is_refused(&self, name: &str) -> bool {
        self.permission_flags(name) & USER_FIXED != 0
    }

    /// If the app should explain why it needs a permission: after the first refusal.
    pub fn may_explain(&self, name: &str) -> bool {
        self.permission_flags(name) & (USER_SET | USER_FIXED) == USER_SET && !self.has_permission(name)
    }
}

fn no_room(folder: &Path) -> impl Fn(std::io::Error) -> Failure {
    let folder = folder.display().to_string();
    move |error| {
        Failure::new(FailureKind::Internal, format!("cannot write files of the app to {folder}: {error}"))
    }
}

/// Unpacks libraries as the installer of a device does: all of them if the app wants that, else those that cannot be mapped
/// from the APK. The name of the folder has a sum over the libraries, so a new version of the app gets a new folder. Another
/// session of the app can do the same at this moment.
fn unpack(parts: &[Part], abi: &str, all: bool, made: &Path) -> Result<Option<PathBuf>, Failure> {
    let mut wanted = Vec::new();
    let mut sum = crc32_more(0, abi.as_bytes());
    for part in parts {
        for library in native::libraries(&part.archive, abi) {
            if all || !part.archive.is_mappable(&library.entry, 4096).map_err(refused)? {
                sum = crc32_more(sum, library.name.as_bytes());
                sum = crc32_more(sum, &library.entry.crc32.to_le_bytes());
                wanted.push((&part.archive, library));
            }
        }
    }
    if wanted.is_empty() {
        return Ok(None);
    }
    let fail = no_room(made);
    let folder = made.join("lib");
    let done = folder.join(format!("{abi}-{sum:08x}"));
    if done.is_dir() {
        return Ok(Some(done));
    }
    // Only a complete folder gets the name that the next start looks for.
    let partial = folder.join(format!("{PARTIAL}{}", bareapk_mem::process_id()));
    remove_others(&folder, &format!("{abi}-"), &done);
    std::fs::create_dir_all(&partial).map_err(&fail)?;
    for (archive, library) in wanted {
        let content = archive.read(&library.entry).map_err(refused)?;
        std::fs::write(partial.join(library.name), &content).map_err(&fail)?;
    }
    // Another session can have been faster.
    let named = patiently(|| {
        std::fs::rename(&partial, &done).or_else(|e| if done.is_dir() { Ok(()) } else { Err(e) })
    });
    // It is gone when it got its name.
    let _ = std::fs::remove_dir_all(&partial);
    named.map_err(fail)?;
    Ok(Some(done))
}

/// The start of the name of a folder that is not complete.
const PARTIAL: &str = "partial-";

/// Removes the libraries of versions before this one, and what a session has left that did not come to its end.
fn remove_others(folder: &Path, start: &str, wanted: &Path) {
    const LONG: Duration = Duration::from_secs(60 * 60);
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    for old in entries.filter(|e| e.path() != wanted) {
        let age = old.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        let is_old = age.is_some_and(|age| age > LONG);
        if old.file_name().to_str().is_some_and(|n| n.starts_with(start) || n.starts_with(PARTIAL) && is_old)
        {
            // It costs only space until the next version comes.
            let _ = std::fs::remove_dir_all(old.path());
        }
    }
}

/// The file of a part that does not lie in an archive.
fn own_file<'a>(part: &Part, files: &'a [PathBuf]) -> Option<&'a PathBuf> {
    files.iter().find(|f| f.file_name().is_some_and(|n| n.to_string_lossy() == part.file))
}

/// Puts parts that lie in an archive into the folder `made`, because the device needs a file for each.
fn place(parts: &[Part], files: &[PathBuf], made: &Path, dir: &str) -> Result<Vec<InstalledApk>, Failure> {
    let fail = no_room(made);
    let mut out = Vec::new();
    for part in parts {
        let name = part.installed_name();
        let file = match own_file(part, files) {
            Some(file) => file.clone(),
            None => {
                let folder = made.join(part.version_code.to_string());
                let file = folder.join(&name);
                let size = part.archive.data().len() as u64;
                let is_there = || std::fs::metadata(&file).is_ok_and(|m| m.len() == size);
                if !is_there() {
                    std::fs::create_dir_all(&folder).map_err(&fail)?;
                    // Another session can have a file with the right name open, or write it now.
                    let own = folder.join(format!("{name}.{}.new", bareapk_mem::process_id()));
                    std::fs::write(&own, part.archive.data()).map_err(&fail)?;
                    let named = patiently(|| {
                        std::fs::rename(&own, &file).or_else(|e| if is_there() { Ok(()) } else { Err(e) })
                    });
                    // It is gone when it got its name.
                    let _ = std::fs::remove_file(&own);
                    named.map_err(&fail)?;
                }
                file
            }
        };
        out.push(InstalledApk { split: part.split.clone(), path: format!("{dir}/{name}"), file });
    }
    Ok(out)
}

fn libraries(manifest: &Manifest, image: &Image) -> Result<Vec<Library>, Failure> {
    let mut wanted: Vec<(String, bool)> = Vec::new();
    // The platform removed these classes from its boot path. Apps for older platforms still expect them.
    if manifest.target_sdk < 28 {
        wanted.push(("org.apache.http.legacy".into(), false));
    }
    if manifest.target_sdk < 30 {
        wanted.push(("android.test.base".into(), false));
    }
    let named = manifest.application.libraries.iter().filter(|l| !l.native);
    wanted.extend(named.map(|l| (l.name.clone(), l.required)));
    let mut out: Vec<Library> = Vec::new();
    while let Some((name, required)) = wanted.pop() {
        if out.iter().any(|l| l.name == name) {
            continue;
        }
        match image.libraries.iter().find(|l| l.name == name) {
            Some(library) => {
                wanted.extend(library.dependencies.iter().map(|d| (d.clone(), false)));
                out.push(library.clone());
            }
            None if required => {
                return Err(refused(format!("it needs the library {name}, which this device does not have")));
            }
            None => {}
        }
    }
    out.reverse();
    Ok(out)
}
