//! Files that the phone of a session has, whatever the platform or the computer has at their paths.

use std::path::PathBuf;
use std::sync::Arc;

use crate::abi::{IN_CREATE, IN_DELETE, IN_DELETE_SELF};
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
pub(crate) struct Gone;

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

/// Parts of the tree where apps write.
fn is_writable(at: &str) -> bool {
    ["/storage/", "/data/"].iter().any(|part| at.starts_with(part))
}

impl Os {
    /// Gives the phone these files, in the place of those of an earlier call. One that is in both lists stays as it is now. An error
    /// names the path. Each process of a session has to get them.
    pub fn set_given_files(&self, files: &[GivenFile]) -> std::result::Result<(), (String, Errno)> {
        let mut now = self.given.lock();
        let mut old = std::mem::take(&mut *now);
        for (at, _) in old.extract_if(.., |(_, file)| !files.contains(file)) {
            self.mounts.remove(&at);
            self.changed(&at, IN_DELETE, false);
        }
        let new: Vec<_> = files.iter().filter(|file| !old.iter().any(|(_, known)| known == *file)).collect();
        *now = old;
        for file in new {
            let at = self.place_of(&file.path);
            if is_writable(&at) && file.what != Given::Missing {
                self.make_parents(&at);
            }
            let fs = self.given_file(&at, file).map_err(|e| (file.path.clone(), e))?;
            let root = if matches!(file.what, Given::Bytes(_)) { at[1..].to_owned() } else { String::new() };
            self.mounts.add(MountPoint { at: at.clone(), fs, root, is_hidden: true });
            self.changed(&at, IN_CREATE, false);
            now.push((at, file.clone()));
        }
        Ok(())
    }

    /// If the phone has this file of its own, so that no app has made it.
    pub fn is_given(&self, path: &str) -> bool {
        self.mounts.list().iter().any(|m| m.is_hidden && m.at == path)
    }

    /// The folders above a file, so that an app can write beside it. Where that does not work, the file is there without them.
    fn make_parents(&self, at: &str) {
        for (end, _) in at.match_indices('/').skip(1) {
            let _ = self.mkdir(&at[..end], 0o771);
        }
    }

    /// An app deletes a file of the phone. It is gone until the phone gets its files again.
    pub(crate) fn forget_given(&self, at: &str) -> Result<()> {
        if !is_writable(at) {
            return Err(Errno::EROFS);
        }
        self.given.lock().retain(|(known, _)| known != at);
        self.mounts.remove(at);
        // What the app itself had there before the phone did.
        match self.unlink(at) {
            Ok(()) => return Ok(()),
            Err(Errno::ENOENT) => {}
            Err(e) => return Err(e),
        }
        self.changed(at, IN_DELETE, false);
        self.changed_self(at, IN_DELETE_SELF);
        Ok(())
    }

    /// The path without links. The names of the own process have its number there.
    fn place_of(&self, path: &str) -> String {
        let path = path.trim_end_matches('/');
        let walked = self.walk("", path, false).ok().filter(|place| place.magic.is_none());
        walked.map_or_else(|| path.to_owned(), |place| place.path)
    }

    fn given_file(&self, at: &str, file: &GivenFile) -> Result<Arc<dyn FileSystem>> {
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
                let contents = MemoryFs::new(0o755, 0, 0);
                contents.put_given(&at[1..], bytes.clone(), mode, (uid, gid), file.modified)?;
                contents
            }
            Given::Host(path) => {
                if !path.is_file() {
                    return Err(Errno::ENOENT);
                }
                let modified = file.modified;
                HostFs::new(HostFolder {
                    uid,
                    gid,
                    file_mode: mode,
                    modified,
                    ..HostFolder::read_only(path)
                })?
            }
        })
    }
}
