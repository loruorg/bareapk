//! Gets the platform files, and says whether they are there. A program with a window of its own shows the events.

use std::{
    fs::{self, File, TryLockError},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use bareapk_control::{Failure, FailureKind};
use bareapk_image::{Abi, Catalog, Event, Http, License, Package};
use serde::Serialize;

use crate::{
    Result, Runtime,
    browser::{BrowserReason, BrowserStatus},
    platform::{DEFAULT_API, Platform, failure},
    prepare, vulkan,
};

/// Google changes the list some times in a year, and a program asks more than once before a setup.
const FRESH: Duration = Duration::from_secs(3600);
/// How long a question about the size of the download can wait for the list.
const SOON: Duration = Duration::from_secs(6);
/// A count that goes on is told so often.
const OFTEN: Duration = Duration::from_millis(100);
/// Between two looks at the lock of another setup.
const PATIENCE: Duration = Duration::from_millis(200);

/// What a setup does now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
#[non_exhaustive]
pub enum SetupEvent {
    /// Another setup on this computer runs. This one goes on after it.
    Waiting,
    /// Bytes of all packages that are here, of all their bytes.
    Download {
        /// Bytes that are here.
        done: u64,
        /// Bytes of all packages.
        total: u64,
    },
    /// The network does not work now. The download goes on where it was.
    Interrupted {
        /// Time until the next try.
        seconds: u64,
    },
    /// Bytes of a package whose checksum was compared.
    Verify {
        /// Compared bytes.
        done: u64,
        /// Bytes of the package.
        total: u64,
    },
    /// The setup reads this part of a package.
    Unpack {
        /// Name of the part.
        name: String,
        /// Its number.
        done: usize,
        /// Number of parts.
        total: usize,
    },
    /// It makes the start image, which lets apps start faster.
    Prepare,
    /// Apps can start.
    Finished {
        /// Why apps start slower than they could, show no web pages, or do not run.
        #[serde(skip_serializing_if = "Option::is_none")]
        warning: Option<String>,
    },
    /// The setup has ended without a result.
    Failed {
        /// Why.
        error: Failure,
    },
}

impl SetupEvent {
    /// Whether it says the same as the one before, or the next step of a count that goes on.
    fn follows_soon(&self, before: Option<&Self>) -> bool {
        match (before, self) {
            (Some(Self::Waiting), Self::Waiting) => true,
            (Some(Self::Interrupted { seconds: before }), Self::Interrupted { seconds }) => before == seconds,
            (Some(Self::Download { .. }), Self::Download { done, total })
            | (Some(Self::Verify { .. }), Self::Verify { done, total }) => done < total,
            _ => false,
        }
    }
}

/// Gets events of a setup. False cancels it.
pub type OnSetup<'a> = &'a mut dyn FnMut(SetupEvent) -> bool;

/// What a setup gets.
#[derive(Clone, Debug, Default)]
pub struct Setup {
    /// Android API level. Without it, that of the installed platform, or [`DEFAULT_API`].
    pub api: Option<u32>,
    /// Also the libraries for this processor type.
    pub abi: Option<Abi>,
    /// Package files that the user has, in place of a download.
    pub packages: Vec<PathBuf>,
    /// Makes the files also when they are there.
    pub again: bool,
    /// Gets no browser for web pages. Without this, a computer that has none gets one.
    pub without_browser: bool,
    /// Also gets the Vulkan of Khronos for games, 5 MB from GitHub. Only a Mac needs it, and other systems get nothing.
    pub vulkan: bool,
}

/// Why a setup is needed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SetupReason {
    /// There are no platform files.
    Missing,
    /// A part of them is gone.
    Incomplete,
    /// They were made for an older BareAPK.
    Outdated,
    /// They have no libraries for the processor type that was asked for.
    MissingAbi,
}

/// Whether apps can start.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct PlatformStatus {
    /// Apps can start.
    pub installed: bool,
    /// Android API level of the files, or of those that a setup would get.
    pub api: u32,
    /// Processor types whose libraries are there.
    pub abis: Vec<Abi>,
    /// Why a setup is needed.
    pub reason: Option<SetupReason>,
    /// The same for people.
    pub message: Option<String>,
    /// Bytes that a setup downloads. `None` when Google's list could not be read.
    pub download_size: Option<u64>,
    /// What a setup in this program does now, or how the last one failed.
    pub setup: Option<SetupEvent>,
    /// The browser that shows the web pages of apps. Other apps need none.
    pub browser: BrowserStatus,
}

/// A setup that runs in this program.
struct Work {
    data: PathBuf,
    is_cancelled: AtomicBool,
    last: Mutex<Option<SetupEvent>>,
}

#[derive(Default)]
struct Works {
    running: Vec<Arc<Work>>,
    /// By data folder.
    failed: Vec<(PathBuf, SetupEvent)>,
}

static WORKS: Mutex<Works> = Mutex::new(Works { running: Vec::new(), failed: Vec::new() });
static CATALOG: Mutex<Option<(Instant, Arc<Catalog>)>> = Mutex::new(None);

fn hold<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn cancelled() -> Failure {
    Failure::new(FailureKind::Ended, "the setup was cancelled")
}

impl Work {
    fn begin(data: &Path) -> Arc<Self> {
        let work =
            Self { data: data.to_owned(), is_cancelled: AtomicBool::new(false), last: Mutex::default() };
        let work = Arc::new(work);
        let mut works = hold(&WORKS);
        works.failed.retain(|(folder, _)| folder != data);
        works.running.push(Arc::clone(&work));
        work
    }

    fn end(self: &Arc<Self>, error: Option<&Failure>) {
        let mut works = hold(&WORKS);
        works.running.retain(|work| !Arc::ptr_eq(work, self));
        // Nobody needs to hear why a cancelled one has ended.
        if let Some(error) = error.filter(|error| error.kind != FailureKind::Ended) {
            works.failed.push((self.data.clone(), SetupEvent::Failed { error: error.clone() }));
        }
    }
}

/// Google's list of packages. It is read once in an hour.
fn catalog() -> Result<Arc<Catalog>> {
    let mut known = hold(&CATALOG);
    if let Some((_, catalog)) = known.as_ref().filter(|(at, _)| at.elapsed() < FRESH) {
        return Ok(Arc::clone(catalog));
    }
    let catalog = Http::new().and_then(|http| Catalog::fetch(&http)).map_err(failure)?;
    let catalog = Arc::new(catalog);
    *known = Some((Instant::now(), Arc::clone(&catalog)));
    Ok(catalog)
}

/// The list, when it comes soon. A window that asks for the size of the download does not wait for a dead network.
fn catalog_soon() -> Option<Arc<Catalog>> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        // Nobody waits any more when it comes late, and the next question finds it.
        let _ = sender.send(catalog().ok());
    });
    receiver.recv_timeout(SOON).ok().flatten()
}

fn package(catalog: &Catalog, api: u32, abi: Abi) -> Result<&Package> {
    catalog.find(abi.package_platform(&api.to_string()), abi).ok_or_else(|| {
        let text = format!("Google has no package for API level {api} with {abi} code");
        Failure::new(FailureKind::NotFound, text)
    })
}

/// What is wrong with a platform folder.
fn flaw(platform: &Platform) -> Option<(SetupReason, String)> {
    let folder = platform.folder.display();
    if platform.info.rules < bareapk_image::RULES {
        let text = format!("the platform files in {folder} are from an older BareAPK");
        return Some((SetupReason::Outdated, text));
    }
    let gone: Vec<&str> = platform
        .info
        .parts
        .iter()
        .map(String::as_str)
        .filter(|part| !platform.folder.join(part).exists())
        .collect();
    (!gone.is_empty()).then(|| {
        let text = format!("the platform files in {folder} are incomplete, without {}", gone.join(", "));
        (SetupReason::Incomplete, text)
    })
}

/// The packages that a setup gets.
#[derive(Debug, PartialEq, Eq)]
struct Plan {
    api: u32,
    /// Makes the platform folder anew.
    whole: bool,
    /// Libraries that are added to it.
    abis: Vec<Abi>,
}

impl Plan {
    fn new(what: &Setup, installed: Option<&Platform>) -> Self {
        let api = what.api.or(installed.map(|platform| platform.info.api)).unwrap_or(DEFAULT_API);
        let usable = installed.filter(|platform| flaw(platform).is_none());
        let there = installed.map_or(&[][..], |platform| platform.info.abis.as_slice());
        let whole = usable.is_none() || what.again && what.abi.is_none();
        let mut abis: Vec<Abi> = there.iter().copied().filter(|_| whole).collect();
        abis.extend(what.abi.filter(|abi| whole || what.again || !there.contains(abi)));
        abis.retain(|abi| !(whole && *abi == Abi::Arm64V8a));
        abis.sort_by_key(|abi| abi.name());
        abis.dedup();
        Self { api, whole, abis }
    }

    fn packages(&self) -> impl Iterator<Item = Abi> {
        self.whole.then_some(Abi::Arm64V8a).into_iter().chain(self.abis.iter().copied())
    }

    fn download_size(&self) -> Option<u64> {
        if self.packages().next().is_none() {
            return Some(0);
        }
        let catalog = catalog_soon()?;
        self.packages().map(|abi| package(&catalog, self.api, abi).ok().map(|package| package.size)).sum()
    }
}

impl Runtime {
    /// The platform that a setup with this API level is about.
    fn installed(&self, api: Option<u32>) -> Option<Platform> {
        self.platforms().into_iter().find(|platform| api.is_none_or(|api| platform.info.api == api))
    }

    /// Whether apps can start, and with an `abi` whether apps for this processor type can.
    ///
    /// When a setup is needed, this can read Google's list for the size of the download.
    pub fn platform_status(&self, abi: Option<Abi>) -> PlatformStatus {
        let given = self.given_platform();
        let installed = given.clone().unwrap_or_else(|| self.installed(None));
        let mut problem = match &installed {
            Some(platform) => flaw(platform),
            None => Some((SetupReason::Missing, "the Android platform files are not installed".to_owned())),
        };
        let abis = installed.as_ref().map_or(Vec::new(), |platform| platform.info.abis.clone());
        if let (None, Some(abi)) = (&problem, abi.filter(|abi| !abis.contains(abi))) {
            let text = format!("the platform files have no libraries for apps with {abi} code");
            problem = Some((SetupReason::MissingAbi, text));
        }
        let plan = Plan::new(&Setup { abi, ..Setup::default() }, installed.as_ref());
        let download_size = match &problem {
            None => Some(0),
            Some(_) if given.is_some() => None,
            Some(_) => plan.download_size(),
        };
        // A setup does nothing for a folder that somebody has given.
        let vulkan = if given.is_some() { 0 } else { self.missing_vulkan() };
        let (reason, message) = problem.unzip();
        PlatformStatus {
            installed: reason.is_none(),
            api: plan.api,
            abis,
            reason,
            message,
            download_size: download_size.map(|size| size + vulkan),
            setup: self.last_setup_event(),
            browser: self.browser_status(),
        }
    }

    fn last_setup_event(&self) -> Option<SetupEvent> {
        let works = hold(&WORKS);
        let own = works.running.iter().filter(|work| work.data == self.data_folder());
        let mut events: Vec<_> = own.filter_map(|work| hold(&work.last).clone()).collect();
        // One that works says more than one that waits for it.
        events.sort_by_key(|event| *event == SetupEvent::Waiting);
        let failed = || works.failed.iter().find(|(folder, _)| folder == self.data_folder());
        events.into_iter().next().or_else(|| failed().map(|(_, event)| event.clone()))
    }

    /// Google's license for the platform files. The user has to accept it before a setup.
    pub fn platform_license(&self) -> Result<License> {
        Ok(package(&*catalog()?, DEFAULT_API, Abi::Arm64V8a)?.license().clone())
    }

    /// Ends the setups of this program for this data folder. The next one goes on with the download. False when there is none.
    pub fn cancel_setup(&self) -> bool {
        let works = hold(&WORKS);
        let own = works.running.iter().filter(|work| work.data == self.data_folder());
        own.map(|work| work.is_cancelled.store(true, Ordering::Relaxed)).count() > 0
    }

    /// Cancels, and waits until the files that are not complete are gone.
    pub(crate) fn end_setups(&self) {
        let start = Instant::now();
        while self.cancel_setup() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Gets what is missing of the platform, and returns when apps can start. The whole platform is a download of about 700 MB,
    /// and takes about 230 MB. The libraries for one more processor type are a download of 300 to 700 MB and take up to 16 MB.
    /// A browser for web pages is a download of about 200 MB and takes about 400 MB. Vulkan for games is one of 5 MB, on a Mac only.
    /// When only one of these two fails, the last event has a warning.
    ///
    /// `accept` gets the license of each package. It returns true when the user has read the text and agrees. When another setup
    /// runs on this computer, this one waits for it.
    pub fn set_up(
        &self,
        what: &Setup,
        accept: &mut dyn FnMut(&License) -> bool,
        on_event: OnSetup,
    ) -> Result<Platform> {
        if let Some(platform) = self.given_platform() {
            let folder =
                platform.map_or("the folder".to_owned(), |platform| platform.folder.display().to_string());
            let text =
                format!("a setup does not change {folder}, because it was given as the platform folder");
            return Err(Failure::new(FailureKind::InvalidRequest, text));
        }
        let work = Work::begin(self.data_folder());
        let mut last = Instant::now();
        let mut report = |event: SetupEvent| {
            let before = hold(&work.last).replace(event.clone());
            let is_wanted = !event.follows_soon(before.as_ref())
                || last.elapsed() >= OFTEN && before != Some(event.clone());
            if is_wanted {
                last = Instant::now();
            }
            (!is_wanted || on_event(event)) && !work.is_cancelled.load(Ordering::Relaxed)
        };
        let result = self.do_set_up(what, accept, &mut report);
        work.end(result.as_ref().err());
        result
    }

    fn do_set_up(
        &self,
        what: &Setup,
        accept: &mut dyn FnMut(&License) -> bool,
        report: OnSetup,
    ) -> Result<Platform> {
        let (_lock, has_waited) = self.lock_setup(report)?;
        self.remove_leftovers();
        let browser = self.browser_status();
        let is_wanted = !what.without_browser
            && matches!(browser.reason, Some(BrowserReason::Missing | BrowserReason::Outdated));
        let browser = is_wanted.then_some(browser.download_size);
        let vulkan = if what.vulkan { self.missing_vulkan() } else { 0 };
        let mut before = 0;
        let installed = self.installed(what.api);
        // The other setup has made the files, so they are new.
        let what = Setup { again: what.again && !has_waited, ..what.clone() };
        let platform = if what.packages.is_empty() {
            let plan = Plan::new(&what, installed.as_ref());
            let later = browser.unwrap_or_default() + vulkan;
            self.follow(&plan, installed, (&mut before, later), accept, report)?
        } else {
            self.install_platform_from(&what.packages, &mut |event| forward(event, 0, 0, report))?
        };
        let mut warnings = Vec::new();
        if let Some(size) = browser {
            if let Err(failure) = self.get_browser(before, before + size + vulkan, accept, report) {
                if failure.kind == FailureKind::Ended {
                    return Err(failure);
                }
                warnings.push(format!("Apps show no web pages: {failure}"));
            }
            before += size;
        }
        // Only some games need it, so all other apps start without it.
        let total = before + vulkan;
        match what.vulkan.then(|| self.install_vulkan(&mut |event| forward(event, before, total, report))) {
            Some(Err(bareapk_image::Error::Cancelled)) => return Err(cancelled()),
            Some(Err(error)) => warnings.push(vulkan::warning(&error)),
            _ => {}
        }
        if !report(SetupEvent::Prepare) {
            return Err(cancelled());
        }
        let made = prepare::after_setup(self.program(), &platform.folder);
        warnings.extend(made.err().map(|failure| failure.message));
        report(SetupEvent::Finished { warning: (!warnings.is_empty()).then(|| warnings.join("\n")) });
        Ok(platform)
    }

    /// Downloads the packages of a plan one after the other, so that only one needs space on the disk. `before` counts their
    /// bytes, and `later` are those that the setup downloads after them.
    fn follow(
        &self,
        plan: &Plan,
        mut installed: Option<Platform>,
        (before, later): (&mut u64, u64),
        accept: &mut dyn FnMut(&License) -> bool,
        report: OnSetup,
    ) -> Result<Platform> {
        let missing = || Failure::new(FailureKind::Internal, "the setup has made no platform");
        if plan.packages().next().is_none() {
            return installed.ok_or_else(missing);
        }
        let catalog = catalog()?;
        let packages: Vec<_> =
            plan.packages().map(|abi| package(&catalog, plan.api, abi)).collect::<Result<_>>()?;
        if !packages.iter().all(|package| accept(package.license())) {
            let text = "Google's license for the platform files is not accepted";
            return Err(Failure::new(FailureKind::InvalidRequest, text));
        }
        let total = later + packages.iter().map(|package| package.size).sum::<u64>();
        for package in packages {
            let folder = self.data_folder().join("downloads");
            let mut progress = |event: Event| forward(event, *before, total, report);
            let http = Http::new().map_err(failure)?;
            let accepted = package.license().accept();
            let file = bareapk_image::download(&http, package, &accepted, &folder, &mut progress)
                .map_err(failure)?;
            let base = installed.take().filter(|_| !(plan.whole && package.abi == Abi::Arm64V8a));
            installed = Some(match base {
                None => self.build(std::slice::from_ref(&file), &mut progress)?,
                Some(Platform { folder, .. }) => {
                    let info = bareapk_image::add_abi(&file, package.abi, &folder, &mut progress)
                        .map_err(failure)?;
                    Platform { folder, info }
                }
            });
            // The package has done its work. A file that stays costs only disk space.
            let _ = fs::remove_file(&file.path);
            let _ = fs::remove_dir(&folder);
            *before += package.size;
        }
        installed.ok_or_else(missing)
    }

    /// The lock of the only setup that may change the data folder, and whether this one had to wait for it.
    fn lock_setup(&self, report: OnSetup) -> Result<(File, bool)> {
        let path = self.data_folder().join("setup.lock");
        let failed = |error: std::io::Error| {
            Failure::new(FailureKind::Internal, format!("cannot use {}: {error}", path.display()))
        };
        fs::create_dir_all(self.data_folder()).map_err(failed)?;
        let file = File::options().create(true).truncate(false).write(true).open(&path).map_err(failed)?;
        let mut has_waited = false;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok((file, has_waited)),
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(error)) => return Err(failed(error)),
            }
            has_waited = true;
            if !report(SetupEvent::Waiting) {
                return Err(cancelled());
            }
            std::thread::sleep(PATIENCE);
        }
    }

    /// Removes what a setup left that had no time to end. The caller has the lock.
    fn remove_leftovers(&self) {
        self.remove_old_browsers("");
        for entry in fs::read_dir(self.platforms_folder()).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let is_ours = name.to_str().is_some_and(|name| {
                name.starts_with("new-") || name.starts_with(".new-") || name.starts_with(".android-")
            });
            if is_ours && let Err(error) = fs::remove_dir_all(entry.path()) {
                eprintln!("cannot remove {}: {error}", entry.path().display());
            }
        }
    }
}

/// Events of the package that is worked on, as those of the whole setup.
pub(crate) fn forward(event: Event, before: u64, all: u64, report: OnSetup) -> bool {
    report(match event {
        Event::Download { done, total } => {
            SetupEvent::Download { done: before + done, total: all.max(before + total) }
        }
        Event::Interrupted { seconds } => SetupEvent::Interrupted { seconds },
        Event::Verify { done, total } => SetupEvent::Verify { done, total },
        Event::Read { name, done, total } => SetupEvent::Unpack { name: name.to_owned(), done, total },
        // The setup says it when all of it is done.
        _ => return true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runtime(folder: &Path) -> Runtime {
        Runtime::in_folder(folder).unwrap().with_program("no-such-program")
    }

    /// A test downloads nothing.
    fn usual() -> Setup {
        Setup { without_browser: true, ..Setup::default() }
    }

    fn install(runtime: &Runtime, api: u32, rules: u32, abis: &str) -> PathBuf {
        let folder = runtime.platforms_folder().join(format!("android-{api}"));
        fs::create_dir_all(folder.join("etc")).unwrap();
        let info = format!(
            r#"{{"version":1,"rules":{rules},"api":{api},"release":"14","abis":{abis},"parts":["etc"]}}"#
        );
        fs::write(folder.join("image.json"), info).unwrap();
        folder
    }

    fn plan(what: &Setup, runtime: &Runtime) -> (bool, Vec<Abi>) {
        let plan = Plan::new(what, runtime.installed(what.api).as_ref());
        (plan.whole, plan.abis)
    }

    #[test]
    fn a_setup_gets_what_is_missing() {
        let folder = tempfile::tempdir().unwrap();
        let runtime = runtime(folder.path());
        let plain = usual();
        let wide = Setup { abi: Some(Abi::X86_64), ..usual() };
        assert_eq!(plan(&plain, &runtime), (true, vec![]));
        assert_eq!(plan(&wide, &runtime), (true, vec![Abi::X86_64]));
        let place = install(&runtime, 34, bareapk_image::RULES, r#"["arm64-v8a","armeabi-v7a"]"#);
        assert_eq!(plan(&plain, &runtime), (false, vec![]));
        assert_eq!(plan(&wide, &runtime), (false, vec![Abi::X86_64]));
        assert_eq!(plan(&Setup { again: true, ..usual() }, &runtime), (true, vec![Abi::ArmeabiV7a]));
        // Nobody loses libraries when the files are made again.
        fs::remove_dir(place.join("etc")).unwrap();
        assert_eq!(plan(&wide, &runtime), (true, vec![Abi::ArmeabiV7a, Abi::X86_64]));
    }

    #[test]
    fn the_status_says_what_a_setup_would_change() {
        let folder = tempfile::tempdir().unwrap();
        let runtime = runtime(folder.path());
        let place = install(&runtime, 34, bareapk_image::RULES, r#"["arm64-v8a"]"#);
        // On a Mac, Vulkan is missing until it is there.
        assert_eq!(runtime.platform_status(None).download_size, Some(runtime.missing_vulkan()));
        fs::create_dir(folder.path().join("vulkan")).unwrap();
        fs::write(folder.path().join("vulkan/libMoltenVK.dylib"), "").unwrap();
        let status = runtime.platform_status(None);
        assert_eq!(
            (status.installed, status.api, status.reason, status.download_size),
            (true, 34, None, Some(0))
        );
        let mut json = serde_json::to_value(&status).unwrap();
        // It depends on the computer.
        assert!(json.as_object_mut().unwrap().remove("browser").unwrap()["installed"].is_boolean());
        assert_eq!(
            json,
            serde_json::json!({
                "installed": true, "api": 34, "abis": ["arm64-v8a"], "reason": null, "message": null,
                "download_size": 0, "setup": null,
            })
        );
        fs::remove_dir(place.join("etc")).unwrap();
        let broken = Platform { info: bareapk_image::Info::read(&place).unwrap(), folder: place };
        assert_eq!(flaw(&broken).unwrap().0, SetupReason::Incomplete);
        let mut old = broken;
        old.info.rules = 0;
        assert_eq!(flaw(&old).unwrap().0, SetupReason::Outdated);
    }

    #[test]
    fn a_second_setup_waits_and_finds_the_files() {
        let folder = tempfile::tempdir().unwrap();
        let runtime = runtime(folder.path());
        install(&runtime, 34, bareapk_image::RULES, r#"["arm64-v8a"]"#);
        let (lock, has_waited) = runtime.lock_setup(&mut |_| true).unwrap();
        assert!(!has_waited);
        let mut lock = Some(lock);
        let mut events = Vec::new();
        // It would download the files again, but another setup has just made them.
        let what = Setup { again: true, ..usual() };
        let platform = runtime.set_up(&what, &mut |_| false, &mut |event| {
            assert_eq!(runtime.platform_status(None).setup, Some(event.clone()));
            events.push(event);
            lock.take();
            true
        });
        assert_eq!(platform.unwrap().info.api, 34);
        assert_eq!(events[..2], [SetupEvent::Waiting, SetupEvent::Prepare]);
        assert!(matches!(events.last(), Some(SetupEvent::Finished { .. })));
        assert_eq!(runtime.platform_status(None).setup, None);
    }

    #[test]
    fn a_setup_can_be_cancelled() {
        let folder = tempfile::tempdir().unwrap();
        let runtime = runtime(folder.path());
        assert!(!runtime.cancel_setup());
        let _lock = runtime.lock_setup(&mut |_| true).unwrap();
        let result = runtime.set_up(&usual(), &mut |_| false, &mut |event| {
            assert_eq!(event, SetupEvent::Waiting);
            assert!(runtime.clone().cancel_setup());
            true
        });
        assert_eq!(result.unwrap_err().kind, FailureKind::Ended);
        install(&runtime, 34, bareapk_image::RULES, r#"["arm64-v8a"]"#);
        assert_eq!(runtime.platform_status(None).setup, None);
    }

    #[test]
    fn a_failure_can_be_read_later() {
        let folder = tempfile::tempdir().unwrap();
        let runtime = runtime(folder.path());
        install(&runtime, 34, bareapk_image::RULES, r#"["arm64-v8a"]"#);
        let what = Setup { packages: vec![folder.path().join("none.zip")], ..usual() };
        let error = runtime.set_up(&what, &mut |_| true, &mut |_| true).unwrap_err();
        assert!(error.message.contains("none.zip"), "{error}");
        assert_eq!(runtime.platform_status(None).setup, Some(SetupEvent::Failed { error }));
        runtime.set_up(&usual(), &mut |_| true, &mut |_| true).unwrap();
        assert_eq!(runtime.platform_status(None).setup, None);
    }

    #[test]
    fn a_count_is_not_told_too_often() {
        let download = |done| SetupEvent::Download { done, total: 9 };
        assert!(!download(1).follows_soon(None) && !download(1).follows_soon(Some(&SetupEvent::Waiting)));
        assert!(
            download(2).follows_soon(Some(&download(1))) && !download(9).follows_soon(Some(&download(8)))
        );
        assert!(!SetupEvent::Prepare.follows_soon(Some(&SetupEvent::Prepare)));
        let wait = |seconds| SetupEvent::Interrupted { seconds };
        assert!(wait(2).follows_soon(Some(&wait(2))) && !wait(1).follows_soon(Some(&wait(2))));
    }

    #[test]
    fn a_given_folder_stays_as_it_is() {
        let folder = tempfile::tempdir().unwrap();
        let runtime = runtime(folder.path());
        let place = install(&runtime, 34, bareapk_image::RULES, r#"["arm64-v8a"]"#);
        let runtime = runtime.with_image(place);
        assert!(runtime.platform_status(None).installed);
        let status = runtime.platform_status(Some(Abi::X86_64));
        assert_eq!((status.reason, status.download_size), (Some(SetupReason::MissingAbi), None));
        let refused = runtime.set_up(&usual(), &mut |_| true, &mut |_| true).unwrap_err();
        assert_eq!(refused.kind, FailureKind::InvalidRequest);
    }

    #[test]
    fn half_made_folders_go() {
        let folder = tempfile::tempdir().unwrap();
        let runtime = runtime(folder.path());
        let place = install(&runtime, 34, bareapk_image::RULES, r#"["arm64-v8a"]"#);
        let half = runtime.platforms_folder().join(".new-1.partial-1");
        fs::create_dir_all(half.join("lib")).unwrap();
        runtime.remove_leftovers();
        assert!(place.exists() && !half.exists());
    }
}
