//! A profile has one session at a time, because two of them would write over the data of each other.
//!
//! The session holds a lock of the system on a file in the profile. The system takes the lock away when the process ends, also
//! after a crash or a kill, so nothing is left behind that somebody would have to remove.
//!
//! A session that has to end leaves a mark in the profile first. To save the state of the app and to get all files to a busy disk
//! can take seconds, and the next session waits for that. Without the mark it soon gives up.

use std::{
    fs::{File, OpenOptions, TryLockError},
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::{Duration, Instant},
};

use bareapk_control::{Failure, FailureKind};

use crate::Result;

const FILE: &str = "session.lock";
const MARK: &str = "session.ending";
/// How long the session before this one may take until its mark is there, or until the system has cleaned up after a kill.
const PATIENCE: Duration = Duration::from_secs(2);
/// How long a session with a mark may take.
const LONG_PATIENCE: Duration = Duration::from_secs(12);
const PAUSE: Duration = Duration::from_millis(10);

/// The profile of this process, which has one session.
static OWN: OnceLock<PathBuf> = OnceLock::new();

/// Tells the next session of the profile that this one ends.
pub fn ending() {
    if let Some(profile) = OWN.get() {
        // Without the mark the next session only waits less.
        let _ = std::fs::write(profile.join(MARK), "");
    }
}

/// The right to use a profile. Without a file the disk of the profile has no locks.
#[derive(Debug)]
pub struct Lock(Option<File>);

impl Lock {
    /// Takes the profile for this process. The folder is made if it is not there.
    pub fn take(profile: &Path) -> Result<Self> {
        let failed = |action: &str, path: &Path, error: std::io::Error| {
            Failure::new(FailureKind::Internal, format!("cannot {action} {}: {error}", path.display()))
        };
        std::fs::create_dir_all(profile).map_err(|e| failed("make the folder", profile, e))?;
        let path = profile.join(FILE);
        let file = OpenOptions::new().create(true).truncate(false).write(true).open(&path);
        let file = file.map_err(|e| failed("open", &path, e))?;
        let mark = profile.join(MARK);
        let begin = Instant::now();
        let lock = loop {
            match file.try_lock() {
                Ok(()) => break Self(Some(file)),
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(e)) if e.kind() == ErrorKind::Unsupported => break Self(None),
                Err(TryLockError::Error(e)) => return Err(failed("lock", &path, e)),
            }
            let patience = if mark.exists() { LONG_PATIENCE } else { PATIENCE };
            if begin.elapsed() >= patience {
                let text = "this profile is in use by another session. A second copy of the app needs a profile of its own, for \
                            example `profile: \"two\"`";
                return Err(Failure::new(FailureKind::InvalidRequest, text));
            }
            std::thread::sleep(PAUSE);
        };
        // It belongs to the session before this one.
        match std::fs::remove_file(&mark) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(failed("remove", &mark, e)),
            _ => {}
        }
        let _ = OWN.set(profile.to_owned());
        Ok(lock)
    }

    /// Holds the profile until this process has ended, because threads of the app can still write until then.
    pub fn keep(self) {
        std::mem::forget(self.0);
    }
}
