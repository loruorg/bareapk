//! The files that guests see: mounts, path lookup and the calls that take a path.

mod case;
pub(crate) mod host;
pub(crate) mod memory;
pub(crate) mod meta;
pub mod names;
#[cfg_attr(unix, path = "native_unix.rs")]
#[cfg_attr(windows, path = "native_windows.rs")]
#[cfg_attr(target_os = "wasi", path = "native_web.rs")]
pub(crate) mod native;
pub(crate) mod synthetic;

use std::sync::Arc;

use parking_lot::RwLock;

use crate::Os;
use crate::abi::*;
use crate::clock::Time;
use crate::errno::{Errno, Result};
use crate::fd::Fd;
use crate::file::{DirEntry, FileObject, OpenFile, Stat, StatFs};

/// What a name is.
pub(crate) enum Found {
    Dir,
    File,
    Link(String),
    /// A link of `/proc` that leads to an open file, also when that has no name any more.
    Magic(Arc<OpenFile>),
}

/// The owner of the call, for permission checks.
#[derive(Clone, Copy)]
pub(crate) struct Caller<'a> {
    pub uid: u32,
    pub gid: u32,
    pub groups: &'a [u32],
}

impl Caller<'_> {
    /// `want` is a set of `R_OK`, `W_OK` and `X_OK`.
    pub fn may(&self, stat: &Stat, want: i32) -> bool {
        if self.uid == 0 {
            return true;
        }
        let shift = if stat.uid == self.uid {
            6
        } else if self.groups.contains(&stat.gid) {
            3
        } else {
            0
        };
        (stat.mode >> shift) as i32 & want == want
    }
}

/// One mounted file system. Paths are below the mount, have no `.` or `..`, and no symbolic link before the last name. The
/// root is the empty string.
pub(crate) trait FileSystem: Send + Sync {
    fn find(&self, os: &Os, path: &str) -> Result<Found>;

    /// True when it stands for a path with nothing behind it.
    fn is_gone(&self) -> bool {
        false
    }

    /// True when no symbolic link is anywhere in it, so a path needs no look at each of its folders.
    fn plain(&self) -> bool {
        false
    }

    fn stat(&self, os: &Os, path: &str) -> Result<Stat>;
    /// The last name is no link. `mode` is for a file that `O_CREAT` makes.
    fn open(&self, os: &Os, path: &str, flags: i32, mode: u32) -> Result<Box<dyn FileObject>>;

    fn mkdir(&self, _os: &Os, _path: &str, _mode: u32) -> Result<()> {
        Err(Errno::EROFS)
    }
    fn rmdir(&self, _os: &Os, _path: &str) -> Result<()> {
        Err(Errno::EROFS)
    }
    fn unlink(&self, _os: &Os, _path: &str) -> Result<()> {
        Err(Errno::EROFS)
    }
    fn rename(&self, _os: &Os, _from: &str, _to: &str, _flags: i32) -> Result<()> {
        Err(Errno::EROFS)
    }
    fn link(&self, _os: &Os, _from: &str, _to: &str) -> Result<()> {
        Err(Errno::EROFS)
    }
    fn symlink(&self, _os: &Os, _target: &str, _path: &str) -> Result<()> {
        Err(Errno::EROFS)
    }
    /// Makes a FIFO or a socket name.
    fn mknod(&self, _os: &Os, _path: &str, _mode: u32) -> Result<()> {
        Err(Errno::EROFS)
    }
    fn chmod(&self, _os: &Os, _path: &str, _mode: u32) -> Result<()> {
        Err(Errno::EROFS)
    }
    fn utimens(&self, _path: &str, _atime: Option<Time>, _mtime: Option<Time>) -> Result<()> {
        Err(Errno::EROFS)
    }
    /// An extended attribute.
    fn attribute(&self, _path: &str, _name: &str) -> Result<Vec<u8>> {
        Err(Errno::ENODATA)
    }
    /// The names of all extended attributes.
    fn attributes(&self, _path: &str) -> Vec<String> {
        Vec::new()
    }
    /// Sets an extended attribute, or without a value removes it.
    fn set_attribute(&self, _path: &str, _name: &str, _value: Option<&[u8]>) -> Result<()> {
        Err(Errno::EOPNOTSUPP)
    }
    fn statfs(&self) -> Result<StatFs>;
    fn read_only(&self) -> bool {
        true
    }
    fn host_path(&self, _path: &str) -> Option<std::path::PathBuf> {
        None
    }
    /// The files of the host that lie in a file as they are, one behind the other.
    fn host_parts(&self, _path: &str) -> Vec<std::path::PathBuf> {
        Vec::new()
    }
}

#[derive(Clone)]
pub(crate) struct MountPoint {
    /// Guest path without a slash at its end. The root is the empty string.
    pub at: String,
    pub fs: Arc<dyn FileSystem>,
    /// Folder or file inside of `fs` that is mounted here.
    pub root: String,
    /// A phone has the file without a mount, so `/proc/mounts` does not show this one.
    pub is_hidden: bool,
}

#[derive(Default)]
pub(crate) struct Mounts {
    /// Longest path first.
    list: RwLock<Arc<Vec<MountPoint>>>,
}

fn below<'a>(path: &'a str, dir: &str) -> Option<&'a str> {
    let rest = path.strip_prefix(dir)?;
    if rest.is_empty() { Some("") } else { rest.strip_prefix('/') }
}

impl Mounts {
    pub fn add(&self, new: MountPoint) {
        let mut list = self.list.write();
        let mut all: Vec<MountPoint> = list.iter().filter(|m| m.at != new.at).cloned().collect();
        all.push(new);
        all.sort_by_key(|m| std::cmp::Reverse(m.at.len()));
        *list = Arc::new(all);
    }

    pub fn remove(&self, at: &str) -> bool {
        let mut list = self.list.write();
        let all: Vec<MountPoint> = list.iter().filter(|m| m.at != at).cloned().collect();
        let found = all.len() != list.len();
        *list = Arc::new(all);
        found
    }

    pub fn list(&self) -> Arc<Vec<MountPoint>> {
        self.list.read().clone()
    }
}

/// Where a path leads. `path` is the guest path without links; the root is the empty string.
pub(crate) struct Place {
    pub path: String,
    pub fs: Arc<dyn FileSystem>,
    pub rel: String,
    pub magic: Option<Arc<OpenFile>>,
    /// The path ended in a slash, so it must be a folder.
    pub dir_only: bool,
}

impl Place {
    fn guest_path(&self) -> String {
        if self.path.is_empty() { "/".to_owned() } else { self.path.clone() }
    }
}

/// What a program hears of a file at a path: its disk is that of the phone, also when the file is in memory.
fn on_disk(path: &str, stat: Stat) -> Stat {
    // A file without a name has no disk.
    let is_named = path.starts_with('/') && !path.starts_with("/memfd:");
    if stat.dev == memory::IN_MEMORY && is_named {
        Stat { dev: crate::mounts::device_of(path), ..stat }
    } else {
        stat
    }
}

/// The same for an open file.
pub(crate) fn stat_open(file: &OpenFile) -> Result<Stat> {
    Ok(on_disk(&file.path(), file.object.stat()?))
}

const MAX_LINKS: usize = 40;
/// Folders that each phone mounts without the right to write.
const SYSTEM_PARTS: [&str; 7] = ["/apex", "/odm", "/oem", "/product", "/system", "/system_ext", "/vendor"];

impl Os {
    fn place(&self, mounts: &[MountPoint], path: &str) -> Result<(Arc<dyn FileSystem>, String)> {
        for m in mounts {
            if let Some(rest) = below(path, &m.at) {
                let rel = match (m.root.is_empty(), rest.is_empty()) {
                    (true, _) => rest.to_owned(),
                    (false, true) => m.root.clone(),
                    (false, false) => format!("{}/{rest}", m.root),
                };
                return Ok((m.fs.clone(), rel));
            }
        }
        Err(Errno::ENOENT)
    }

    /// Follows a path from `base`. The last name may be missing. A link as the last name is followed only with `follow`.
    pub(crate) fn walk(&self, base: &str, path: &str, follow: bool) -> Result<Place> {
        if path.is_empty() {
            return Err(Errno::ENOENT);
        }
        if path.len() >= 4096 || path.split('/').any(|n| names::to_bytes(n).len() > 255) {
            return Err(Errno::ENAMETOOLONG);
        }
        let mounts = self.mounts.list();
        let mut at =
            if path.starts_with('/') { String::new() } else { base.trim_end_matches('/').to_owned() };
        let mut todo: Vec<String> = path.split('/').rev().map(str::to_owned).collect();
        let mut dir_only = path.ends_with('/') || path.ends_with("/.") || path == ".";
        let mut links = 0;
        while let Some(name) = todo.pop() {
            match name.as_str() {
                "" | "." => continue,
                ".." => {
                    at.truncate(at.rfind('/').unwrap_or(0));
                    continue;
                }
                _ => {}
            }
            let next = format!("{at}/{name}");
            let last = todo.iter().all(|t| t.is_empty() || t == ".");
            let (fs, rel) = self.place(&mounts, &next)?;
            if last && !follow && !dir_only {
                return Ok(Place { path: next, fs, rel, magic: None, dir_only });
            }
            // Below a file system without links, and with no other mount inside, nothing needs to be looked at.
            if fs.plain() && !todo.iter().any(|t| t == "..") {
                let rest: Vec<&str> =
                    todo.iter().rev().map(String::as_str).filter(|t| !t.is_empty() && *t != ".").collect();
                if rest.is_empty() {
                    return Ok(Place { path: next, fs, rel, magic: None, dir_only });
                }
                let whole = format!("{next}/{}", rest.join("/"));
                if !mounts.iter().any(|m| m.at.len() > next.len() && below(&m.at, &next).is_some()) {
                    let rel = names::join(&rel, &rest.join("/"));
                    return Ok(Place { path: whole, fs, rel, magic: None, dir_only });
                }
            }
            match fs.find(self, &rel) {
                Ok(Found::Dir) => at = next,
                Ok(Found::File) if last => return Ok(Place { path: next, fs, rel, magic: None, dir_only }),
                Ok(Found::File) => return Err(Errno::ENOTDIR),
                Ok(Found::Magic(file)) if last => {
                    return Ok(Place { path: file.path(), fs, rel, magic: Some(file), dir_only });
                }
                Ok(Found::Magic(file)) => at = file.path(),
                Ok(Found::Link(target)) => {
                    links += 1;
                    if links > MAX_LINKS {
                        return Err(Errno::ELOOP);
                    }
                    if last && target.ends_with('/') {
                        dir_only = true;
                    }
                    if target.starts_with('/') {
                        at.clear();
                    }
                    todo.extend(target.split('/').rev().map(str::to_owned));
                }
                Err(Errno::ENOENT) if last => {
                    return Ok(Place { path: next, fs, rel, magic: None, dir_only });
                }
                // A mount inside a folder that does not exist by itself, such as `/data/app`.
                Err(Errno::ENOENT) if mounts.iter().any(|m| below(&m.at, &next).is_some()) => at = next,
                Err(e) => return Err(e),
            }
        }
        let (fs, rel) = self.place(&mounts, &at)?;
        Ok(Place { path: at, fs, rel, magic: None, dir_only: true })
    }

    /// The folder that relative paths start from.
    fn base_of(&self, dir: Fd, path: &str) -> Result<String> {
        if path.starts_with('/') {
            return Ok(String::new());
        }
        if dir == AT_FDCWD {
            return Ok(self.cwd.lock().clone());
        }
        let file = self.file(dir)?;
        if !file.object.stat()?.is_dir() {
            return Err(Errno::ENOTDIR);
        }
        Ok(file.path())
    }

    pub(crate) fn walk_at(&self, dir: Fd, path: &str, follow: bool) -> Result<Place> {
        let base = self.base_of(dir, path)?;
        self.walk(&base, path, follow)
    }

    pub fn umask(&self, mask: Option<u32>) -> u32 {
        use std::sync::atomic::Ordering;
        match mask {
            Some(m) => self.umask.swap(m & 0o777, Ordering::Relaxed),
            None => self.umask.load(Ordering::Relaxed),
        }
    }

    /// Opens a path. Flags are the `O_*` values of `abi`.
    pub fn open(&self, path: impl AsRef<[u8]>, flags: i32, mode: u32) -> Result<Fd> {
        self.openat(AT_FDCWD, path, flags, mode)
    }

    pub fn openat(&self, dir: Fd, path: impl AsRef<[u8]>, flags: i32, mode: u32) -> Result<Fd> {
        let file = self.open_file(dir, &names::from_bytes(path.as_ref()), flags, mode)?;
        self.install(file, flags & O_CLOEXEC != 0)
    }

    pub(crate) fn open_file(&self, dir: Fd, path: &str, flags: i32, mode: u32) -> Result<Arc<OpenFile>> {
        if flags & O_TMPFILE == O_TMPFILE {
            return Err(Errno::EOPNOTSUPP);
        }
        const TRIES: usize = 8;
        for _ in 1..TRIES {
            match self.try_open(dir, path, flags, mode) {
                // Another thread has made the file after this one did not find it. Now both use it.
                Err(Errno::EEXIST) if flags & (O_CREAT | O_EXCL) == O_CREAT => {}
                done => return done,
            }
        }
        self.try_open(dir, path, flags, mode)
    }

    fn try_open(&self, dir: Fd, path: &str, flags: i32, mode: u32) -> Result<Arc<OpenFile>> {
        let exclusive = flags & (O_CREAT | O_EXCL) == O_CREAT | O_EXCL;
        let place = self.walk_at(dir, path, flags & O_NOFOLLOW == 0 && !exclusive)?;
        if let Some(file) = &place.magic {
            return self.reopen(file, flags);
        }
        let found = place.fs.find(self, &place.rel);
        match &found {
            Ok(Found::Link(_) | Found::Magic(_)) if exclusive => return Err(Errno::EEXIST),
            Ok(Found::Link(_) | Found::Magic(_)) if flags & O_PATH == 0 => return Err(Errno::ELOOP),
            Ok(Found::File) if place.dir_only || flags & O_DIRECTORY != 0 => return Err(Errno::ENOTDIR),
            Ok(_) if exclusive => return Err(Errno::EEXIST),
            Ok(Found::Dir) if flags & O_ACCMODE != O_RDONLY || flags & O_CREAT != 0 => {
                return Err(Errno::EISDIR);
            }
            Err(Errno::ENOENT) if place.dir_only && flags & O_CREAT != 0 => return Err(Errno::EISDIR),
            Err(Errno::ENOENT) if self.has_mounts_below(&place.path) => {}
            Err(e) if *e != Errno::ENOENT || flags & O_CREAT == 0 => return Err(*e),
            _ => {}
        }
        if matches!(found, Ok(Found::Dir)) && flags & O_PATH == 0 {
            crate::context::check_list(self.caller().uid, &place.path)?;
        }
        let created = found.is_err();
        if created && self.has_mounts_below(&place.path) {
            // A folder that is there only for what lies in it.
            let (inner, path) = (Box::new(Hollow), place.guest_path());
            return match flags & (O_ACCMODE | O_CREAT) {
                O_RDONLY => {
                    let folder = MountedDir { inner, path: path.clone(), os: self.me.clone() };
                    Ok(OpenFile::new(self, Box::new(folder), flags, path))
                }
                _ => Err(Errno::EISDIR),
            };
        }
        let mode = mode & 0o7777 & !self.umask(None);
        let object = match place.fs.stat(self, &place.rel) {
            Ok(s) if s.mode & S_IFMT == S_IFIFO && flags & O_PATH == 0 => {
                self.open_fifo(&place.path, flags)?
            }
            Ok(s) if s.mode & S_IFMT == S_IFSOCK && flags & O_PATH == 0 => return Err(Errno::ENXIO),
            _ => place.fs.open(self, &place.rel, flags, mode)?,
        };
        let is_dir = matches!(found, Ok(Found::Dir));
        let path = place.guest_path();
        let file = if is_dir {
            let object = Box::new(MountedDir { inner: object, path: path.clone(), os: self.me.clone() });
            OpenFile::new(self, object, flags, path)
        } else {
            OpenFile::new(self, object, flags, path)
        };
        if created {
            self.changed(&place.path, IN_CREATE, false);
        } else if flags & O_TRUNC != 0 && !is_dir {
            self.changed(&place.path, IN_MODIFY, false);
        }
        self.changed(&place.path, IN_OPEN, is_dir);
        Ok(file)
    }

    /// Opens what a link in `/proc/self/fd` leads to. The new file has its own position.
    fn reopen(&self, file: &Arc<OpenFile>, flags: i32) -> Result<Arc<OpenFile>> {
        if file.object.queue().is_some() || file.object.map_source(self, false).is_err() {
            // Pipes and terminals: the same object. Linux would make a second end, which nobody can tell apart.
            return Ok(file.clone());
        }
        match self.open_file(AT_FDCWD, &file.path(), flags & !(O_CREAT | O_EXCL), 0) {
            Ok(new) if new.object.stat()?.ino == file.object.stat()?.ino => Ok(new),
            _ => match file.object.map_source(self, false)? {
                crate::file::MapSource::Host(host) => {
                    let object = host::HostFile::unnamed(host.clone(), file.object.stat()?);
                    if flags & O_TRUNC != 0 {
                        object.set_len(0)?;
                    }
                    Ok(OpenFile::new(self, Box::new(object), flags, file.path()))
                }
                _ => Ok(file.clone()),
            },
        }
    }

    pub fn stat(&self, path: impl AsRef<[u8]>) -> Result<Stat> {
        self.fstatat(AT_FDCWD, path, 0)
    }

    pub fn lstat(&self, path: impl AsRef<[u8]>) -> Result<Stat> {
        self.fstatat(AT_FDCWD, path, AT_SYMLINK_NOFOLLOW)
    }

    pub fn fstatat(&self, dir: Fd, path: impl AsRef<[u8]>, flags: i32) -> Result<Stat> {
        let path = names::from_bytes(path.as_ref());
        if path.is_empty() && flags & AT_EMPTY_PATH != 0 {
            return if dir == AT_FDCWD { self.stat(".") } else { self.fstat(dir) };
        }
        let place = self.walk_at(dir, &path, flags & AT_SYMLINK_NOFOLLOW == 0)?;
        self.stat_place(&place)
    }

    fn stat_place(&self, place: &Place) -> Result<Stat> {
        if let Some(file) = &place.magic {
            return stat_open(file).map(|stat| self.by_clock(stat));
        }
        let stat = match place.fs.stat(self, &place.rel) {
            Err(Errno::ENOENT) if self.has_mounts_below(&place.path) => memory::folder_at(&place.path, 0o755),
            other => other?,
        };
        if place.dir_only && !stat.is_dir() {
            return Err(Errno::ENOTDIR);
        }
        Ok(self.by_clock(on_disk(&place.guest_path(), stat)))
    }

    pub(crate) fn has_mounts_below(&self, path: &str) -> bool {
        let is_below = |m: &MountPoint| m.at.len() > path.len() && below(&m.at, path).is_some();
        self.mounts.list().iter().any(|m| is_below(m) && !m.fs.is_gone())
    }

    /// `access`. `mode` is `F_OK` or a set of `R_OK`, `W_OK`, `X_OK`.
    pub fn access(&self, path: impl AsRef<[u8]>, mode: i32) -> Result<()> {
        self.faccessat(AT_FDCWD, path, mode, 0)
    }

    pub fn faccessat(&self, dir: Fd, path: impl AsRef<[u8]>, mode: i32, flags: i32) -> Result<()> {
        if mode & !(R_OK | W_OK | X_OK) != 0 {
            return Err(Errno::EINVAL);
        }
        let place = self.walk_at(dir, &names::from_bytes(path.as_ref()), flags & AT_SYMLINK_NOFOLLOW == 0)?;
        let stat = self.stat_place(&place)?;
        if mode & W_OK != 0 && place.fs.read_only() && matches!(stat.mode & S_IFMT, S_IFREG | S_IFDIR) {
            return Err(if self.caller().may(&stat, W_OK) { Errno::EROFS } else { Errno::EACCES });
        }
        if self.caller().may(&stat, mode) { Ok(()) } else { Err(Errno::EACCES) }
    }

    /// The names of a folder, without `.` and `..`.
    pub fn read_dir(&self, path: impl AsRef<[u8]>) -> Result<Vec<DirEntry>> {
        let path = names::from_bytes(path.as_ref());
        let file = self.open_file(AT_FDCWD, &path, O_RDONLY | O_DIRECTORY, 0)?;
        file.object.entries()
    }

    pub fn mkdir(&self, path: impl AsRef<[u8]>, mode: u32) -> Result<()> {
        self.mkdirat(AT_FDCWD, path, mode)
    }

    pub fn mkdirat(&self, dir: Fd, path: impl AsRef<[u8]>, mode: u32) -> Result<()> {
        let path = names::from_bytes(path.as_ref());
        let place = self.walk_at(dir, path.trim_end_matches('/'), false).map_err(|e| {
            if path.trim_matches('/').is_empty() && !path.is_empty() { Errno::EEXIST } else { e }
        })?;
        match self.stat_place(&place) {
            Ok(_) => return Err(Errno::EEXIST),
            Err(Errno::ENOENT) => {}
            Err(e) => return Err(e),
        }
        place.fs.mkdir(self, &place.rel, mode & 0o7777 & !self.umask(None))?;
        self.changed(&place.path, IN_CREATE, true);
        Ok(())
    }

    pub fn unlink(&self, path: impl AsRef<[u8]>) -> Result<()> {
        self.unlinkat(AT_FDCWD, path, 0)
    }

    pub fn rmdir(&self, path: impl AsRef<[u8]>) -> Result<()> {
        self.unlinkat(AT_FDCWD, path, AT_REMOVEDIR)
    }

    /// `remove` of the C library: a file, a link or an empty folder.
    pub fn remove(&self, path: impl AsRef<[u8]>) -> Result<()> {
        match self.unlink(path.as_ref()) {
            Err(Errno::EISDIR) => self.rmdir(path),
            other => other,
        }
    }

    pub fn unlinkat(&self, dir: Fd, path: impl AsRef<[u8]>, flags: i32) -> Result<()> {
        let path = names::from_bytes(path.as_ref());
        let folder = flags & AT_REMOVEDIR != 0;
        if folder && (path == "." || path.ends_with("/.")) {
            return Err(Errno::EINVAL);
        }
        let place = self.walk_at(dir, if folder { path.trim_end_matches('/') } else { &path }, false)?;
        if let Some(mount) = self.mounts.list().iter().find(|m| m.at == place.path) {
            return match mount.is_hidden && !folder {
                true if mount.fs.is_gone() => Err(Errno::ENOENT),
                true => self.forget_given(&place.path),
                false => Err(Errno::EBUSY),
            };
        }
        if folder {
            if self.has_mounts_below(&place.path) {
                return Err(Errno::ENOTEMPTY);
            }
            place.fs.rmdir(self, &place.rel)?;
        } else {
            if place.dir_only {
                return Err(if self.stat_place(&place)?.is_dir() { Errno::EISDIR } else { Errno::ENOTDIR });
            }
            place.fs.unlink(self, &place.rel)?;
        }
        self.changed(&place.path, IN_DELETE, folder);
        self.changed_self(&place.path, IN_DELETE_SELF);
        Ok(())
    }

    pub fn rename(&self, from: impl AsRef<[u8]>, to: impl AsRef<[u8]>) -> Result<()> {
        self.renameat2(AT_FDCWD, from, AT_FDCWD, to, 0)
    }

    pub fn renameat2(
        &self,
        from_dir: Fd,
        from: impl AsRef<[u8]>,
        to_dir: Fd,
        to: impl AsRef<[u8]>,
        flags: i32,
    ) -> Result<()> {
        let (from, to) = (names::from_bytes(from.as_ref()), names::from_bytes(to.as_ref()));
        let a = self.walk_at(from_dir, from.trim_end_matches('/'), false)?;
        let b = self.walk_at(to_dir, to.trim_end_matches('/'), false)?;
        let stat = self.stat_place(&a)?;
        if (from.ends_with('/') || to.ends_with('/')) && !stat.is_dir() {
            return Err(Errno::ENOTDIR);
        }
        let mounts = self.mounts.list();
        if let Some(mount) = mounts.iter().find(|m| m.at == a.path || m.at == b.path) {
            // A program copies a file that is on another disk.
            return Err(if mount.is_hidden { Errno::EXDEV } else { Errno::EBUSY });
        }
        if !Arc::ptr_eq(&a.fs, &b.fs) {
            return Err(Errno::EXDEV);
        }
        if below(&b.path, &a.path).is_some_and(|r| !r.is_empty()) {
            return Err(Errno::EINVAL);
        }
        let old = self.stat_place(&b);
        match &old {
            Ok(_) if flags & RENAME_NOREPLACE != 0 => return Err(Errno::EEXIST),
            Ok(o) if o.ino == stat.ino && o.dev == stat.dev && a.rel == b.rel => return Ok(()),
            Ok(o) if o.is_dir() && !stat.is_dir() => return Err(Errno::EISDIR),
            Ok(o) if !o.is_dir() && stat.is_dir() => return Err(Errno::ENOTDIR),
            _ => {}
        }
        a.fs.rename(self, &a.rel, &b.rel, flags)?;
        self.moved(&a.path, &b.path, stat.is_dir());
        Ok(())
    }

    pub fn link(&self, from: impl AsRef<[u8]>, to: impl AsRef<[u8]>) -> Result<()> {
        self.linkat(AT_FDCWD, from, AT_FDCWD, to, 0)
    }

    pub fn linkat(
        &self,
        from_dir: Fd,
        from: impl AsRef<[u8]>,
        to_dir: Fd,
        to: impl AsRef<[u8]>,
        flags: i32,
    ) -> Result<()> {
        let from = names::from_bytes(from.as_ref());
        let a = self.walk_at(from_dir, &from, flags & AT_SYMLINK_FOLLOW != 0)?;
        let b = self.walk_at(to_dir, &names::from_bytes(to.as_ref()), false)?;
        if self.stat_place(&a)?.is_dir() {
            return Err(Errno::EPERM);
        }
        if self.stat_place(&b).is_ok() {
            return Err(Errno::EEXIST);
        }
        if !Arc::ptr_eq(&a.fs, &b.fs) {
            return Err(Errno::EXDEV);
        }
        a.fs.link(self, &a.rel, &b.rel)?;
        self.changed(&b.path, IN_CREATE, false);
        Ok(())
    }

    pub fn symlink(&self, target: impl AsRef<[u8]>, path: impl AsRef<[u8]>) -> Result<()> {
        self.symlinkat(target, AT_FDCWD, path)
    }

    pub fn symlinkat(&self, target: impl AsRef<[u8]>, dir: Fd, path: impl AsRef<[u8]>) -> Result<()> {
        let target = names::from_bytes(target.as_ref());
        if target.is_empty() {
            return Err(Errno::ENOENT);
        }
        let place = self.walk_at(dir, &names::from_bytes(path.as_ref()), false)?;
        if self.stat_place(&place).is_ok() {
            return Err(Errno::EEXIST);
        }
        place.fs.symlink(self, &target, &place.rel)?;
        self.changed(&place.path, IN_CREATE, false);
        Ok(())
    }

    /// The target of a symbolic link, as bytes of a path.
    pub fn readlink(&self, path: impl AsRef<[u8]>) -> Result<Vec<u8>> {
        self.readlinkat(AT_FDCWD, path)
    }

    pub fn readlinkat(&self, dir: Fd, path: impl AsRef<[u8]>) -> Result<Vec<u8>> {
        let place = self.walk_at(dir, &names::from_bytes(path.as_ref()), false)?;
        match place.fs.find(self, &place.rel)? {
            Found::Link(target) => Ok(names::to_bytes(&target).into_owned()),
            Found::Magic(file) => {
                const GONE: &str = " (deleted)";
                let mut path = file.path();
                let is_gone = || file.object.stat().is_ok_and(|stat| stat.nlink == 0);
                if path.starts_with('/') && !path.ends_with(GONE) && is_gone() {
                    path += GONE;
                }
                Ok(names::to_bytes(&path).into_owned())
            }
            _ => Err(Errno::EINVAL),
        }
    }

    pub fn mkfifo(&self, path: impl AsRef<[u8]>, mode: u32) -> Result<()> {
        self.mknodat(AT_FDCWD, path, S_IFIFO | mode & 0o7777)
    }

    /// Makes a FIFO, an empty file or a socket name. Apps may not make devices.
    pub fn mknodat(&self, dir: Fd, path: impl AsRef<[u8]>, mode: u32) -> Result<()> {
        let kind = mode & S_IFMT;
        let path = path.as_ref();
        if kind == S_IFREG || kind == 0 {
            return self.close(self.openat(dir, path, O_CREAT | O_EXCL | O_WRONLY, mode)?);
        }
        if kind != S_IFIFO && kind != S_IFSOCK {
            return Err(Errno::EPERM);
        }
        let place = self.walk_at(dir, &names::from_bytes(path), false)?;
        if self.stat_place(&place).is_ok() {
            return Err(Errno::EEXIST);
        }
        place.fs.mknod(self, &place.rel, kind | mode & 0o7777 & !self.umask(None))?;
        self.changed(&place.path, IN_CREATE, false);
        Ok(())
    }

    pub fn chmod(&self, path: impl AsRef<[u8]>, mode: u32) -> Result<()> {
        self.fchmodat(AT_FDCWD, path, mode)
    }

    pub fn fchmodat(&self, dir: Fd, path: impl AsRef<[u8]>, mode: u32) -> Result<()> {
        let place = self.walk_at(dir, &names::from_bytes(path.as_ref()), true)?;
        self.chmod_place(&place, mode)
    }

    pub fn fchmod(&self, fd: Fd, mode: u32) -> Result<()> {
        let path = self.file(fd)?.path();
        if !path.starts_with('/') {
            return Ok(());
        }
        self.chmod_place(&self.walk("", &path, true)?, mode)
    }

    fn chmod_place(&self, place: &Place, mode: u32) -> Result<()> {
        let stat = self.stat_place(place)?;
        let uid = self.caller().uid;
        if !place.fs.read_only() && uid != 0 && stat.uid != uid {
            return Err(Errno::EPERM);
        }
        place.fs.chmod(self, &place.rel, mode & 0o7777)?;
        self.changed(&place.path, IN_ATTRIB, stat.is_dir());
        Ok(())
    }

    /// Apps may only "change" the owner to what it is.
    pub fn fchownat(&self, dir: Fd, path: impl AsRef<[u8]>, uid: u32, gid: u32, flags: i32) -> Result<()> {
        let stat = self.fstatat(dir, path, flags & (AT_SYMLINK_NOFOLLOW | AT_EMPTY_PATH))?;
        self.may_own(&stat, uid, gid)
    }

    pub fn fchown(&self, fd: Fd, uid: u32, gid: u32) -> Result<()> {
        let stat = self.fstat(fd)?;
        self.may_own(&stat, uid, gid)
    }

    fn may_own(&self, stat: &Stat, uid: u32, gid: u32) -> Result<()> {
        let same = |new: u32, old: u32| new == u32::MAX || new == old;
        let caller = self.caller();
        if caller.uid == 0
            || same(uid, stat.uid)
                && (same(gid, stat.gid) || stat.uid == caller.uid && caller.groups.contains(&gid))
        {
            return Ok(());
        }
        Err(Errno::EPERM)
    }

    /// `utimensat`. `None` leaves a time as it is.
    pub fn utimensat(
        &self,
        dir: Fd,
        path: impl AsRef<[u8]>,
        atime: Option<Time>,
        mtime: Option<Time>,
        flags: i32,
    ) -> Result<()> {
        let path = names::from_bytes(path.as_ref());
        let place = self.walk_at(dir, &path, flags & AT_SYMLINK_NOFOLLOW == 0)?;
        self.stat_place(&place)?;
        place.fs.utimens(&place.rel, self.by_host(atime), self.by_host(mtime))?;
        self.changed(&place.path, IN_ATTRIB, false);
        Ok(())
    }

    pub fn truncate(&self, path: impl AsRef<[u8]>, len: i64) -> Result<()> {
        let fd = self.open(path, O_WRONLY | O_CLOEXEC, 0)?;
        let result = self.ftruncate(fd, len);
        self.close(fd)?;
        result
    }

    pub fn statfs(&self, path: impl AsRef<[u8]>) -> Result<StatFs> {
        let place = self.walk_at(AT_FDCWD, &names::from_bytes(path.as_ref()), true)?;
        self.stat_place(&place)?;
        let mut own = place.fs.statfs()?;
        let path = place.guest_path();
        if own.blocks > 0 {
            return Ok(self.as_on_phone(&path, own));
        }
        // Nobody writes to the parts of a system image.
        own.flags |= u64::from(SYSTEM_PARTS.iter().any(|part| below(&path, part).is_some()));
        Ok(self.as_on_phone(&path, self.disk_around(&place.path).unwrap_or(own)))
    }

    /// The disk behind a folder such as `/data` that is only a name above folders of the host. On a phone they are all on the
    /// same one. The root of a phone is on the disk of the system.
    fn disk_around(&self, path: &str) -> Option<StatFs> {
        let first = path.split('/').find(|name| !name.is_empty()).unwrap_or("system");
        let top = format!("/{first}");
        let mounts = self.mounts.list();
        let disks = mounts.iter().filter(|m| below(&m.at, &top).is_some_and(|rest| !rest.is_empty()));
        let disks = disks.filter_map(|m| m.fs.statfs().ok()).filter(|s| s.blocks > 0);
        // A folder that can be written says more than one of the platform.
        disks.min_by_key(|s| s.flags & 1)
    }

    pub fn fstatfs(&self, fd: Fd) -> Result<StatFs> {
        let path = self.file(fd)?.path();
        if path.starts_with('/') { self.statfs(path) } else { Ok(memory::empty_statfs()) }
    }

    /// The path without links. Every name must exist.
    pub fn realpath(&self, path: impl AsRef<[u8]>) -> Result<Vec<u8>> {
        let place = self.walk_at(AT_FDCWD, &names::from_bytes(path.as_ref()), true)?;
        self.stat_place(&place)?;
        Ok(names::to_bytes(&place.guest_path()).into_owned())
    }

    pub fn getcwd(&self) -> Vec<u8> {
        let cwd = self.cwd.lock();
        if cwd.is_empty() { b"/".to_vec() } else { names::to_bytes(&cwd).into_owned() }
    }

    pub fn chdir(&self, path: impl AsRef<[u8]>) -> Result<()> {
        let place = self.walk_at(AT_FDCWD, &names::from_bytes(path.as_ref()), true)?;
        if !self.stat_place(&place)?.is_dir() {
            return Err(Errno::ENOTDIR);
        }
        *self.cwd.lock() = place.path;
        Ok(())
    }

    pub fn fchdir(&self, fd: Fd) -> Result<()> {
        self.chdir(self.file(fd)?.path())
    }

    /// The place of a file whose attributes are asked. A last symbolic link is followed only on demand.
    fn attribute_place(&self, path: &[u8], follow: bool) -> Result<Place> {
        let place = self.walk_at(AT_FDCWD, &names::from_bytes(path), follow)?;
        self.stat_place(&place)?;
        Ok(place)
    }

    /// Gives an extended attribute a value. `flags` are `XATTR_CREATE` and `XATTR_REPLACE`.
    pub fn setxattr(
        &self,
        path: impl AsRef<[u8]>,
        name: &str,
        value: &[u8],
        flags: i32,
        follow: bool,
    ) -> Result<()> {
        let place = self.attribute_place(path.as_ref(), follow)?;
        check_attribute(name)?;
        let exists = place.fs.attribute(&place.rel, name).is_ok();
        match (flags & XATTR_CREATE != 0, flags & XATTR_REPLACE != 0) {
            (true, _) if exists => return Err(Errno::EEXIST),
            (_, true) if !exists => return Err(Errno::ENODATA),
            _ => {}
        }
        place.fs.set_attribute(&place.rel, name, Some(value))
    }

    pub fn removexattr(&self, path: impl AsRef<[u8]>, name: &str, follow: bool) -> Result<()> {
        let place = self.attribute_place(path.as_ref(), follow)?;
        check_attribute(name)?;
        place.fs.attribute(&place.rel, name)?;
        place.fs.set_attribute(&place.rel, name, None)
    }

    /// The names of the attributes of a file.
    pub fn listxattr(&self, path: impl AsRef<[u8]>, follow: bool) -> Result<Vec<String>> {
        let place = self.attribute_place(path.as_ref(), follow)?;
        Ok(place.fs.attributes(&place.rel).into_iter().chain(["security.selinux".to_owned()]).collect())
    }

    /// Android labels files for SELinux. Other attributes are those that somebody has set.
    pub fn getxattr(&self, path: impl AsRef<[u8]>, name: &str, follow: bool) -> Result<Vec<u8>> {
        let place = self.attribute_place(path.as_ref(), follow)?;
        if name != "security.selinux" {
            return place.fs.attribute(&place.rel, name);
        }
        let label = match place.path.split('/').nth(1) {
            Some("data") if place.path.starts_with("/data/app") => "u:object_r:apk_data_file:s0",
            Some("data") => "u:object_r:app_data_file:s0:c512,c768",
            Some("system") => "u:object_r:system_file:s0",
            Some("storage" | "mnt") => "u:object_r:fuse:s0",
            _ => "u:object_r:rootfs:s0",
        };
        Ok(label.as_bytes().iter().copied().chain([0]).collect())
    }
}

/// `XATTR_CREATE` and `XATTR_REPLACE`.
const XATTR_CREATE: i32 = 1;
const XATTR_REPLACE: i32 = 2;

/// An app may only write attributes of its own kind.
fn check_attribute(name: &str) -> Result<()> {
    match name.split_once('.') {
        Some(("user", rest)) if !rest.is_empty() && name.len() <= 255 => Ok(()),
        Some(("user", rest)) if !rest.is_empty() => Err(Errno::ERANGE),
        Some(("security" | "trusted" | "system", _)) => Err(Errno::EPERM),
        _ => Err(Errno::EOPNOTSUPP),
    }
}

/// What a file system has of a folder that exists only for the mounts inside.
struct Hollow;

impl FileObject for Hollow {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn read(&self, _io: &crate::file::Io<'_>, _buf: &mut [u8]) -> Result<usize> {
        Err(Errno::EISDIR)
    }

    fn read_at(&self, _buf: &mut [u8], _at: u64) -> Result<usize> {
        Err(Errno::EISDIR)
    }

    fn stat(&self) -> Result<Stat> {
        Ok(memory::folder_stat(0o755))
    }

    fn entries(&self) -> Result<Vec<DirEntry>> {
        Ok(Vec::new())
    }
}

/// An open folder. Its names are those of the file system and the mounts inside.
struct MountedDir {
    inner: Box<dyn FileObject>,
    path: String,
    os: std::sync::Weak<Os>,
}

impl FileObject for MountedDir {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn read(&self, _io: &crate::file::Io<'_>, _buf: &mut [u8]) -> Result<usize> {
        Err(Errno::EISDIR)
    }

    fn read_at(&self, _buf: &mut [u8], _at: u64) -> Result<usize> {
        Err(Errno::EISDIR)
    }

    fn stat(&self) -> Result<Stat> {
        self.inner.stat()
    }

    fn sync(&self, _data_only: bool) -> Result<()> {
        Ok(())
    }

    fn set_times(&self, atime: Option<Time>, mtime: Option<Time>) -> Result<()> {
        self.inner.set_times(atime, mtime)
    }

    fn entries(&self) -> Result<Vec<DirEntry>> {
        let mut all = self.inner.entries()?;
        let Some(os) = self.os.upgrade() else { return Ok(all) };
        let path = self.path.trim_end_matches('/');
        for m in os.mounts.list().iter() {
            let Some(name) = below(&m.at, path).and_then(|r| r.split('/').next()) else { continue };
            if m.fs.is_gone() {
                all.retain(|entry| below(&m.at, path) != Some(&*entry.name));
                continue;
            }
            if !name.is_empty() && !all.iter().any(|e| e.name == name) {
                let kind = if below(&m.at, path) == Some(name) {
                    m.fs.stat(&os, &m.root).map_or(S_IFDIR, |s| s.mode & S_IFMT)
                } else {
                    S_IFDIR
                };
                all.push(DirEntry { name: name.to_owned(), ino: 1, kind: (kind >> 12) as u8 });
            }
        }
        Ok(all)
    }
}
