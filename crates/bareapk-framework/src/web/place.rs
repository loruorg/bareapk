//! Where the pages of a process have their files. Two processes of an app never have the same folder at the same time, because a
//! browser wants its files for itself. An app that shows pages in several processes gives each of them a name with
//! `setDataDirectorySuffix`.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bareapk_control::LogLevel;
use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::Mutex;

use crate::java;
use crate::session::Session;

/// The folder in a profile for everything that pages store, when the process has no name for it.
const FOLDER: &str = "web";
/// From this version on, a second process with the same folder is a fault of the app.
const STRICT_FROM: i32 = 28;
/// So often and so long a process looks whether the one before it has left.
const TRIES: u32 = 16;
const PAUSE: Duration = Duration::from_millis(100);

/// The processes that have a folder, by its name.
#[derive(Default)]
struct Owners(Mutex<HashMap<String, Owner>>);

struct Owner {
    number: u64,
    process: String,
    pid: i32,
}

/// The folder of a process, which no other one gets until it is [free](Self::free).
pub(super) struct Place {
    pub folder: PathBuf,
    name: String,
    number: u64,
    owners: Arc<Owners>,
}

/// A name of the app as a part of the name of a folder. Some systems take large and small letters for the same, and do not allow the
/// characters that the name of a process has.
fn encoded(suffix: &str) -> String {
    let encode = |byte: u8| match byte {
        b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' => char::from(byte).to_string(),
        _ => format!("%{byte:02X}"),
    };
    suffix.bytes().map(encode).collect()
}

/// `package` is one beside the app, whose pages have nothing to do with those of the app.
fn name_for(package: Option<&str>, suffix: Option<&str>) -> String {
    // The sign is never in the name that an app has given.
    let package = package.map(|package| format!("-@{}", encoded(package))).unwrap_or_default();
    let suffix = suffix.map(|suffix| format!("-{}", encoded(suffix))).unwrap_or_default();
    format!("{FOLDER}{package}{suffix}")
}

/// The package that a process belongs to, if that is not the app.
fn beside(session: &Session) -> Option<&str> {
    Some(session.first_package().package()).filter(|package| *package != session.app.package())
}

/// The folder that the process has asked for.
fn wanted(env: &Env, session: &Session) -> Result<String, Thrown> {
    let suffix: Ref = env.static_field("android/webkit/WebViewFactory", "sDataDirectorySuffix")?;
    Ok(name_for(beside(session), java::string(env, suffix)?.as_deref()))
}

/// The folder of this process for a look at what earlier sessions have left. It can belong to another process.
pub(super) fn known(env: &Env, session: &Session) -> Result<PathBuf, Thrown> {
    Ok(session.options.profile.join(wanted(env, session)?))
}

/// The folder of a process that has no name for it.
pub(super) fn usual(session: &Session) -> PathBuf {
    session.options.profile.join(FOLDER)
}

impl Place {
    /// Takes the folder for this process.
    pub fn take(env: &Env, session: &Session) -> Result<Self, Thrown> {
        let owners = session.state::<Owners>();
        let name = wanted(env, session)?;
        let mut owner = owners.take(&name, session);
        for _ in 1..TRIES {
            if owner.is_none() {
                break;
            }
            env.blocking(|| std::thread::sleep(PAUSE));
            owner = owners.take(&name, session);
        }
        let Some(owner) = owner else { return Ok(Self::new(session, owners, name)) };
        let text = format!(
            "Using WebView from more than one process at once with the same data directory is not supported. \
             https://crbug.com/558377 : Current process {} (pid {}), lock owner {owner}",
            session.process,
            session.os.getpid()
        );
        if session.app.manifest.target_sdk >= STRICT_FROM {
            return Err(env.throw("java/lang/RuntimeException", &text));
        }
        session.log.write(0, LogLevel::Error, "AwDataDirLock".into(), text);
        // Nobody else has a folder with the name of this process.
        let name = name_for(beside(session), Some(&session.process));
        owners.take(&name, session);
        Ok(Self::new(session, owners, name))
    }

    fn new(session: &Session, owners: Arc<Owners>, name: String) -> Self {
        Self { folder: session.options.profile.join(&name), name, number: session.number(), owners }
    }

    /// Nothing of this process writes into the folder any more.
    pub fn free(&self) {
        let mut all = self.owners.0.lock();
        if all.get(&self.name).is_some_and(|owner| owner.number == self.number) {
            all.remove(&self.name);
        }
    }
}

impl Owners {
    /// Gives the folder to a process, or says who has it.
    fn take(&self, name: &str, session: &Session) -> Option<String> {
        let new =
            Owner { number: session.number(), process: session.process.clone(), pid: session.os.getpid() };
        let mut all = self.0.lock();
        let owner = all.entry(name.to_owned()).or_insert(new);
        (owner.number != session.number()).then(|| format!("{} (pid {})", owner.process, owner.pid))
    }
}

/// The folders of all processes that have shown pages.
fn all(profile: &Path) -> std::io::Result<Vec<PathBuf>> {
    let files = match std::fs::read_dir(profile) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        files => files?,
    };
    let mut found = Vec::new();
    for file in files {
        let file = file?;
        let is_one =
            |name: &str| name.strip_prefix(FOLDER).is_some_and(|r| r.is_empty() || r.starts_with('-'));
        if file.file_name().to_str().is_some_and(is_one) {
            found.push(file.path());
        }
    }
    Ok(found)
}

/// Deletes what pages have stored.
pub(crate) fn erase(profile: &Path) -> std::io::Result<()> {
    all(profile)?.iter().try_for_each(|folder| match std::fs::remove_dir_all(folder) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        done => done,
    })
}

/// Where the browser has its files, in the folder of a process.
pub(super) fn of_browser(folder: &Path) -> PathBuf {
    folder.join("browser")
}

/// The folders in which a session can have left browsers, also when no page has been there yet.
pub fn browser_folders(profile: &Path) -> Vec<PathBuf> {
    let mut all = all(profile).unwrap_or_default();
    let usual = profile.join(FOLDER);
    if !all.contains(&usual) {
        all.push(usual);
    }
    all.iter().map(|folder| of_browser(folder)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_name_has_a_folder_of_its_own() {
        assert_eq!(name_for(None, None), "web");
        assert_eq!(name_for(None, Some("com.app:game")), "web-com%2Eapp%3Agame");
        assert_ne!(name_for(None, Some("A")).to_lowercase(), name_for(None, Some("a")).to_lowercase());
        assert_eq!(name_for(None, Some("")), "web-");
        assert_eq!(name_for(Some("com.app"), None), "web-@com%2Eapp");
        assert_eq!(name_for(Some("com.app"), Some("a")), "web-@com%2Eapp-a");
        assert_eq!(name_for(None, Some("@a")), "web-%40a");
    }

    #[test]
    fn all_folders_of_pages_go() {
        let profile = std::env::temp_dir().join(format!("bareapk-pages-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&profile);
        assert!(erase(&profile).is_ok());
        assert_eq!(browser_folders(&profile), [profile.join("web/browser")]);
        for name in ["web", "web-a", "website", "data"] {
            std::fs::create_dir_all(profile.join(name).join("browser")).unwrap();
        }
        let mut folders = browser_folders(&profile);
        folders.sort();
        assert_eq!(folders, [profile.join("web/browser"), profile.join("web-a/browser")]);
        erase(&profile).unwrap();
        let mut left: Vec<_> =
            std::fs::read_dir(&profile).unwrap().map(|file| file.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, ["data", "website"]);
        std::fs::remove_dir_all(&profile).unwrap();
    }
}
