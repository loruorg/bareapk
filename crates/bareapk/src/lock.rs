//! A profile has one session at a time, because two of them would write over the data of each other.
//!
//! The session holds a lock of the system on a file in the profile. The system takes the lock away when the process ends, also
//! after a crash or a kill, so nothing is left behind that somebody would have to remove.

use std::{
    fs::{File, OpenOptions, TryLockError},
    io::ErrorKind,
    path::Path,
    time::{Duration, Instant},
};

use bareapk_control::{Failure, FailureKind};

use crate::Result;

const FILE: &str = "session.lock";
/// How long the session before this one may take to end.
const PATIENCE: Duration = Duration::from_secs(2);
const PAUSE: Duration = Duration::from_millis(10);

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
        let end = Instant::now() + PATIENCE;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Self(Some(file))),
                Err(TryLockError::WouldBlock) if Instant::now() < end => std::thread::sleep(PAUSE),
                Err(TryLockError::WouldBlock) => {
                    let text = "this profile is in use by another session";
                    return Err(Failure::new(FailureKind::InvalidRequest, text));
                }
                Err(TryLockError::Error(e)) if e.kind() == ErrorKind::Unsupported => return Ok(Self(None)),
                Err(TryLockError::Error(e)) => return Err(failed("lock", &path, e)),
            }
        }
    }

    /// Holds the profile until this process has ended, because threads of the app can still write until then.
    pub fn keep(self) {
        std::mem::forget(self.0);
    }
}
