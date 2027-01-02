//! The folder for what sessions make out of the files of an app: unpacked code and libraries, translations, machine code and
//! images. Nothing in it depends on the data of a profile, so the sessions of all profiles can share it. Then their pages are
//! in the memory of the computer once, and only the very first start of an app is without them.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bareapk_control::{Failure, FailureKind, SessionOptions};
use bareapk_os::patiently;
use sha2::{Digest, Sha256};

/// An app that nobody opened for so long loses its folder.
const KEPT: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// Each session of the app holds this file, and its date says when the last one began. It has the paths of the APKs, a line for
/// each, so that the folder can be found when they are gone.
const USED: &str = "used";
/// The length of the name of a folder.
const NAME: usize = 24;
/// The end of the name of a folder that somebody removes.
const LEAVES: &str = "old";
/// The folder with copies of files that can change.
const COPIES: &str = "copies";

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
    let mut file = patiently(|| File::options().write(true).create(true).truncate(false).open(&used))?;
    if file.metadata()?.len() == 0 {
        // Windows lets nobody write to a file with a shared lock, so this comes first. Without the paths, `forget` does not find
        // the folder, and it goes with its age.
        let _ = file.write_all(paths(apks)?.as_bytes());
    }
    // Somebody who removes the folder now has the lock, or had it and the file is gone.
    file.try_lock_shared()?;
    used.metadata()?;
    // Without a new date the folder can go too early, and the next start makes it again.
    let _ = file.set_modified(SystemTime::now());
    Ok(Made { path, _used: Some(file) })
}

/// Copies files into the folder `made` and gives the copies. They stay for the next start, until the files change.
pub(crate) fn keep(files: &[PathBuf], made: &Path) -> std::io::Result<Vec<PathBuf>> {
    let all = made.join(COPIES);
    let copy = |(number, file): (usize, &PathBuf)| {
        let facts = file.metadata()?;
        let changed = facts.modified()?;
        let time = changed.duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let folder = all.join(format!("{number}-{}-{time}", facts.len()));
        let to = folder.join(file.file_name().unwrap_or_default());
        let is_there = || to.metadata().is_ok_and(|copy| copy.len() == facts.len());
        if !is_there() {
            std::fs::create_dir_all(&folder)?;
            // Another session of the app can do the same at this moment.
            let own = folder.join(format!("{}.new", bareapk_mem::process_id()));
            let mut out = File::create(&own)?;
            std::io::copy(&mut File::open(file)?, &mut out)?;
            // An app can ask when it was installed.
            out.set_modified(changed)?;
            drop(out);
            let named = patiently(|| {
                std::fs::rename(&own, &to).or_else(|e| if is_there() { Ok(()) } else { Err(e) })
            });
            // It is gone when it got its name.
            let _ = std::fs::remove_file(&own);
            named?;
        }
        Ok(to)
    };
    let copies = files.iter().enumerate().map(copy).collect::<std::io::Result<Vec<_>>>()?;
    // In a profile, copies of older files can be left. What cannot go now goes at the next start.
    for folder in std::fs::read_dir(&all)?.flatten().map(|entry| entry.path()) {
        if !copies.iter().any(|copy| copy.starts_with(&folder)) {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
    Ok(copies)
}

fn paths(apks: &[PathBuf]) -> std::io::Result<String> {
    let line = |apk: &PathBuf| Ok(format!("{}\n", std::path::absolute(apk)?.display()));
    apks.iter().map(line).collect()
}

/// Removes what sessions made out of an APK, also out of older files at the same place. The APK itself can be gone. Returns whether
/// there was something. Fails when a session uses it.
pub fn forget(all: &Path, apk: &Path) -> Result<bool, Failure> {
    let failed = |error: std::io::Error| {
        Failure::new(FailureKind::Internal, format!("cannot remove the files of {}: {error}", apk.display()))
    };
    let line = paths(&[apk.to_owned()]).map_err(failed)?;
    let mut found = false;
    for folder in std::fs::read_dir(all).into_iter().flatten().flatten().map(|e| e.path()) {
        let is_of_apk = std::fs::read_to_string(folder.join(USED))
            .is_ok_and(|text| text.split_inclusive('\n').any(|own| own == line));
        if !is_of_apk {
            continue;
        }
        let used = File::open(folder.join(USED)).map_err(failed)?;
        if used.try_lock().is_err() {
            let text = format!("{} runs. Stop the app first", apk.display());
            return Err(Failure::new(FailureKind::InvalidRequest, text));
        }
        remove(&folder, used).map_err(failed)?;
        found = true;
    }
    Ok(found)
}

/// Removes a folder whose lock the caller has. A session that comes now makes a new one.
fn remove(folder: &Path, used: File) -> std::io::Result<()> {
    // Windows does not rename a folder with an open file in it.
    #[cfg(windows)]
    drop(used);
    let leaves = folder.with_extension(LEAVES);
    patiently(|| std::fs::rename(folder, &leaves))?;
    #[cfg(not(windows))]
    drop(used);
    std::fs::remove_dir_all(&leaves)
}

/// Removes the folders of apps that nobody has opened for a long time.
pub(crate) fn remove_unused(all: &Path) {
    remove_older(all, KEPT);
}

fn remove_older(all: &Path, kept: Duration) {
    let is_name =
        |name: &str| name.len() == NAME && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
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
        let _ = remove(&folder, used);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_stays_when_its_file_changes() {
        let root = std::env::temp_dir().join(format!("bareapk-made-copies-{}", bareapk_mem::process_id()));
        std::fs::create_dir_all(&root).unwrap();
        let files = [root.join("app.apk"), root.join("split.apk")];
        files.iter().for_each(|file| std::fs::write(file, b"first").unwrap());
        let first = keep(&files, &root).unwrap();
        assert_eq!(keep(&files, &root).unwrap(), first);
        let time = |file: &PathBuf| file.metadata().unwrap().modified().unwrap();
        assert!(first[0].ends_with("app.apk") && time(&first[0]) == time(&files[0]));
        std::fs::write(&files[0], b"").unwrap();
        assert_eq!(std::fs::read(&first[0]).unwrap(), b"first");
        // The next start takes the new file, and the old copy goes.
        let second = keep(&files, &root).unwrap();
        assert!(second[0] != first[0] && second[1] == first[1] && !first[0].exists());
        assert_eq!(std::fs::read(&second[0]).unwrap(), b"");
        std::fs::remove_dir_all(&root).unwrap();
    }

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

        // Only the folders of this APK go, also when it is gone, and only when no session has them.
        let (one, other) = (Made::of(&options("a")), root.join("b.apk"));
        std::fs::write(&other, b"one").unwrap();
        let mut beside = options("a");
        beside.apks = vec![other.clone(), apk.with_extension("split.apk")];
        std::fs::write(&beside.apks[1], b"split").unwrap();
        let two = Made::of(&beside);
        assert_eq!(forget(&all, &apk).unwrap_err().kind, FailureKind::InvalidRequest);
        let path = one.path.clone();
        drop(one);
        std::fs::remove_file(&apk).unwrap();
        assert!(forget(&all, &apk).unwrap() && !path.exists() && two.path.exists());
        assert!(!forget(&all, &apk).unwrap());
        assert!(!forget(&root.join("none"), &apk).unwrap());
        std::fs::write(&apk, b"one").unwrap();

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
