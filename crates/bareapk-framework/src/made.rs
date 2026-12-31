//! The folder for what sessions make out of the files of an app: unpacked code and libraries, translations, machine code and
//! images. Nothing in it depends on the data of a profile, so the sessions of all profiles can share it. Then their pages are
//! in the memory of the computer once, and only the very first start of an app is without them.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bareapk_control::SessionOptions;
use sha2::{Digest, Sha256};

/// An app that nobody opened for so long loses its folder.
const KEPT: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// Each session of the app holds this file, and its date says when the last one began.
const USED: &str = "used";
/// The length of the name of a folder.
const NAME: usize = 24;
/// The end of the name of a folder that somebody removes.
const LEAVES: &str = "old";

pub(crate) struct Made {
    pub path: PathBuf,
    /// Nobody removes the folder as long as this is open. None in a profile.
    _used: Option<File>,
}

impl Made {
    /// The folder in a profile, or in that of a package of it.
    pub fn in_profile(profile: &Path) -> Made {
        Made { path: profile.join("app"), _used: None }
    }

    /// The shared folder of the app, or that in its profile if there is none that can be used.
    pub fn of(options: &SessionOptions) -> Made {
        let shared = options.made_files.as_deref().and_then(|all| take(all, &options.apks).ok());
        shared.unwrap_or_else(|| Made::in_profile(&options.profile))
    }
}

/// Files with the same place, length and date are the same app. A digest of all bytes would take longer than a start, and the
/// checksums in an APK are what its maker wants them to be.
fn name(apks: &[PathBuf]) -> std::io::Result<String> {
    let mut hash = Sha256::new();
    for apk in apks {
        let path = std::path::absolute(apk)?;
        let facts = path.metadata()?;
        let changed = facts.modified()?.duration_since(UNIX_EPOCH).unwrap_or_default();
        let path = path.as_os_str().as_encoded_bytes();
        hash.update((path.len() as u64).to_le_bytes());
        hash.update(path);
        hash.update(facts.len().to_le_bytes());
        hash.update(changed.as_nanos().to_le_bytes());
    }
    let digest: [u8; 32] = hash.finalize().into();
    Ok(digest[..NAME / 2].iter().map(|b| format!("{b:02x}")).collect())
}

fn take(all: &Path, apks: &[PathBuf]) -> std::io::Result<Made> {
    let path = all.join(name(apks)?);
    let used = path.join(USED);
    std::fs::create_dir_all(&path)?;
    let file = File::options().write(true).create(true).truncate(false).open(&used)?;
    // Somebody who removes the folder now has the lock, or had it and the file is gone.
    file.try_lock_shared()?;
    used.metadata()?;
    // Without a new date the folder can go too early, and the next start makes it again.
    let _ = file.set_modified(SystemTime::now());
    Ok(Made { path, _used: Some(file) })
}

/// Removes the folders of apps that nobody has opened for a long time.
pub(crate) fn remove_unused(all: &Path) {
    remove_older(all, KEPT);
}

fn remove_older(all: &Path, kept: Duration) {
    let is_name = |name: &str| {
        name.len() == NAME && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    };
    for folder in std::fs::read_dir(all).into_iter().flatten().flatten().map(|e| e.path()) {
        if !folder.file_stem().and_then(|n| n.to_str()).is_some_and(is_name) {
            continue;
        }
        // An error leaves files that the next session of this app uses, or that the next round here removes.
        if folder.extension().is_some_and(|e| e == LEAVES) {
            let _ = std::fs::remove_dir_all(&folder);
            continue;
        }
        let Ok(used) = File::open(folder.join(USED)) else { continue };
        let age = used.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if age.is_none_or(|age| age < kept) || used.try_lock().is_err() {
            continue;
        }
        // Windows does not rename a folder with an open file in it.
        #[cfg(windows)]
        drop(used);
        // A session that comes now makes a new folder.
        let leaves = folder.with_extension(LEAVES);
        if std::fs::rename(&folder, &leaves).is_ok() {
            let _ = std::fs::remove_dir_all(&leaves);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_share_a_folder_until_nobody_uses_it() {
        let root = std::env::temp_dir().join(format!("bareapk-made-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let (all, apk) = (root.join("apps"), root.join("a.apk"));
        std::fs::write(&apk, b"one").unwrap();
        let options = |profile: &str| {
            let mut options = SessionOptions::new("", &apk, root.join(profile));
            options.made_files = Some(all.clone());
            options
        };
        let (a, b) = (Made::of(&options("a")), Made::of(&options("b")));
        assert_eq!(a.path, b.path);
        assert!(a.path.starts_with(&all));
        std::fs::write(a.path.join("x"), b"x").unwrap();
        std::fs::create_dir_all(all.join("of somebody else")).unwrap();
        // Both sessions have it, then one, then nobody.
        remove_older(&all, Duration::ZERO);
        drop(a);
        remove_older(&all, Duration::ZERO);
        assert!(b.path.join("x").exists());
        let path = b.path.clone();
        drop(b);
        remove_older(&all, KEPT);
        assert!(path.exists(), "it is new");
        std::fs::create_dir_all(path.with_extension(LEAVES)).unwrap();
        remove_older(&all, Duration::ZERO);
        assert!(!path.with_extension(LEAVES).exists(), "one that somebody began to remove");
        remove_older(&all, Duration::ZERO);
        assert!(!path.exists());
        assert!(all.join("of somebody else").exists());

        // Another file at the same place is another app.
        std::fs::write(&apk, b"other").unwrap();
        assert_ne!(Made::of(&options("a")).path, path);
        // Without a place for all, the profile has it.
        let mut alone = options("a");
        alone.made_files = Some(apk.clone());
        assert_eq!(Made::of(&alone).path, root.join("a/app"));
        alone.made_files = None;
        assert_eq!(Made::of(&alone).path, root.join("a/app"));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
