//! Files that the phone of a session has, whatever the platform or the computer has at their paths.

use std::path::PathBuf;
use std::sync::Arc;

use crate::errno::{Errno, Result};
use crate::file::{FileObject, Stat, StatFs};
use crate::fs::host::{HostFolder, HostFs};
use crate::fs::memory::MemoryFs;
use crate::fs::{FileSystem, Found, MountPoint};
use crate::{Os, Time};

/// What is at the path of a [`GivenFile`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Given {
    /// A file with this content.
    Bytes(Vec<u8>),
    /// A file of the computer. The guest cannot change it.
    Host(PathBuf),
    /// Nothing, also when the platform has something there.
    Missing,
}

/// A file of the phone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GivenFile {
    /// The whole path.
    pub path: String,
    /// What is there.
    pub what: Given,
    /// The permission bits. Without them everybody may read it.
    pub mode: Option<u32>,
    /// When it was changed last. Without it, now.
    pub modified: Option<Time>,
}

/// The group of files on shared storage.
const MEDIA: u32 = 1023;

/// A path with nothing behind it.
struct Gone;

impl FileSystem for Gone {
    fn find(&self, _: &Os, _: &str) -> Result<Found> {
        Err(Errno::ENOENT)
    }

    fn stat(&self, _: &Os, _: &str) -> Result<Stat> {
        Err(Errno::ENOENT)
    }

    fn open(&self, _: &Os, _: &str, _: i32, _: u32) -> Result<Box<dyn FileObject>> {
        Err(Errno::ENOENT)
    }

    fn is_gone(&self) -> bool {
        true
    }

    fn statfs(&self) -> Result<StatFs> {
        Err(Errno::ENOENT)
    }

    fn type_name(&self) -> &'static str {
        "tmpfs"
    }
}

impl Os {
    /// Gives the phone these files, in the place of those of an earlier call. An error names the path. Each process of a session has to
    /// get them.
    pub fn set_given_files(&self, files: &[GivenFile]) -> std::result::Result<(), (String, Errno)> {
        let mut now = self.given.lock();
        for at in now.drain(..) {
            self.mounts.remove(&at);
        }
        let contents = MemoryFs::new(0o755, 0, 0);
        for file in files {
            let at = self.place_of(&file.path);
            let fs = self.given_file(&contents, &at, file).map_err(|e| (file.path.clone(), e))?;
            let root = if matches!(file.what, Given::Bytes(_)) { at[1..].to_owned() } else { String::new() };
            self.mounts.add(MountPoint { at: at.clone(), fs, root, is_hidden: true });
            now.push(at);
        }
        Ok(())
    }

    /// The path without links. The names of the own process have its number there.
    fn place_of(&self, path: &str) -> String {
        let path = path.trim_end_matches('/');
        let walked = self.walk("", path, false).ok().filter(|place| place.magic.is_none());
        walked.map_or_else(|| path.to_owned(), |place| place.path)
    }

    fn given_file(
        &self,
        contents: &Arc<MemoryFs>,
        at: &str,
        file: &GivenFile,
    ) -> Result<Arc<dyn FileSystem>> {
        if !at.starts_with('/') {
            return Err(Errno::EINVAL);
        }
        // Files of apps belong to the app, and all others to the system.
        let app = self.identity.uid;
        let (uid, gid) = match at.split('/').nth(1) {
            Some("storage") => (app, MEDIA),
            Some("data") if at.starts_with("/data/data/") || at.starts_with("/data/user") => (app, app),
            _ => (0, 0),
        };
        let mode = file.mode.unwrap_or(if uid == 0 { 0o644 } else { 0o660 });
        Ok(match &file.what {
            Given::Missing => Arc::new(Gone),
            Given::Bytes(bytes) => {
                contents.put_given(&at[1..], bytes.clone(), mode, (uid, gid), file.modified)?;
                contents.clone()
            }
            Given::Host(path) => {
                if !path.is_file() {
                    return Err(Errno::ENOENT);
                }
                HostFs::new(HostFolder { uid, gid, file_mode: mode, ..HostFolder::read_only(path) })?
            }
        })
    }
}
