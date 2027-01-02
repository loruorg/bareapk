//! Packages that the shell installs beside the app of the session: tests, tools, and other apps. Each has a folder in the
//! profile. They run in the process of the app, as packages of a phone do that share a user and a process.

use std::path::{Path, PathBuf};

use bareapk_apk::res::Config;
use bareapk_control::{Failure, FailureKind};
use bareapk_os::{HostFolder, Mount, Os, patiently};
use parking_lot::Mutex;

use crate::app::{Chosen, InstalledApp};
use crate::engine::copies::refusal;
use crate::image::{Image, Library};
use crate::made::Made;

/// Folder in the profile with one folder for each package.
const PACKAGES: &str = "packages";
/// Folder of a package with its files.
const FILES: &str = "files";
/// A file of a package that must ask a person for its permissions.
const ASKS: &str = "asks";

/// If a text can be the name of a package. Only such a name becomes the name of a folder.
pub(crate) fn is_name(text: &str) -> bool {
    let is_part = |part: &str| {
        part.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    text.len() < 224 && text.split('.').all(is_part)
}

fn folder_of(profile: &Path, package: &str) -> PathBuf {
    profile.join(PACKAGES).join(package)
}

fn failed(what: &str, error: impl std::fmt::Display) -> Failure {
    Failure::new(FailureKind::Internal, format!("{what}: {error}"))
}

/// Moves files into the folder of their package, in the place of those of an older version. Its data stays. With `grant` it
/// has every permission that a person would be asked for.
pub(crate) fn keep(profile: &Path, package: &str, files: &[PathBuf], grant: bool) -> Result<(), String> {
    if !is_name(package) {
        return Err(format!("INSTALL_PARSE_FAILED_BAD_PACKAGE_NAME: {package:?} is no name of a package"));
    }
    /// Two versions of one package can come at the same time.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock();
    let own = folder_of(profile, package);
    let no_room = |e: std::io::Error| refusal(&own, &e);
    // Only a complete folder gets the name that the next start looks for.
    let partial = own.join("partial");
    if partial.exists() {
        std::fs::remove_dir_all(&partial).map_err(no_room)?;
    }
    std::fs::create_dir_all(&partial).map_err(no_room)?;
    for file in files {
        let name = file.file_name().ok_or("INSTALL_FAILED_INVALID_APK: a file has no name")?;
        std::fs::copy(file, partial.join(name)).map_err(|e| refusal(file, &e))?;
    }
    let done = own.join(FILES);
    if done.exists() {
        patiently(|| std::fs::remove_dir_all(&done)).map_err(no_room)?;
    }
    let asks = own.join(ASKS);
    if grant {
        if asks.exists() {
            std::fs::remove_file(asks).map_err(no_room)?;
        }
    } else {
        std::fs::write(asks, "").map_err(no_room)?;
    }
    patiently(|| std::fs::rename(&partial, &done)).map_err(no_room)
}

/// Removes a package with its data. Gives false if there is none.
pub(crate) fn remove(profile: &Path, package: &str) -> std::io::Result<bool> {
    let own = folder_of(profile, package);
    if !is_name(package) || !own.is_dir() {
        return Ok(false);
    }
    std::fs::remove_dir_all(own).map(|()| true)
}

/// Names of the packages in a profile, in their order.
fn names(profile: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(profile.join(PACKAGES)).into_iter().flatten().flatten();
    let mut names: Vec<String> = entries.filter_map(|e| e.file_name().into_string().ok()).collect();
    names.retain(|name| is_name(name));
    names.sort_unstable();
    names
}

/// Reads a package of the profile, and shows its files to the device.
pub(crate) fn read(
    profile: &Path,
    package: &str,
    image: &Image,
    config: &Config,
    os: &Os,
) -> Result<InstalledApp, Failure> {
    let own = folder_of(profile, package);
    let entries = std::fs::read_dir(own.join(FILES)).map_err(|e| failed("its files are missing", e))?;
    let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    files.sort_unstable();
    let made = Made::in_profile(&own);
    let chosen = Chosen::open(&files, &made.path, image, config)?;
    let grant = !own.join(ASKS).exists();
    let app = InstalledApp::install(chosen, &files, &own, made, image, config, grant)?;
    mount(&app, &own, os).map_err(|e| failed("its folders cannot be made", e))?;
    mount_libraries(os, image, &app).map_err(|e| failed("its libraries cannot be shown", e.message()))?;
    Ok(app)
}

/// Every package of the profile. One that cannot be read is left out, with the reason.
pub(crate) fn read_all(
    profile: &Path,
    image: &Image,
    config: &Config,
    os: &Os,
) -> (Vec<InstalledApp>, Vec<String>) {
    let (mut apps, mut errors) = (Vec::new(), Vec::new());
    for name in names(profile) {
        match read(profile, &name, image, config, os) {
            Ok(app) => apps.push(app),
            Err(e) => errors.push(format!("the package {name} cannot be used: {}", e.message)),
        }
    }
    (apps, errors)
}

fn mount(app: &InstalledApp, folder: &Path, os: &Os) -> std::io::Result<()> {
    let uid = os.getuid();
    let fail = |e: bareapk_os::Errno| std::io::Error::other(e.message().to_owned());
    for sub in ["data/cache", "data/code_cache", "data/files", "data_de"] {
        std::fs::create_dir_all(folder.join(sub))?;
    }
    for (at, from) in [("/data/data", "data"), ("/data/user_de/0", "data_de")] {
        let own = HostFolder::private(folder.join(from), uid);
        os.mount(Mount::host(format!("{at}/{}", app.package()), own)).map_err(fail)?;
    }
    for apk in &app.apks {
        let mut file = HostFolder::read_only(&apk.file);
        (file.uid, file.gid, file.modified) = (1000, 1000, None);
        os.mount(Mount::host(apk.path.clone(), file)).map_err(fail)?;
    }
    Ok(())
}

/// Shows files that are known only after a manifest was read: libraries of the platform that the app names, and its own ones
/// that an installer unpacks.
pub(crate) fn mount_libraries(os: &Os, image: &Image, app: &InstalledApp) -> bareapk_os::Result<()> {
    for Library { files, jar, .. } in &app.libraries {
        // The image has the classes without the JAR around them. The runtime opens both forms.
        if let [file] = &files[..] {
            os.mount(Mount::host(jar.clone(), HostFolder::read_only(image.path(file))))?;
        }
    }
    if let Some(folder) = &app.unpacked {
        // An app can have a program among its libraries.
        let folder = HostFolder { file_mode: 0o755, modified: None, ..HostFolder::read_only(folder) };
        os.mount(Mount::host(app.library_dir(), folder))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_names_of_packages_become_folders() {
        assert!(is_name("com.example.app_2.test"));
        for bad in ["", ".", "..", "a..b", "a/b", "../a", "1.a", "a.b\\c", "a b"] {
            assert!(!is_name(bad), "{bad:?}");
            assert!(keep(Path::new("/nowhere"), bad, &[], true).is_err(), "{bad:?}");
        }
    }
}
