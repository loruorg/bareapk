//! Where an app may let the system put a download.

use super::super::documents::STORAGE;
use crate::app::InstalledApp;

/// `Environment.STANDARD_DIRECTORIES`.
pub(super) const PUBLIC: [&str; 12] = [
    "Alarms",
    "Audiobooks",
    "DCIM",
    "Documents",
    "Download",
    "Movies",
    "Music",
    "Notifications",
    "Pictures",
    "Podcasts",
    "Recordings",
    "Ringtones",
];
const WRITE: &str = "android.permission.WRITE_EXTERNAL_STORAGE";

/// A path without its steps back, with the one name that the shared storage has here.
fn plain(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/').filter(|part| !matches!(*part, "" | ".")) {
        if part == ".." {
            parts.pop();
        } else {
            parts.push(part);
        }
    }
    let path = format!("/{}", parts.join("/"));
    let other = ["/sdcard", "/mnt/sdcard", "/storage/self/primary"]
        .into_iter()
        .find_map(|name| path.strip_prefix(name).filter(|rest| rest.is_empty() || rest.starts_with('/')));
    other.map_or(path.clone(), |rest| format!("{STORAGE}{rest}"))
}

/// If the media list has a file: it is in the shared storage, and in no folder of an app.
pub(super) fn is_listed(path: &str) -> bool {
    let path = plain(path);
    let inside = path.strip_prefix(STORAGE).and_then(|rest| rest.strip_prefix('/'));
    inside.is_some_and(|inside| {
        !["Android/data/", "Android/obb/", "Android/media/"].iter().any(|own| inside.starts_with(own))
    })
}

/// If an app may name this file: in its own folders, in a public folder, or for an old app anywhere in the shared storage.
pub(super) fn may_use(app: &InstalledApp, path: &str) -> bool {
    let path = plain(path);
    let Some(inside) = path.strip_prefix(STORAGE).and_then(|rest| rest.strip_prefix('/')) else {
        return false;
    };
    let own = ["data", "media", "obb"].iter().any(|kind| {
        let folder = format!("Android/{kind}/{}/", app.package());
        inside.starts_with(&folder)
    });
    let is_public = inside.split_once('/').is_some_and(|(folder, _)| PUBLIC.contains(&folder));
    own || is_public || app.has_old_storage() && app.has_permission(WRITE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_back_do_not_leave_a_folder() {
        assert_eq!(plain("/sdcard/Download/../a.bin"), format!("{STORAGE}/a.bin"));
        assert_eq!(plain("/sdcards/a"), "/sdcards/a");
        assert_eq!(plain("/storage/self/primary"), STORAGE);
    }

    #[test]
    fn own_files_of_an_app_are_not_listed() {
        assert!(is_listed("/sdcard/Download/a.pdf"));
        assert!(!is_listed("/sdcard/Android/data/com.example/files/a.pdf"));
        assert!(!is_listed("/data/data/com.example/cache/downloads/1"));
    }
}
