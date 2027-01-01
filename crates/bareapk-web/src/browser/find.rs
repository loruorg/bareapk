//! Finds a browser of the computer that speaks the DevTools protocol.

use std::fs::File;
use std::path::{Path, PathBuf};

use super::{Program, snap};

impl Program {
    pub fn at(path: PathBuf) -> Self {
        let snap = snap::name_of(&path);
        let version = snap.as_deref().map_or_else(|| version(&path), snap::version);
        Self { path, version: version.filter(|v| is_version(v)), snap }
    }
}

/// A file in the folder of a browser that a setup got. A session has a lock on it as long as it can start that browser, so
/// that nobody removes it.
pub const USED: &str = "used";

/// Holds the browser of a setup. None for one that somebody has installed.
pub(super) fn hold(program: &Path) -> Option<File> {
    let folder = program.ancestors().find(|folder| folder.join(USED).is_file())?;
    version_of_spare(program)?;
    // Without the lock, the browser works until somebody removes it.
    File::open(folder.join(USED)).ok().filter(|file| file.lock_shared().is_ok())
}

/// The first browser that is installed. Those that only follow released versions come first.
pub fn find() -> Option<Program> {
    candidates().into_iter().find(|p| p.is_file()).map(Program::at)
}

// Only browsers whose makers are in `makers.rs`. Another one could ask its maker for something, and nobody would stop it.

#[cfg(target_os = "macos")]
fn candidates() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Applications"));
    let folders: Vec<PathBuf> = [Some(PathBuf::from("/Applications")), home].into_iter().flatten().collect();
    programs_in(&folders)
}

/// Programs in folders of applications, and in the folders that somebody has made there.
#[cfg(target_os = "macos")]
fn programs_in(folders: &[PathBuf]) -> Vec<PathBuf> {
    const NAMES: [&str; 13] = [
        "Google Chrome",
        "Chromium",
        "Microsoft Edge",
        "Brave Browser",
        "Google Chrome for Testing",
        "Google Chrome Beta",
        "Microsoft Edge Beta",
        "Brave Browser Beta",
        "Google Chrome Dev",
        "Microsoft Edge Dev",
        "Brave Browser Nightly",
        "Google Chrome Canary",
        "Microsoft Edge Canary",
    ];
    let inner = folders.iter().flat_map(|folder| {
        let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
        entries.map(|entry| entry.path()).filter(|path| path.extension().is_none() && path.is_dir())
    });
    let all: Vec<PathBuf> = folders.iter().cloned().chain(inner).collect();
    let each = |name: &str| {
        let program = format!("{name}.app/Contents/MacOS/{name}");
        all.iter().map(move |folder| folder.join(&program)).collect::<Vec<_>>()
    };
    NAMES.iter().flat_map(|name| each(name)).collect()
}

#[cfg(windows)]
fn candidates() -> Vec<PathBuf> {
    const PLACES: [&str; 11] = [
        "Google/Chrome/Application/chrome.exe",
        "Chromium/Application/chrome.exe",
        "BraveSoftware/Brave-Browser/Application/brave.exe",
        "Microsoft/Edge/Application/msedge.exe",
        "Google/Chrome Beta/Application/chrome.exe",
        "Microsoft/Edge Beta/Application/msedge.exe",
        "BraveSoftware/Brave-Browser-Beta/Application/brave.exe",
        "Google/Chrome Dev/Application/chrome.exe",
        "Microsoft/Edge Dev/Application/msedge.exe",
        "BraveSoftware/Brave-Browser-Nightly/Application/brave.exe",
        "Google/Chrome SxS/Application/chrome.exe",
    ];
    let folders = ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "LOCALAPPDATA"];
    let folders: Vec<PathBuf> =
        folders.iter().filter_map(|name| std::env::var_os(name).map(PathBuf::from)).collect();
    let usual = PLACES.iter().flat_map(|place| folders.iter().map(move |folder| folder.join(place)));
    usual.chain(registered()).collect()
}

/// Browsers that somebody has installed in a folder of their own. Windows finds them by their names in the registry.
#[cfg(windows)]
fn registered() -> Vec<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
    };

    let read = |root, name: &str| {
        let key = format!("Software\\Microsoft\\Windows\\CurrentVersion\\App Paths\\{name}\0");
        let key: Vec<u16> = key.encode_utf16().collect();
        let mut text = vec![0_u16; 1024];
        let mut size = (text.len() * 2) as u32;
        // SAFETY: the key ends with a zero, and the value has room for as many bytes as `size` says.
        let error = unsafe {
            RegGetValueW(
                root,
                key.as_ptr(),
                std::ptr::null(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                text.as_mut_ptr().cast(),
                &mut size,
            )
        };
        // The size counts the zero at the end.
        text.truncate((size as usize / 2).saturating_sub(1));
        (error == 0).then(|| PathBuf::from(std::ffi::OsString::from_wide(&text)))
    };
    let names = ["chrome.exe", "msedge.exe", "brave.exe"];
    let each = |name| [read(HKEY_CURRENT_USER, name), read(HKEY_LOCAL_MACHINE, name)];
    names.into_iter().flat_map(each).flatten().collect()
}

#[cfg(not(any(windows, target_os = "macos")))]
fn candidates() -> Vec<PathBuf> {
    // The scripts that packages put in the search path start these programs. A script between would not pass the pipe on in
    // every case, so the programs come first.
    const PROGRAMS: [&str; 14] = [
        "/opt/google/chrome/chrome",
        "/usr/lib/chromium/chromium",
        "/usr/lib/chromium-browser/chromium-browser",
        "/usr/lib64/chromium-browser/chromium-browser",
        "/opt/microsoft/msedge/msedge",
        "/opt/brave.com/brave/brave",
        "/usr/lib64/chromium/chromium",
        "/opt/google/chrome-beta/chrome",
        "/opt/microsoft/msedge-beta/msedge",
        "/opt/brave.com/brave-beta/brave",
        "/opt/google/chrome-unstable/chrome",
        "/opt/microsoft/msedge-dev/msedge",
        "/opt/brave.com/brave-nightly/brave",
        "/opt/google/chrome-canary/chrome",
    ];
    const NAMES: [&str; 8] = [
        "google-chrome-stable",
        "google-chrome",
        "chromium",
        "chromium-browser",
        "microsoft-edge-stable",
        "microsoft-edge",
        "brave-browser",
        "brave",
    ];
    // Not every session has the snaps in its search path. The script `chromium-browser` of Ubuntu only starts this one.
    const SNAPS: [&str; 2] = ["/snap/bin/chromium", "/snap/bin/brave"];
    let path = std::env::var_os("PATH").unwrap_or_default();
    let folders: Vec<PathBuf> = std::env::split_paths(&path).collect();
    let named = NAMES.iter().flat_map(|name| folders.iter().map(move |f| f.join(name)));
    PROGRAMS.iter().map(PathBuf::from).chain(SNAPS.map(PathBuf::from)).chain(named).collect()
}

/// Whether a text looks like `159.0.8154.59`.
fn is_version(text: &str) -> bool {
    text.split('.').count() == 4
        && text.split('.').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

fn newest(names: impl Iterator<Item = String>) -> Option<String> {
    let parts = |v: &String| v.split('.').map(|p| p.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>();
    names.filter(|n| is_version(n)).max_by_key(parts)
}

fn names_in(folder: &Path) -> impl Iterator<Item = String> {
    let entries = std::fs::read_dir(folder).ok().into_iter().flatten().flatten();
    entries.map(|e| e.file_name().to_string_lossy().into_owned())
}

/// Installations keep the files of each version in a folder with its name. The program itself is not asked, because its
/// first start can take seconds, and an app waits for the answer.
fn version(program: &Path) -> Option<String> {
    if let Some(version) = version_of_spare(program) {
        return Some(version.to_owned());
    }
    let folder = program.parent()?;
    if cfg!(target_os = "macos") {
        let frameworks = folder.parent()?.join("Frameworks");
        let framework = names_in(&frameworks).find(|n| n.ends_with(".framework"))?;
        return newest(names_in(&frameworks.join(framework).join("Versions")));
    }
    if cfg!(windows) {
        return newest(names_in(folder));
    }
    let package = package_of(program)?;
    let packages = std::fs::read("/var/lib/dpkg/status").unwrap_or_default();
    version_in(&String::from_utf8_lossy(&packages), package).or_else(|| {
        let start = format!("{package}-");
        let names = names_in(Path::new("/var/lib/pacman/local"));
        newest(names.filter_map(|n| Some(n.strip_prefix(&start)?.split('-').next()?.to_owned())))
    })
}

/// The version in the name of the folder of a browser that a setup got, such as `chrome-159.0.8154.112`.
pub fn version_of_spare(program: &Path) -> Option<&str> {
    let names = program.ancestors().filter_map(|folder| folder.file_name()?.to_str());
    names.filter_map(|name| name.strip_prefix("chrome-")).find(|version| is_version(version))
}

/// The package that has a program of [`candidates`].
fn package_of(program: &Path) -> Option<&'static str> {
    const PACKAGES: [(&str, &str); 6] = [
        ("/opt/google/chrome/", "google-chrome-stable"),
        ("/opt/google/chrome-beta/", "google-chrome-beta"),
        ("/opt/microsoft/msedge/", "microsoft-edge-stable"),
        ("/opt/brave.com/brave/", "brave-browser"),
        ("/usr/lib/chromium", "chromium"),
        ("/usr/lib64/chromium", "chromium"),
    ];
    PACKAGES.iter().find(|(folder, _)| program.to_string_lossy().starts_with(folder)).map(|(_, name)| *name)
}

/// The version of a package in the list that Debian and its relatives keep.
fn version_in(packages: &str, name: &str) -> Option<String> {
    let lines = packages.lines().skip_while(|l| l.strip_prefix("Package: ") != Some(name));
    let version = lines.take_while(|l| !l.is_empty()).find_map(|l| l.strip_prefix("Version: "))?;
    let version = version.rsplit(':').next()?.split(['-', '+', '~']).next()?;
    is_version(version).then(|| version.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn looks_into_folders_of_applications() {
        let all = tempfile::tempdir().unwrap();
        let program = |name: &str| all.path().join(format!("{name}.app/Contents/MacOS")).join(name);
        let inner = all.path().join("Browsers/Chromium.app/Contents/MacOS/Chromium");
        for path in [&program("Google Chrome Canary"), &inner, &program("Another Browser")] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        let found: Vec<_> =
            programs_in(&[all.path().into()]).into_iter().filter(|program| program.is_file()).collect();
        assert_eq!(found, [inner, program("Google Chrome Canary")]);
    }

    #[test]
    fn knows_versions() {
        assert!(is_version("159.0.8154.59") && !is_version("159.0") && !is_version("a.b.c.d"));
        let names = ["9.0.0.1", "Current", "10.0.0.1", "10.0.0.0"].map(String::from);
        assert_eq!(newest(names.into_iter()).as_deref(), Some("10.0.0.1"));
        let list = "Package: other\nVersion: 1.2.3.4-1\n\nPackage: chromium\nStatus: installed\nVersion: 1:143.0.7499.109-1~deb13u1\n\n\
                    Package: gone\n\nPackage: later\nVersion: 5.6.7.8\n";
        assert_eq!(version_in(list, "chromium").as_deref(), Some("143.0.7499.109"));
        assert_eq!(version_in(list, "gone"), None);
        assert_eq!(package_of(Path::new("/usr/lib/chromium/chromium")), Some("chromium"));
        let spare = Path::new("/data/browsers/chrome-159.0.8154.112/chrome-linux64/chrome");
        assert_eq!(version_of_spare(spare), Some("159.0.8154.112"));
        assert_eq!(version_of_spare(Path::new("/opt/google/chrome/chrome")), None);
    }
}
