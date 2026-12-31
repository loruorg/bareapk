//! Finds a browser of the computer that speaks the DevTools protocol.

use std::path::{Path, PathBuf};

use super::snap;

/// A program that can show pages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    pub path: PathBuf,
    /// Such as `159.0.8154.59`, when it can be known without a start of the program.
    pub version: Option<String>,
    /// The name of the snap that it is in.
    pub snap: Option<String>,
}

impl Program {
    pub fn at(path: PathBuf) -> Self {
        let snap = snap::name_of(&path);
        let version = snap.as_deref().map_or_else(|| version(&path), snap::version);
        Self { path, version: version.filter(|v| is_version(v)), snap }
    }
}

/// The first browser that is installed. Those that only follow released versions come first.
pub fn find() -> Option<Program> {
    candidates().into_iter().find(|p| p.is_file()).map(Program::at)
}

#[cfg(target_os = "macos")]
fn candidates() -> Vec<PathBuf> {
    const NAMES: [&str; 6] = [
        "Google Chrome",
        "Chromium",
        "Microsoft Edge",
        "Brave Browser",
        "Google Chrome for Testing",
        "Google Chrome Beta",
    ];
    let home = std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Applications"));
    let folders = [Some(PathBuf::from("/Applications")), home];
    let each = |folder: PathBuf| NAMES.map(|n| folder.join(format!("{n}.app/Contents/MacOS/{n}")));
    folders.into_iter().flatten().flat_map(each).collect()
}

#[cfg(windows)]
fn candidates() -> Vec<PathBuf> {
    const PLACES: [&str; 5] = [
        "Google/Chrome/Application/chrome.exe",
        "Chromium/Application/chrome.exe",
        "BraveSoftware/Brave-Browser/Application/brave.exe",
        "Microsoft/Edge/Application/msedge.exe",
        "Google/Chrome Beta/Application/chrome.exe",
    ];
    let folders = ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "LOCALAPPDATA"];
    let folders: Vec<PathBuf> =
        folders.iter().filter_map(|name| std::env::var_os(name).map(PathBuf::from)).collect();
    PLACES.iter().flat_map(|place| folders.iter().map(move |folder| folder.join(place))).collect()
}

#[cfg(not(any(windows, target_os = "macos")))]
fn candidates() -> Vec<PathBuf> {
    // The scripts that packages put in the search path start these programs. A script between would not pass the pipe on in
    // every case, so the programs come first.
    const PROGRAMS: [&str; 7] = [
        "/opt/google/chrome/chrome",
        "/usr/lib/chromium/chromium",
        "/usr/lib/chromium-browser/chromium-browser",
        "/usr/lib64/chromium-browser/chromium-browser",
        "/opt/microsoft/msedge/msedge",
        "/opt/brave.com/brave/brave",
        "/opt/google/chrome-beta/chrome",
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
    const SNAP: &str = "/snap/bin/chromium";
    let path = std::env::var_os("PATH").unwrap_or_default();
    let folders: Vec<PathBuf> = std::env::split_paths(&path).collect();
    let named = NAMES.iter().flat_map(|name| folders.iter().map(move |f| f.join(name)));
    PROGRAMS.iter().map(PathBuf::from).chain([PathBuf::from(SNAP)]).chain(named).collect()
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

/// The package that has a program of [`candidates`].
fn package_of(program: &Path) -> Option<&'static str> {
    const PACKAGES: [(&str, &str); 5] = [
        ("/opt/google/chrome/", "google-chrome-stable"),
        ("/opt/google/chrome-beta/", "google-chrome-beta"),
        ("/opt/microsoft/msedge/", "microsoft-edge-stable"),
        ("/opt/brave.com/brave/", "brave-browser"),
        ("/usr/lib/chromium", "chromium"),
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
    }
}
