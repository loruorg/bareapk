//! A profile has one session at a time, because two of them would write over the data of each other.
//!
//! The session holds two locks of the system on files in the profile. The system takes them away when the process ends, also
//! after a crash or a kill, so nothing is left behind that somebody would have to remove.
//!
//! It gives up the second lock when it begins to end. To save the state of the app and to get all files to a busy disk can take
//! seconds, and the next session waits for that. As long as the session runs, the next one soon gives up. A file could not say
//! this, because the disk that makes the end slow would also hold up that file.

use std::{
    fs::{File, OpenOptions, TryLockError},
    io::ErrorKind,
    path::Path,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use bareapk_control::{Failure, FailureKind};

use crate::Result;

/// Locked until the process of the session has ended.
const OWNED: &str = "session.lock";
/// Locked until the session begins to end.
const RUNNING: &str = "session.running";
/// How long the session before this one may take until it begins to end, or until the system has cleaned up after a kill.
const PATIENCE: Duration = Duration::from_secs(2);
/// How long a session may take to end.
const LONG_PATIENCE: Duration = Duration::from_secs(12);
const PAUSE: Duration = Duration::from_millis(10);

/// The second lock of this process, which has one session.
static RUNS: Mutex<Option<File>> = Mutex::new(None);

/// Tells the next session of the profile that this one ends.
pub fn ending() {
    if let Some(running) = RUNS.lock().unwrap_or_else(PoisonError::into_inner).take() {
        // A process that the session starts has copies of its files until it has loaded its own program, which takes seconds on a
        // busy computer. Closing the file leaves the lock with such a copy, and this does not.
        let _ = running.unlock();
    }
}

fn failed(action: &str, path: &Path, error: std::io::Error) -> Failure {
    Failure::new(FailureKind::Internal, format!("cannot {action} {}: {error}", path.display()))
}

fn open(path: &Path) -> Result<File> {
    let file = OpenOptions::new().create(true).truncate(false).write(true).open(path);
    file.map_err(|e| failed("open", path, e))
}

/// The right to use a profile. It ends with this value, or with the process after [`keep`](Self::keep).
#[derive(Debug)]
pub struct Lock {
    _owned: File,
}

impl Lock {
    /// Takes the profile for this process. The folder is made if it is not there.
    pub fn take(profile: &Path) -> Result<Self> {
        std::fs::create_dir_all(profile).map_err(|e| failed("make the folder", profile, e))?;
        let path = profile.join(OWNED);
        let (owned, running) = (open(&path)?, open(&profile.join(RUNNING))?);
        let begin = Instant::now();
        loop {
            match owned.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) => {}
                // A disk without locks.
                Err(TryLockError::Error(e)) if e.kind() == ErrorKind::Unsupported => break,
                Err(TryLockError::Error(e)) => return Err(failed("lock", &path, e)),
            }
            let is_ending = running.try_lock_shared().is_ok();
            if is_ending {
                running.unlock().map_err(|e| failed("unlock", &path, e))?;
            }
            if begin.elapsed() >= if is_ending { LONG_PATIENCE } else { PATIENCE } {
                let text = "this profile is in use by another session. A second copy of the app needs a profile of its own, for \
                            example `profile: \"two\"`";
                return Err(Failure::new(FailureKind::InvalidRequest, text));
            }
            std::thread::sleep(PAUSE);
        }
        // Another start can have this lock for the moment in which it looks.
        match running.lock() {
            Err(e) if e.kind() != ErrorKind::Unsupported => return Err(failed("lock", &path, e)),
            _ => {}
        }
        *RUNS.lock().unwrap_or_else(PoisonError::into_inner) = Some(running);
        Ok(Self { _owned: owned })
    }

    /// Holds the profile until this process has ended, because threads of the app can still write until then.
    pub fn keep(self) {
        std::mem::forget(self);
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        ending();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_ends_although_a_child_has_its_files() {
        let folder = tempfile::tempdir().unwrap();
        let lock = Lock::take(folder.path()).unwrap();
        let other = open(&folder.path().join(RUNNING)).unwrap();
        assert!(matches!(other.try_lock_shared(), Err(TryLockError::WouldBlock)));
        let copy = RUNS.lock().unwrap().as_ref().unwrap().try_clone().unwrap();
        drop(lock);
        other.try_lock_shared().unwrap();
        drop(copy);
    }
}
