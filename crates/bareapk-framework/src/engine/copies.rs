//! Copies of packages in the profile, from the wish to install one until it is done. Several can be on their way at the same
//! time, and one can wait for a person to agree.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::UNIX_EPOCH;

use parking_lot::Mutex;

/// Folder in the profile with the files of updates.
const UPDATES: &str = "updates";

/// The folders that somebody needs. A profile belongs to one process of the computer.
static NEEDED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Files in a folder of their own, which goes when nobody needs them any more.
#[derive(Debug)]
pub(crate) struct Copies {
    folder: PathBuf,
    pub files: Vec<PathBuf>,
    stays: AtomicBool,
}

impl Copies {
    /// Makes a folder in the profile, which `fill` puts the files into. Folders that earlier processes have left go, but not
    /// those for which `is_used` is true.
    pub fn make(
        profile: &Path,
        is_used: impl Fn(&Path) -> bool,
        fill: impl FnOnce(&Path) -> Result<Vec<PathBuf>, String>,
    ) -> Result<Self, String> {
        let all = profile.join(UPDATES);
        let folder = {
            let mut needed = NEEDED.lock();
            for folder in std::fs::read_dir(&all).into_iter().flatten().flatten().map(|e| e.path()) {
                if !is_used(&folder) && !needed.contains(&folder) {
                    // The process before can hold its files open. They go the next time.
                    let _ = std::fs::remove_dir_all(folder);
                }
            }
            let mut number = UNIX_EPOCH.elapsed().map_or(0, |t| t.as_millis());
            while all.join(number.to_string()).exists() {
                number += 1;
            }
            let folder = all.join(number.to_string());
            std::fs::create_dir_all(&folder).map_err(|e| refusal(&folder, &e))?;
            needed.push(folder.clone());
            folder
        };
        let mut out = Self { folder, files: Vec::new(), stays: AtomicBool::new(false) };
        out.files = fill(&out.folder)?;
        Ok(out)
    }

    /// Leaves the folder where it is, because an app runs from it now. The next process looks if it is still so.
    pub fn stay(&self) {
        self.stays.store(true, Ordering::Relaxed);
    }
}

impl Drop for Copies {
    fn drop(&mut self) {
        if self.stays.load(Ordering::Relaxed) {
            return;
        }
        // Nobody can take the name before the folder is gone. What cannot be removed now goes with a later installation.
        let mut needed = NEEDED.lock();
        let _ = std::fs::remove_dir_all(&self.folder);
        needed.retain(|folder| *folder != self.folder);
    }
}

/// The answer of the package manager when a file cannot be written.
pub(crate) fn refusal(path: &Path, error: &io::Error) -> String {
    use io::ErrorKind::{FileTooLarge, QuotaExceeded, StorageFull};
    let is_full = matches!(error.kind(), FileTooLarge | QuotaExceeded | StorageFull);
    let name = if is_full { "INSUFFICIENT_STORAGE" } else { "INTERNAL_ERROR" };
    format!("INSTALL_FAILED_{name}: {}: {error}", path.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A profile of its own, which goes with the test.
    struct Profile(PathBuf);

    impl Profile {
        fn new(name: &str) -> Self {
            Self(std::env::temp_dir().join(format!("bareapk-copies-{name}-{}", std::process::id())))
        }
    }

    impl Drop for Profile {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn write(folder: &Path, text: &str) -> Result<Vec<PathBuf>, String> {
        let file = folder.join("base.apk");
        std::fs::write(&file, text).map_err(|e| refusal(&file, &e))?;
        Ok(vec![file])
    }

    #[test]
    fn packages_at_the_same_time_keep_their_files() {
        let profile = Profile::new("together");
        let install = |name: &str| {
            for i in 0..200 {
                let text = format!("{name} {i}");
                let copies = Copies::make(&profile.0, |_| false, |folder| write(folder, &text)).unwrap();
                std::thread::yield_now();
                assert_eq!(std::fs::read_to_string(&copies.files[0]).unwrap(), text);
            }
        };
        std::thread::scope(|scope| {
            for name in ["server", "tests", "settings"] {
                let install = &install;
                scope.spawn(move || install(name));
            }
        });
        assert_eq!(std::fs::read_dir(profile.0.join(UPDATES)).unwrap().count(), 0);
    }

    #[test]
    fn only_what_nobody_needs_goes() {
        let profile = Profile::new("needed");
        let all = profile.0.join(UPDATES);
        for name in ["left", "runs"] {
            std::fs::create_dir_all(all.join(name)).unwrap();
        }
        let runs = all.join("runs");
        let make = || Copies::make(&profile.0, |f| f == runs, |folder| write(folder, "")).unwrap();
        let waits = make();
        let update = make();
        assert!(!all.join("left").exists() && runs.exists() && waits.files[0].exists());
        update.stay();
        let file = update.files[0].clone();
        drop((waits, update));
        assert!(file.exists());
        assert_eq!(std::fs::read_dir(&all).unwrap().count(), 2);
    }

    #[test]
    fn a_refusal_names_the_file_and_the_reason() {
        let say = |kind| refusal(Path::new("a/base.apk"), &io::Error::from(kind));
        assert!(
            say(io::ErrorKind::StorageFull).starts_with("INSTALL_FAILED_INSUFFICIENT_STORAGE: a/base.apk")
        );
        assert!(say(io::ErrorKind::NotFound).starts_with("INSTALL_FAILED_INTERNAL_ERROR: a/base.apk"));
    }
}
