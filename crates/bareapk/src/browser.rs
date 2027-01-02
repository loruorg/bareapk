//! A browser for the web pages of apps on a computer that has none. It is Chrome for Testing, which Google makes for programs
//! that control a browser: it has a fixed version and never updates itself.

use std::{
    fs::{self, File},
    io::{self, Read as _},
    path::{Component, Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use bareapk_apk::zip::{Archive, Entry};
use bareapk_control::{Failure, FailureKind};
use bareapk_image::{Http, License, Remote, Sum, download_file};
use bareapk_web::browser::{USED, find, version_of_spare};
use serde::Serialize;

use crate::{
    Result, Runtime,
    platform::failure,
    setup::{OnSetup, SetupEvent, cancelled, forward},
};

/// Each release of BareAPK takes the newest one, because older ones have known holes.
const VERSION: &str = "159.0.8154.112";
const SERVER: &str = "https://storage.googleapis.com/chrome-for-testing-public";
/// How long the first start of the browser may take.
const PATIENCE: Duration = Duration::from_secs(60);
/// Google's terms for the browser.
const TERMS: &str = "https://www.google.com/chrome/terms/";
const OTHERS: &str = "Google Chrome, Chromium, Microsoft Edge or Brave";

/// What Google has for one kind of computer.
struct Build {
    os: &'static str,
    processor: &'static str,
    /// Google's name for that computer.
    name: &'static str,
    size: u64,
    sha256: &'static str,
    /// The program in the archive, below the folder `chrome-NAME`.
    program: &'static str,
}

const MAC: &str = "Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing";

const BUILDS: [Build; 5] = [
    Build {
        os: "macos",
        processor: "aarch64",
        name: "mac-arm64",
        size: 201_509_367,
        sha256: "5e17989f49537c43cc79c976d395f59fdae24d3e5c819922fd7ead662d9ad743",
        program: MAC,
    },
    Build {
        os: "macos",
        processor: "x86_64",
        name: "mac-x64",
        size: 213_195_981,
        sha256: "01d22a50096e9d46979845ec0b71ae54c2bc13334a474575ef7c7bd3f6c3a2dd",
        program: MAC,
    },
    Build {
        os: "linux",
        processor: "x86_64",
        name: "linux64",
        size: 209_036_698,
        sha256: "6b10f4a9d82f26bff4c2ad4884f3ff955245de7cd8c9ec0745eee485fdd2f4eb",
        program: "chrome",
    },
    Build {
        os: "linux",
        processor: "aarch64",
        name: "linux-arm64",
        size: 207_265_436,
        sha256: "e843c235a8544e90d5db31d8113d49b3cffc40e57e3701280791a455c2994b5d",
        program: "chrome",
    },
    Build {
        os: "windows",
        processor: "x86_64",
        name: "win64",
        size: 218_390_088,
        sha256: "15213afbf51b58d415731ad42d53fac7e2151b534c4325c2b14c5899e9ca9f31",
        program: "chrome.exe",
    },
];

impl Build {
    fn of(os: &str, processor: &str) -> Option<&'static Self> {
        BUILDS.iter().find(|build| (build.os, build.processor) == (os, processor))
    }

    fn remote(&self) -> Remote {
        Remote {
            url: format!("{SERVER}/{VERSION}/{0}/chrome-{0}.zip", self.name),
            size: self.size,
            sum: Sum::Sha256(self.sha256.to_owned()),
        }
    }

    fn program_in(&self, folder: &Path) -> PathBuf {
        folder.join(format!("chrome-{}", self.name)).join(self.program)
    }
}

/// Why a setup could get a browser, or cannot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum BrowserReason {
    /// The computer has no browser that can show the pages of apps.
    Missing,
    /// The one of an earlier setup works, but there is a newer one.
    Outdated,
    /// The computer has none, and a setup cannot help.
    Unsupported,
}

/// What a person reads before the download.
pub(crate) fn terms() -> License {
    let text = format!(
        "This computer has no browser for the web pages of apps, so BareAPK gets Chrome for Testing from Google. Whoever uses it accepts Google's terms: {TERMS}"
    );
    License { id: "chrome-for-testing".to_owned(), text }
}

/// Which browser shows the web pages of apps.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct BrowserStatus {
    /// There is one.
    pub installed: bool,
    /// A setup got it.
    pub own: bool,
    /// Its version, when it can be known without a start.
    pub version: Option<String>,
    /// Its program.
    pub path: Option<PathBuf>,
    /// Why there is something to do.
    pub reason: Option<BrowserReason>,
    /// The same for people.
    pub message: Option<String>,
    /// Bytes that a setup downloads for it.
    pub download_size: u64,
    /// Address of Google's terms for the browser of a setup.
    pub terms: &'static str,
}

impl BrowserStatus {
    fn there(own: bool, version: Option<String>, path: PathBuf) -> Self {
        Self {
            installed: true,
            own,
            version,
            path: Some(path),
            reason: None,
            message: None,
            download_size: 0,
            terms: TERMS,
        }
    }

    fn problem(self, reason: BrowserReason, message: String, download_size: u64) -> Self {
        Self { reason: Some(reason), message: Some(message), download_size, ..self }
    }

    fn none(build: Option<&Build>, obstacle: Option<String>) -> Self {
        let none = Self { installed: false, path: None, ..Self::there(false, None, PathBuf::new()) };
        match (build, obstacle) {
            (Some(build), None) => {
                let text = "this computer has no browser for the web pages of apps".to_owned();
                none.problem(BrowserReason::Missing, text, build.size)
            }
            (_, obstacle) => {
                let why = obstacle.unwrap_or_else(|| "Google has none for this computer".to_owned());
                let text = format!(
                    "a setup cannot get a browser for the web pages of apps: {why}. Install {OTHERS}"
                );
                none.problem(BrowserReason::Unsupported, text, 0)
            }
        }
    }
}

/// Why a browser that nobody has installed cannot keep web pages apart from the computer.
fn obstacle() -> Option<String> {
    // The administrator has no use for the sandbox, for example in a container.
    if !cfg!(target_os = "linux") || is_administrator() {
        return None;
    }
    let is = |name: &str, bad: &str| {
        fs::read_to_string(Path::new("/proc/sys").join(name)).is_ok_and(|text| text.trim() == bad)
    };
    let is_closed = is("kernel/apparmor_restrict_unprivileged_userns", "1")
        || is("kernel/unprivileged_userns_clone", "0")
        || is("user/max_user_namespaces", "0");
    is_closed.then(|| "this Linux gives only installed browsers the rights for a sandbox".to_owned())
}

#[cfg(target_os = "linux")]
fn is_administrator() -> bool {
    use std::os::linux::fs::MetadataExt;
    fs::metadata("/proc/self").is_ok_and(|own| own.st_uid() == 0)
}

#[cfg(not(target_os = "linux"))]
fn is_administrator() -> bool {
    false
}

/// `159.0.8154.112` as numbers, so that versions have an order.
fn numbers(version: &str) -> Vec<u32> {
    version.split('.').map(|part| part.parse().unwrap_or(0)).collect()
}

impl Runtime {
    fn browsers_folder(&self) -> PathBuf {
        self.data_folder().join("browsers")
    }

    /// The newest browser that a setup got, with its version.
    fn own_browser(&self) -> Option<(String, PathBuf)> {
        let build = Build::of(std::env::consts::OS, processor())?;
        let folders = fs::read_dir(self.browsers_folder()).into_iter().flatten().flatten();
        let mut found: Vec<_> = folders
            .filter_map(|folder| {
                let program = build.program_in(&folder.path());
                let version = version_of_spare(&program)?.to_owned();
                program.is_file().then_some((version, program))
            })
            .collect();
        found.sort_by_key(|(version, _)| numbers(version));
        found.pop()
    }

    /// The browser that a setup got, for a computer without another one.
    pub(crate) fn spare_browser(&self) -> Option<PathBuf> {
        self.own_browser().map(|(_, program)| program)
    }

    /// Which browser shows the web pages of apps, and whether a setup can get one.
    pub fn browser_status(&self) -> BrowserStatus {
        if let Some(program) = find() {
            return BrowserStatus::there(false, program.version, program.path);
        }
        self.own_status(Build::of(std::env::consts::OS, processor()), obstacle())
    }

    /// The same for a computer where nobody has installed a browser.
    fn own_status(&self, build: Option<&Build>, obstacle: Option<String>) -> BrowserStatus {
        let Some((version, path)) = self.own_browser().filter(|_| obstacle.is_none()) else {
            return BrowserStatus::none(build, obstacle);
        };
        let is_old = numbers(&version) < numbers(VERSION);
        let status = BrowserStatus::there(true, Some(version), path);
        match build.filter(|_| is_old) {
            Some(build) => {
                let text = "the browser for the web pages of apps is old".to_owned();
                status.problem(BrowserReason::Outdated, text, build.size)
            }
            None => status,
        }
    }

    /// Gets the browser. `before` are the bytes that this setup downloaded for other things, and `total` are all its bytes.
    pub(crate) fn get_browser(
        &self,
        before: u64,
        total: u64,
        accept: &mut dyn FnMut(&License) -> bool,
        report: OnSetup,
    ) -> Result<()> {
        let missing = || Failure::new(FailureKind::NotFound, "Google has no browser for this computer");
        let build = Build::of(std::env::consts::OS, processor()).ok_or_else(missing)?;
        if !accept(&terms()) {
            return Err(Failure::new(FailureKind::InvalidRequest, "Google's terms are not accepted"));
        }
        let downloads = self.data_folder().join("downloads");
        let http = Http::new().map_err(failure)?;
        let mut progress = |event: bareapk_image::Event| forward(event, before, total, report);
        let file = download_file(&http, &build.remote(), &downloads, &mut progress).map_err(failure)?;
        self.keep_browser(&file, build, report)?;
        // The archive has done its work. A file that stays costs only disk space.
        let _ = fs::remove_file(&file);
        let _ = fs::remove_dir(&downloads);
        Ok(())
    }

    /// Puts the browser of an archive into its folder.
    fn keep_browser(&self, archive: &Path, build: &Build, report: OnSetup) -> Result<()> {
        let all = self.browsers_folder();
        let failed = |error: io::Error| {
            Failure::new(
                FailureKind::Internal,
                format!("cannot make the browser in {}: {error}", all.display()),
            )
        };
        let work = all.join(format!("new-{}", std::process::id()));
        fs::create_dir_all(&work).map_err(failed)?;
        let done = unpack(archive, &work, report).map_err(failed).and_then(|is_whole| {
            if !is_whole {
                return Err(cancelled());
            }
            starts(&build.program_in(&work))?;
            File::create(work.join(USED)).map_err(failed)?;
            let folder = all.join(format!("chrome-{VERSION}"));
            if folder.exists() {
                fs::remove_dir_all(&folder).map_err(failed)?;
            }
            bareapk_framework::patiently(|| fs::rename(&work, &folder)).map_err(failed)
        });
        if done.is_err() {
            // The next setup removes what stays.
            let _ = fs::remove_dir_all(&work);
            return done;
        }
        self.remove_old_browsers(&format!("chrome-{VERSION}"));
        Ok(())
    }

    /// Removes the folders of earlier setups that no session uses, and those that are not complete.
    pub(crate) fn remove_old_browsers(&self, newest: &str) {
        for entry in fs::read_dir(self.browsers_folder()).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str().filter(|name| *name != newest) else { continue };
            // A session has a lock on the file as long as it can start the browser. To close the file is not enough here: a child
            // that another thread starts at this moment would keep the lock for an instant.
            let is_free = File::open(entry.path().join(USED))
                .is_ok_and(|file| file.try_lock().is_ok() && file.unlock().is_ok());
            let is_old = name.starts_with("chrome-") && !newest.is_empty() && is_free;
            if (is_old || name.starts_with("new-"))
                && let Err(error) = fs::remove_dir_all(entry.path())
            {
                eprintln!("cannot remove {}: {error}", entry.path().display());
            }
        }
    }
}

/// The processor that the browser is for. Windows on Arm runs programs for x86-64.
fn processor() -> &'static str {
    if cfg!(windows) { "x86_64" } else { std::env::consts::ARCH }
}

/// Unpacks an archive. False when somebody has cancelled it.
fn unpack(archive: &Path, folder: &Path, report: OnSetup) -> io::Result<bool> {
    let archive = Archive::open(archive).map_err(io::Error::other)?;
    let total = archive.entries().count();
    let mut links = Vec::new();
    for (done, entry) in archive.entries().enumerate() {
        if !report(SetupEvent::Unpack { name: "browser".to_owned(), done, total }) {
            return Ok(false);
        }
        let name = archive.name(&entry).into_owned();
        let to = folder.join(inside(&name)?);
        let mode = archive.unix_mode(&entry);
        if entry.is_dir(&archive) {
            fs::create_dir_all(&to)?;
            continue;
        }
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        if mode.is_some_and(|mode| mode & 0o170_000 == 0o120_000) {
            links.push((to, target(&archive, &entry)?));
            continue;
        }
        let mut file = File::create(&to)?;
        archive.unpack(&entry, &mut file)?;
        set_mode(&file, mode)?;
    }
    // A file never goes through a link of the archive to another place.
    links.iter().try_for_each(|(from, to)| link(to, from))?;
    Ok(true)
}

/// A name in an archive as a path that stays below its folder.
fn inside(name: &str) -> io::Result<&Path> {
    let path = Path::new(name);
    let is_plain = path.components().all(|part| matches!(part, Component::Normal(_)));
    if is_plain { Ok(path) } else { Err(io::Error::other(format!("the archive has a file at {name}"))) }
}

fn target(archive: &Archive, entry: &Entry) -> io::Result<PathBuf> {
    let text = archive.read_checked(entry).map_err(io::Error::other)?;
    let text = str::from_utf8(&text).map_err(io::Error::other)?;
    inside(text).map(Path::to_owned)
}

#[cfg(unix)]
fn link(to: &Path, from: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(to, from)
}

#[cfg(not(unix))]
fn link(_: &Path, from: &Path) -> io::Result<()> {
    Err(io::Error::other(format!("the archive has a link at {}", from.display())))
}

#[cfg(unix)]
fn set_mode(file: &File, mode: Option<u32>) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    mode.map_or(Ok(()), |mode| file.set_permissions(fs::Permissions::from_mode(mode & 0o777)))
}

#[cfg(not(unix))]
fn set_mode(_: &File, _: Option<u32>) -> io::Result<()> {
    Ok(())
}

/// Asks the browser for its version. On Linux it needs libraries that a small system does not have, and macOS checks a new
/// program at its first start, which takes time.
fn starts(program: &Path) -> Result<()> {
    // On Windows it would open a window.
    if cfg!(windows) {
        return Ok(());
    }
    let why = match answer(program) {
        Ok(None) => return Ok(()),
        Ok(Some(why)) => why,
        Err(error) => error.to_string(),
    };
    let text = format!(
        "the browser for web pages does not start here: {why}. Add what is missing, or install {OTHERS}"
    );
    Err(Failure::new(FailureKind::Unsupported, text))
}

/// Starts a program that was written a moment ago. When another thread starts one at the same time, its child holds all open files
/// for an instant, and the system starts no program that somebody can still write.
fn spawn(command: &mut Command) -> io::Result<Child> {
    const TRIES: u32 = 200;
    for _ in 0..TRIES {
        match command.spawn() {
            Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(Duration::from_millis(10));
            }
            done => return done,
        }
    }
    command.spawn()
}

/// None when the program has told its version, else what it says.
fn answer(program: &Path) -> io::Result<Option<String>> {
    let null = Stdio::null;
    let mut command = Command::new(program);
    command.arg("--version").stdin(null()).stdout(null()).stderr(Stdio::piped());
    let mut child = spawn(&mut command)?;
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > PATIENCE {
            child.kill()?;
            child.wait()?;
            return Ok(Some("it does not answer".to_owned()));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut text = String::new();
    if let Some(mut errors) = child.stderr.take() {
        errors.read_to_string(&mut text)?;
    }
    Ok((!status.success()).then(|| text.trim().to_owned()))
}

#[cfg(test)]
#[path = "browser/tests.rs"]
mod tests;
