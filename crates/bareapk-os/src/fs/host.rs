//! A folder or a file of the host as a mount.

use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use parking_lot::{Mutex, RwLock};

use super::case::{self, Cases};
use super::meta::{Entry, Kind, MetaStore};
use super::native::{self, Access, HostStat};
use super::{FileSystem, Found, names};
use crate::Os;
use crate::abi::*;
use crate::clock::Time;
use crate::errno::{Errno, Result};
use crate::file::{DirEntry, FileObject, Io, MapSource, Stat, StatFs};
use crate::fs::memory::BUILT;
use crate::waits::can_wait;

/// How a folder of the host appears to guests.
#[derive(Clone, Debug)]
pub struct HostFolder {
    pub path: PathBuf,
    pub read_only: bool,
    /// The folder belongs to the session alone: names that hosts do not allow, links, permission bits and names that differ
    /// only in case work. Without it the folder shows what the host has, as a memory card does, and finds each file also by a
    /// name in another case.
    pub private: bool,
    pub uid: u32,
    pub gid: u32,
    pub file_mode: u32,
    pub dir_mode: u32,
    /// The time of the last change that all files show in the place of their own.
    pub modified: Option<Time>,
}

impl HostFolder {
    /// Files of the platform: owned by root, never written, and all of one date.
    pub fn read_only(path: impl Into<PathBuf>) -> HostFolder {
        HostFolder {
            path: path.into(),
            read_only: true,
            private: false,
            uid: 0,
            gid: 0,
            file_mode: 0o644,
            dir_mode: 0o755,
            modified: Some(BUILT),
        }
    }

    /// Files of an app: nobody else may read them.
    pub fn private(path: impl Into<PathBuf>, uid: u32) -> HostFolder {
        HostFolder {
            path: path.into(),
            read_only: false,
            private: true,
            uid,
            gid: uid,
            file_mode: 0o600,
            dir_mode: 0o700,
            modified: None,
        }
    }

    /// Shared storage. The group is `media_rw`.
    pub fn shared(path: impl Into<PathBuf>, uid: u32) -> HostFolder {
        HostFolder {
            path: path.into(),
            read_only: false,
            private: false,
            uid,
            gid: 1023,
            file_mode: 0o660,
            dir_mode: 0o770,
            modified: None,
        }
    }
}

pub(crate) struct HostFs {
    folder: HostFolder,
    /// The mounted thing is one file.
    single: bool,
    meta: Option<MetaStore>,
    ignores_case: bool,
    /// Folders whose names were compared with those on the disk.
    known: RwLock<HashMap<String, PathBuf>>,
    cases: Cases,
    append: Mutex<()>,
    dev: u64,
    me: Weak<HostFs>,
}

/// Asks the disk whether `A` and `a` are one file.
fn ignores_case(folder: &Path, may_write: bool) -> bool {
    if !may_write {
        return cfg!(any(windows, target_vendor = "apple"));
    }
    let probe = folder.join(".bareapk-case");
    if std::fs::write(&probe, b"").is_err() {
        return cfg!(any(windows, target_vendor = "apple"));
    }
    let same = std::fs::symlink_metadata(folder.join(".BAREAPK-CASE")).is_ok();
    let _ = std::fs::remove_file(probe);
    same
}

fn has_case(name: &str) -> bool {
    name.bytes().any(|b| b.is_ascii_alphabetic() || b >= 0x80)
}

impl HostFs {
    /// `dev` is the number of the disk of the phone that has the files.
    pub fn new(folder: HostFolder, dev: u64) -> Result<Arc<HostFs>> {
        let is_dir = std::fs::metadata(&folder.path)?.is_dir();
        let private = folder.private && is_dir;
        let meta = if private { Some(MetaStore::open(&folder.path)?) } else { None };
        Ok(Arc::new_cyclic(|me| HostFs {
            single: !is_dir,
            meta,
            ignores_case: private && ignores_case(&folder.path, !folder.read_only),
            known: RwLock::default(),
            cases: Cases::default(),
            append: Mutex::new(()),
            dev,
            me: me.clone(),
            folder,
        }))
    }

    fn is_shared(&self) -> bool {
        !self.folder.private && !self.folder.read_only && !self.single
    }

    /// If two names stand for one file, whose name shall get another case.
    fn is_itself(&self, from: &str, to: &str) -> Result<bool> {
        if !self.is_shared() || from == to || from.to_lowercase() != to.to_lowercase() {
            return Ok(false);
        }
        let ino = |path: &str| Ok::<_, Errno>(self.locate(path)?.1.map(|stat| stat.ino));
        Ok(ino(from)? == ino(to)?)
    }

    fn write_check(&self) -> Result<()> {
        if self.folder.read_only { Err(Errno::EROFS) } else { Ok(()) }
    }

    fn native_stat(&self, path: &Path) -> Result<HostStat> {
        can_wait();
        // The platform folder may be a tree of links that a package manager made. A private folder has none of its own.
        let s = native::stat(path, self.folder.read_only || self.single)?;
        if self.folder.private && s.kind != S_IFREG && s.kind != S_IFDIR { Err(Errno::ENOENT) } else { Ok(s) }
    }

    /// True when the file at `path` really has this name, not one that differs in case.
    fn same_name(&self, path: &Path, name: &str) -> Result<bool> {
        if let Some(real) = native::true_name(path)? {
            return Ok(real == name);
        }
        let parent = path.parent().unwrap_or(path);
        Ok(std::fs::read_dir(parent)?.flatten().any(|e| e.file_name() == name))
    }

    /// The host path of a folder whose guest path is `dir`.
    fn dir(&self, dir: &str) -> Result<PathBuf> {
        if dir.is_empty() {
            return Ok(self.folder.path.clone());
        }
        if !self.folder.private {
            return Ok(self.locate(dir)?.0);
        }
        if let Some(p) = self.known.read().get(dir) {
            return Ok(p.clone());
        }
        let (path, stat) = self.locate(dir)?;
        if stat.ok_or(Errno::ENOENT)?.kind != S_IFDIR {
            return Err(Errno::ENOTDIR);
        }
        self.known.write().insert(dir.to_owned(), path.clone());
        Ok(path)
    }

    /// The host path of a guest path, and what is there. For a missing file it is the path to make it at.
    fn locate(&self, path: &str) -> Result<(PathBuf, Option<HostStat>)> {
        let look = |p: &Path| match self.native_stat(p) {
            Ok(s) => Ok(Some(s)),
            Err(Errno::ENOENT) => Ok(None),
            Err(e) => Err(e),
        };
        if path.is_empty() || !self.folder.private {
            let signs = cfg!(windows) && self.is_shared();
            let own = if signs { names::encode_shared(path) } else { path.into() };
            let mut p = if path.is_empty() { self.folder.path.clone() } else { self.folder.path.join(&*own) };
            let mut found = look(&p)?;
            if cfg!(windows) && found.is_none() {
                self.check_above(&p)?;
            }
            if found.is_none() && case::IS_KEPT && self.is_shared() && !path.is_empty() {
                p = self.cases.path(&self.folder.path, path);
                found = look(&p)?;
            }
            return Ok((p, found));
        }
        let (parent, name) = names::split(path);
        let dir = self.dir(parent)?;
        if name == super::meta::FILE && parent.is_empty() {
            return Err(Errno::ENOENT);
        }
        let plain_name = names::encode(name);
        let plain = dir.join(&*plain_name);
        let found = look(&plain)?;
        if !self.ignores_case || !has_case(name) {
            return Ok((plain, found));
        }
        let Some(meta) = &self.meta else { return Ok((plain, found)) };
        if found.is_some() && self.same_name(&plain, &plain_name)? {
            return Ok((plain, found));
        }
        if found.is_none() && !meta.has_distinct() {
            return Ok((plain, None));
        }
        let other = dir.join(names::encode_distinct(name));
        let there = match look(&other) {
            // This form is the longer one. Where it has no room, nobody has made the file.
            Err(Errno::ENAMETOOLONG) => None,
            there => there?,
        };
        if there.is_some() || found.is_some() { Ok((other, there)) } else { Ok((plain, None)) }
    }

    /// Windows does not say that a path goes through a file. To it, such a path is only missing.
    fn check_above(&self, path: &Path) -> Result<()> {
        let inside = path.ancestors().skip(1).take_while(|above| above.starts_with(&self.folder.path));
        match inside.filter_map(|above| self.native_stat(above).ok()).next() {
            Some(stat) if stat.kind != S_IFDIR => Err(Errno::ENOTDIR),
            _ => Ok(()),
        }
    }

    /// As `locate`, for a file that is about to be made.
    fn locate_new(&self, path: &str) -> Result<PathBuf> {
        let (host, found) = self.locate(path)?;
        if found.is_some() {
            return Err(Errno::EEXIST);
        }
        if let Some(meta) = &self.meta
            && host.as_os_str().as_encoded_bytes().ends_with(b"%")
        {
            meta.set_distinct()?;
        }
        Ok(host)
    }

    fn entry(&self, path: &str) -> Option<Entry> {
        self.meta.as_ref()?.get(path)
    }

    fn fill(&self, h: &HostStat, mode: Option<u32>) -> Stat {
        let dir = h.kind == S_IFDIR;
        let usual = if dir { self.folder.dir_mode } else { self.folder.file_mode };
        Stat {
            dev: self.dev,
            ino: h.ino,
            mode: h.kind | mode.unwrap_or(usual),
            // A folder has its name and `.` in itself, and not all systems count that.
            nlink: h.nlink.max(if dir { 2 } else { 1 }),
            uid: self.folder.uid,
            gid: self.folder.gid,
            rdev: 0,
            size: if dir { 4096 } else { h.size as i64 },
            blksize: 4096,
            blocks: if dir { 8 } else { h.blocks as i64 },
            atime: self.folder.modified.unwrap_or(h.atime),
            mtime: self.folder.modified.unwrap_or(h.mtime),
            ctime: self.folder.modified.unwrap_or(h.ctime),
            is_phone_time: self.folder.modified.is_some(),
        }
    }

    fn special_stat(&self, path: &str, e: &Entry) -> Stat {
        let (kind, size) = match &e.kind {
            Kind::Link(target) => (S_IFLNK, names::to_bytes(target).len()),
            Kind::Fifo => (S_IFIFO, 0),
            _ => (S_IFSOCK, 0),
        };
        // No inode exists for these. The path gives a number that stays the same.
        let ino =
            path.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
        Stat {
            dev: self.dev,
            ino: ino >> 33 | 1 << 31,
            mode: kind | e.mode,
            nlink: 1,
            uid: self.folder.uid,
            gid: self.folder.gid,
            size: size as i64,
            blksize: 4096,
            ..Stat::default()
        }
    }

    fn special(&self, path: &str) -> Option<Entry> {
        self.entry(path).filter(|e| e.kind != Kind::Host)
    }

    /// The folder that gets a new name must be writable for its owner.
    fn check_parent(&self, os: &Os, path: &str) -> Result<()> {
        self.write_check()?;
        let (parent, _) = names::split(path);
        let mode = self.entry(parent).map_or(self.folder.dir_mode, |e| e.mode);
        let folder = Stat { mode, uid: self.folder.uid, gid: self.folder.gid, ..Stat::default() };
        if os.caller().may(&folder, W_OK | X_OK) { Ok(()) } else { Err(Errno::EACCES) }
    }

    fn set_mode(&self, path: &str, mode: u32, dir: bool) -> Result<()> {
        let Some(meta) = &self.meta else { return Ok(()) };
        let usual = if dir { self.folder.dir_mode } else { self.folder.file_mode };
        if mode == usual { meta.remove(path) } else { meta.set(path, Entry { kind: Kind::Host, mode }) }
    }

    fn forget_dirs(&self, path: &str) {
        self.known.write().retain(|p, _| super::below(p, path).is_none());
    }

    fn list(&self, path: &str) -> Result<Vec<DirEntry>> {
        let dir = self.dir(path)?;
        can_wait();
        let mut all = vec![];
        for e in std::fs::read_dir(dir)? {
            let e = e?;
            let host = e.file_name();
            let host = host.to_string_lossy();
            if host == super::meta::FILE && path.is_empty() {
                continue;
            }
            let name = if self.folder.private {
                match names::decode(&host) {
                    Some(n) => n.into_owned(),
                    None => continue,
                }
            } else if cfg!(windows) && self.is_shared() {
                names::decode_shared(&host).into_owned()
            } else {
                host.into_owned()
            };
            let t = e.file_type()?;
            let kind = if t.is_dir() {
                S_IFDIR
            } else if t.is_file() || self.folder.read_only {
                S_IFREG
            } else {
                continue;
            };
            #[cfg(unix)]
            let ino = std::os::unix::fs::DirEntryExt::ino(&e);
            #[cfg(not(unix))]
            let ino = 1;
            all.push(DirEntry { name, ino, kind: (kind >> 12) as u8 });
        }
        if let Some(meta) = &self.meta {
            for (name, e) in meta.children(path) {
                let s = self.special_stat(&names::join(path, &name), &e);
                all.push(DirEntry { name, ino: s.ino, kind: ((s.mode & S_IFMT) >> 12) as u8 });
            }
        }
        Ok(all)
    }
}

impl FileSystem for HostFs {
    fn find(&self, _os: &Os, path: &str) -> Result<Found> {
        if let Some(e) = self.special(path) {
            return Ok(match e.kind {
                Kind::Link(target) => Found::Link(target),
                _ => Found::File,
            });
        }
        if self.known.read().contains_key(path) {
            return Ok(Found::Dir);
        }
        let s = self.locate(path)?.1.ok_or(Errno::ENOENT)?;
        Ok(if s.kind == S_IFDIR { Found::Dir } else { Found::File })
    }

    fn plain(&self) -> bool {
        self.meta.as_ref().is_none_or(|m| !m.has_links())
    }

    fn stat(&self, _os: &Os, path: &str) -> Result<Stat> {
        let entry = self.entry(path);
        if let Some(e) = &entry
            && e.kind != Kind::Host
        {
            return Ok(self.special_stat(path, e));
        }
        let (_, found) = self.locate(path)?;
        Ok(self.fill(&found.ok_or(Errno::ENOENT)?, entry.map(|e| e.mode)))
    }

    fn open(&self, os: &Os, path: &str, flags: i32, mode: u32) -> Result<Box<dyn FileObject>> {
        let write = flags & O_ACCMODE != O_RDONLY && flags & O_PATH == 0;
        if (write || flags & (O_TRUNC | O_CREAT) != 0) && self.folder.read_only {
            return Err(Errno::EROFS);
        }
        let (host, found) = self.locate(path)?;
        let entry = self.entry(path);
        let fs = self.me.upgrade().ok_or(Errno::EIO)?;
        if let Some(s) = found {
            let stat = self.fill(&s, entry.map(|e| e.mode));
            let want = match flags & O_ACCMODE {
                O_RDONLY => R_OK,
                O_WRONLY => W_OK,
                _ => R_OK | W_OK,
            };
            if flags & O_PATH == 0 && !os.caller().may(&stat, want) {
                return Err(Errno::EACCES);
            }
            if s.kind == S_IFDIR {
                return Ok(Box::new(HostDir { fs, path: path.to_owned(), stat }));
            }
            let access = Access {
                read: true,
                write: write || flags & O_TRUNC != 0,
                truncate: flags & O_TRUNC != 0,
                follow: self.folder.read_only || self.single,
                ..Access::default()
            };
            let file = native::open(&host, access)?;
            return Ok(Box::new(HostFile {
                file: Arc::new(file),
                home: Some((fs, path.to_owned())),
                stat,
                writable: write,
            }));
        }
        if flags & O_CREAT == 0 {
            return Err(Errno::ENOENT);
        }
        self.check_parent(os, path)?;
        let host = self.locate_new(path)?;
        let access = Access { read: true, write: true, create: true, exclusive: true, ..Access::default() };
        let file = native::open(&host, access)?;
        self.set_mode(path, mode, false)?;
        let stat = self.fill(&native::stat_file(&file)?, Some(mode));
        Ok(Box::new(HostFile {
            file: Arc::new(file),
            home: Some((fs, path.to_owned())),
            stat,
            writable: write,
        }))
    }

    fn mkdir(&self, os: &Os, path: &str, mode: u32) -> Result<()> {
        self.check_parent(os, path)?;
        native::make_dir(&self.locate_new(path)?)?;
        self.set_mode(path, mode, true)
    }

    fn rmdir(&self, os: &Os, path: &str) -> Result<()> {
        self.check_parent(os, path)?;
        if self.special(path).is_some() {
            return Err(Errno::ENOTDIR);
        }
        let (host, found) = self.locate(path)?;
        if found.ok_or(Errno::ENOENT)?.kind != S_IFDIR {
            return Err(Errno::ENOTDIR);
        }
        if self.meta.as_ref().is_some_and(|m| !m.children(path).is_empty()) {
            return Err(Errno::ENOTEMPTY);
        }
        std::fs::remove_dir(host)?;
        self.forget_dirs(path);
        self.meta.as_ref().map_or(Ok(()), |m| m.remove(path))
    }

    fn unlink(&self, os: &Os, path: &str) -> Result<()> {
        self.check_parent(os, path)?;
        if self.special(path).is_none() {
            let (host, found) = self.locate(path)?;
            if found.ok_or(Errno::ENOENT)?.kind == S_IFDIR {
                return Err(Errno::EISDIR);
            }
            std::fs::remove_file(host)?;
        }
        self.meta.as_ref().map_or(Ok(()), |m| m.remove(path))
    }

    fn rename(&self, os: &Os, from: &str, to: &str, flags: i32) -> Result<()> {
        if flags & RENAME_EXCHANGE != 0 {
            return Err(Errno::EINVAL);
        }
        self.check_parent(os, from)?;
        self.check_parent(os, to)?;
        if self.is_itself(from, to)? {
            let (parent, name) = names::split(to);
            std::fs::rename(self.locate(from)?.0, self.dir(parent)?.join(name))?;
            return Ok(());
        }
        let (from_special, to_special) = (self.special(from), self.special(to));
        if to_special.is_none() {
            let (host, found) = self.locate(to)?;
            match found {
                // Windows does not put a folder in the place of an empty one.
                Some(s) if s.kind == S_IFDIR => {
                    if self.meta.as_ref().is_some_and(|m| !m.children(to).is_empty()) {
                        return Err(Errno::ENOTEMPTY);
                    }
                    std::fs::remove_dir(host)?;
                }
                Some(_) if from_special.is_some() => std::fs::remove_file(host)?,
                _ => {}
            }
        }
        if from_special.is_none() {
            let (host_from, found) = self.locate(from)?;
            found.ok_or(Errno::ENOENT)?;
            let mut host_to = self.locate(to)?.0;
            // A new name that differs only in case finds the file itself. It may take the plain name.
            let (a, b) = (names::split(from), names::split(to));
            if a.0 == b.0 && a.1 != b.1 && a.1.to_lowercase() == b.1.to_lowercase() && self.ignores_case {
                let plain = self.dir(b.0)?.join(&*names::encode(b.1));
                if !host_from.as_os_str().as_encoded_bytes().ends_with(b"%") {
                    host_to = plain;
                }
            }
            if host_to.as_os_str().as_encoded_bytes().ends_with(b"%")
                && let Some(meta) = &self.meta
            {
                meta.set_distinct()?;
            }
            std::fs::rename(host_from, host_to)?;
        }
        self.forget_dirs(from);
        self.forget_dirs(to);
        self.meta.as_ref().map_or(Ok(()), |m| m.rename(from, to))
    }

    fn link(&self, os: &Os, from: &str, to: &str) -> Result<()> {
        self.check_parent(os, to)?;
        let Some(meta) = &self.meta else { return Err(Errno::EPERM) };
        let entry = self.entry(from);
        if self.special(from).is_none() {
            let (host, found) = self.locate(from)?;
            found.ok_or(Errno::ENOENT)?;
            std::fs::hard_link(host, self.locate_new(to)?)?;
        }
        entry.map_or(Ok(()), |e| meta.set(to, e))
    }

    fn symlink(&self, os: &Os, target: &str, path: &str) -> Result<()> {
        self.check_parent(os, path)?;
        let Some(meta) = &self.meta else { return Err(Errno::EPERM) };
        self.dir(names::split(path).0)?;
        meta.set(path, Entry { kind: Kind::Link(target.to_owned()), mode: 0o777 })
    }

    fn mknod(&self, os: &Os, path: &str, mode: u32) -> Result<()> {
        self.check_parent(os, path)?;
        let Some(meta) = &self.meta else { return Err(Errno::EPERM) };
        self.dir(names::split(path).0)?;
        let kind = if mode & S_IFMT == S_IFIFO { Kind::Fifo } else { Kind::Socket };
        meta.set(path, Entry { kind, mode: mode & 0o7777 })
    }

    fn chmod(&self, _os: &Os, path: &str, mode: u32) -> Result<()> {
        self.write_check()?;
        if let (Some(meta), Some(e)) = (&self.meta, self.special(path)) {
            return meta.set(path, Entry { mode, ..e });
        }
        let dir = self.locate(path)?.1.ok_or(Errno::ENOENT)?.kind == S_IFDIR;
        // The shared storage of a phone says yes and changes nothing.
        if self.meta.is_none() { Ok(()) } else { self.set_mode(path, mode, dir) }
    }

    fn attribute(&self, path: &str, name: &str) -> Result<Vec<u8>> {
        self.meta.as_ref().and_then(|m| m.attribute(path, name)).ok_or(Errno::ENODATA)
    }

    fn attributes(&self, path: &str) -> Vec<String> {
        self.meta.as_ref().map(|m| m.attributes(path)).unwrap_or_default()
    }

    fn set_attribute(&self, path: &str, name: &str, value: Option<&[u8]>) -> Result<()> {
        self.write_check()?;
        // The shared storage of a phone has none either.
        self.meta.as_ref().ok_or(Errno::EOPNOTSUPP)?.set_attribute(path, name, value)
    }

    fn utimens(&self, path: &str, atime: Option<Time>, mtime: Option<Time>) -> Result<()> {
        self.write_check()?;
        if self.special(path).is_some() {
            return Ok(());
        }
        native::set_times(&self.locate(path)?.0, atime, mtime)
    }

    fn statfs(&self) -> Result<StatFs> {
        let kind = if self.folder.private { 0xf2f5_2010 } else { 0xef53 };
        Ok(StatFs { kind, flags: 6 | self.folder.read_only as u64, ..native::statfs(&self.folder.path)? })
    }

    fn read_only(&self) -> bool {
        self.folder.read_only
    }

    fn host_path(&self, path: &str) -> Option<PathBuf> {
        if self.special(path).is_some() {
            return None;
        }
        self.locate(path).ok().filter(|(_, found)| found.is_some()).map(|(p, _)| p)
    }
}

/// An open file of the host.
pub(crate) struct HostFile {
    file: Arc<File>,
    home: Option<(Arc<HostFs>, String)>,
    /// From the time of `open`. The host is asked for the fields that change.
    stat: Stat,
    writable: bool,
}

impl HostFile {
    /// A file without a name in any mount, such as shared memory.
    pub fn unnamed(file: Arc<File>, stat: Stat) -> HostFile {
        HostFile { file, home: None, stat, writable: true }
    }

    /// Shared memory never waits for the disk.
    fn can_wait(&self) {
        if self.home.is_some() {
            can_wait();
        }
    }

    /// The file of the host, when a change of it goes to the disk.
    pub(crate) fn on_disk(&self) -> Option<&Arc<File>> {
        self.home.as_ref().map(|_| &self.file)
    }

    /// Writes the contents to the disk, and gives the wait for the journal as work for another thread. It keeps
    /// the file open when the app closes it. None when the system has no such parts.
    pub(crate) fn sync_apart(&self) -> Result<Option<impl FnOnce() -> Result<()> + Send + 'static>> {
        if !native::write_contents(&self.file) {
            return Ok(None);
        }
        let file = self.file.clone();
        Ok(Some(move || native::sync(&file, false)))
    }
}

impl FileObject for HostFile {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn seekable(&self) -> bool {
        true
    }

    fn read_at(&self, buf: &mut [u8], at: u64) -> Result<usize> {
        self.can_wait();
        native::read_at(&self.file, buf, at)
    }

    fn write_at(&self, buf: &[u8], at: u64, append: bool) -> Result<(usize, u64)> {
        self.can_wait();
        let _guard = match &self.home {
            Some((fs, _)) if append => Some(fs.append.lock()),
            _ => None,
        };
        let at = if append { self.file.metadata()?.len() } else { at };
        let n = native::write_at(&self.file, buf, at)?;
        Ok((n, at + n as u64))
    }

    fn stat(&self) -> Result<Stat> {
        let h = native::stat_file(&self.file)?;
        let shown = self.home.as_ref().and_then(|(fs, _)| fs.folder.modified);
        let mode = match &self.home {
            Some((fs, path)) if fs.meta.is_some() => {
                fs.entry(path).map_or(self.stat.mode & 0o7777, |e| e.mode)
            }
            _ => self.stat.mode & 0o7777,
        };
        Ok(Stat {
            ino: h.ino,
            mode: self.stat.mode & S_IFMT | mode,
            nlink: h.nlink,
            size: h.size as i64,
            blocks: h.blocks as i64,
            atime: shown.unwrap_or(h.atime),
            mtime: shown.unwrap_or(h.mtime),
            ctime: shown.unwrap_or(h.ctime),
            is_phone_time: shown.is_some(),
            ..self.stat
        })
    }

    fn ioctl(&self, io: &Io<'_>, request: u32, _value: usize, data: &mut [u8]) -> Result<i32> {
        if request != FIONREAD {
            return Err(Errno::ENOTTY);
        }
        let left = self.file.metadata()?.len().saturating_sub(*io.file.pos.lock());
        let out = data.get_mut(..4).ok_or(Errno::EFAULT)?;
        out.copy_from_slice(&(left.min(i32::MAX as u64) as i32).to_le_bytes());
        Ok(0)
    }

    fn set_len(&self, len: u64) -> Result<()> {
        if !self.writable {
            return Err(Errno::EINVAL);
        }
        self.can_wait();
        Ok(self.file.set_len(len)?)
    }

    fn sync(&self, data_only: bool) -> Result<()> {
        self.can_wait();
        native::sync(&self.file, data_only)
    }

    fn map_source(&self, _os: &Os, _shared: bool) -> Result<MapSource<'_>> {
        Ok(MapSource::Host(&self.file))
    }

    fn set_times(&self, atime: Option<Time>, mtime: Option<Time>) -> Result<()> {
        match &self.home {
            Some((fs, path)) => fs.utimens(path, atime, mtime),
            None => Ok(()),
        }
    }
}

struct HostDir {
    fs: Arc<HostFs>,
    path: String,
    stat: Stat,
}

impl FileObject for HostDir {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn stat(&self) -> Result<Stat> {
        match self.fs.locate(&self.path) {
            Ok((_, Some(h))) => Ok(self.fs.fill(&h, self.fs.entry(&self.path).map(|e| e.mode))),
            _ => Ok(self.stat),
        }
    }

    fn entries(&self) -> Result<Vec<DirEntry>> {
        self.fs.list(&self.path)
    }

    fn set_times(&self, atime: Option<Time>, mtime: Option<Time>) -> Result<()> {
        self.fs.utimens(&self.path, atime, mtime)
    }
}
