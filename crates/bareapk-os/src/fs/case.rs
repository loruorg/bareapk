//! Names that differ from those on the disk only in their case. The shared storage of a phone finds a file by each of them, and
//! so do most disks of macOS and Windows. Those of Linux do not.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use parking_lot::Mutex;

/// If the disks of this system take `A` and `a` for two files.
pub(super) const IS_KEPT: bool = !cfg!(any(windows, target_vendor = "apple"));

/// A list is kept only for a folder that has rested for this long, because the time of a change is not exact.
const REST: Duration = Duration::from_secs(2);
/// As many folders as an app looks into at a time.
const MOST: usize = 64;

/// The names in a folder by their form in small letters.
type Names = HashMap<String, String>;

/// The folders that were read before, with the time of their last change.
#[derive(Default)]
pub(super) struct Cases(Mutex<HashMap<PathBuf, (SystemTime, Names)>>);

impl Cases {
    /// The name that a folder has for one that may differ in its case.
    fn find(&self, folder: &Path, name: &str) -> Option<String> {
        let changed = std::fs::metadata(folder).ok()?.modified().ok()?;
        let small = name.to_lowercase();
        let mut known = self.0.lock();
        if let Some((_, names)) = known.get(folder).filter(|(at, _)| *at == changed) {
            return names.get(&small).cloned();
        }
        let all = std::fs::read_dir(folder).ok()?.flatten();
        let names: Names = all
            .filter_map(|entry| entry.file_name().into_string().ok())
            .map(|name| (name.to_lowercase(), name))
            .collect();
        let found = names.get(&small).cloned();
        if changed.elapsed().is_ok_and(|age| age >= REST) {
            if known.len() >= MOST {
                known.clear();
            }
            known.insert(folder.to_owned(), (changed, names));
        }
        found
    }

    /// The path on the disk for one below `top`. Parts that are not there in any form stay as they are.
    pub fn path(&self, top: &Path, path: &str) -> PathBuf {
        let mut at = top.to_owned();
        for name in path.split('/') {
            let plain = at.join(name);
            if std::fs::symlink_metadata(&plain).is_ok() {
                at = plain;
            } else {
                let real = self.find(&at, name);
                at.push(real.as_deref().unwrap_or(name));
            }
        }
        at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_names_in_another_case() {
        let top = std::env::temp_dir().join(format!("bareapk-case-{}", std::process::id()));
        std::fs::create_dir_all(top.join("Download/Caf\u{e9}")).unwrap();
        std::fs::write(top.join("Download/A.txt"), "1").unwrap();
        let cases = Cases::default();
        let real = |path: &str| std::fs::read_to_string(cases.path(&top, path)).ok();
        assert_eq!(real("download/a.TXT").as_deref(), Some("1"));
        assert_eq!(cases.path(&top, "download/new.txt").file_name().unwrap(), "new.txt");
        assert!(cases.path(&top, "DOWNLOAD/new.txt").parent().unwrap().is_dir());
        assert!(cases.path(&top, "Download/CAF\u{c9}").is_dir());
        assert_eq!(cases.path(&top, "x/y"), top.join("x/y"));
        // The list of a folder follows its changes.
        let old = SystemTime::now() - Duration::from_secs(60);
        let folder = std::fs::File::open(top.join("Download"));
        if folder.is_ok_and(|folder| folder.set_modified(old).is_ok()) {
            assert_eq!(real("download/b.txt"), None);
            std::fs::write(top.join("Download/B.txt"), "2").unwrap();
            assert_eq!(real("download/b.txt").as_deref(), Some("2"));
        }
        std::fs::remove_dir_all(top).unwrap();
    }
}
