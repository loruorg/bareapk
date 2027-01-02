//! Files that exist only in memory: the root of the guest, its fixed links, and small files that we make.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use parking_lot::{Mutex, RwLock};

use super::{FileSystem, Found, names};
use crate::Os;
use crate::abi::*;
use crate::clock::Time;
use crate::errno::{Errno, Result};
use crate::file::{DirEntry, FileObject, MapSource, Stat, StatFs, next_inode};

enum Body {
    Dir(BTreeMap<String, Arc<Node>>),
    File(Arc<Vec<u8>>),
    /// A file whose contents nobody has wanted yet.
    Late(Arc<Late>),
    /// A file that is too large to lie in memory. Nobody can change it.
    Made(Arc<dyn MadeFile>),
    /// A file that was mapped for sharing, and its length. The host has the contents, so that mappings and calls see the same.
    /// Its file may be longer, because Windows does not shorten a file that is mapped.
    Hidden(Arc<std::fs::File>, u64),
    Link(String),
    /// A FIFO or a socket name; the value is the type in `st_mode`.
    Special(u32),
}

/// Gives the contents of a file of the system while somebody reads them. They never change.
pub trait MadeFile: Send + Sync {
    /// The length in bytes.
    fn size(&self) -> Result<u64>;

    /// Reads at a place. Fewer bytes than asked for mean that the file ends there.
    fn read(&self, buf: &mut [u8], at: u64) -> Result<usize>;

    /// The files of the host that lie in it as they are, in order. Who knows what they are can map them.
    fn parts(&self) -> Vec<std::path::PathBuf> {
        Vec::new()
    }
}

/// All of it, for a mapping.
fn whole(file: &dyn MadeFile) -> Result<Vec<u8>> {
    let mut all = vec![0; usize::try_from(file.size()?).map_err(|_| Errno::EFBIG)?];
    let mut done = 0;
    while done < all.len() {
        match file.read(&mut all[done..], done as u64)? {
            0 => break,
            count => done += count,
        }
    }
    all.truncate(done);
    Ok(all)
}

/// Makes the contents of a file, one time only.
pub(crate) type Make = Box<dyn FnOnce() -> Vec<u8> + Send>;

struct Late {
    make: Mutex<Option<Make>>,
    done: OnceLock<Arc<Vec<u8>>>,
}

impl Late {
    fn get(&self) -> Arc<Vec<u8>> {
        // Whoever comes while the contents are made waits for them.
        let make = || Arc::new(self.make.lock().take().map(|make| make()).unwrap_or_default());
        self.done.get_or_init(make).clone()
    }
}

struct Info {
    body: Body,
    mode: u32,
    uid: u32,
    gid: u32,
    nlink: u32,
    date: Date,
}

/// When a file was changed for the last time.
#[derive(Clone, Copy)]
enum Date {
    /// By the clock of the host.
    Host(Time),
    /// By that of the phone. It stays when somebody sets the clock.
    Phone(Time),
}

impl Date {
    fn now() -> Date {
        Date::Host(Time::now())
    }

    /// The three times of a file.
    fn put_into(self, stat: Stat) -> Stat {
        let (Date::Host(time) | Date::Phone(time)) = self;
        let is_phone_time = matches!(self, Date::Phone(_));
        Stat { atime: time, mtime: time, ctime: time, is_phone_time, ..stat }
    }
}

struct Node {
    ino: u64,
    info: RwLock<Info>,
}

/// The disk of files in memory. Whoever asks for one by its path hears of the disk that a phone has there.
pub(crate) const IN_MEMORY: u64 = 1;

/// The date of all files of a system. The tools that make the image of a partition set it to 1 January 2009.
pub(crate) const BUILT: Time = Time { sec: 1_230_768_000, nsec: 0 };

/// The date of a new file or folder at a path of the system. Those of a running phone are as old as its start.
fn date_at(path: &str) -> Date {
    const RUNNING: [&str; 6] = ["data", "dev", "linkerconfig", "mnt", "storage", "tmp"];
    let first = path.trim_start_matches('/').split('/').next().unwrap_or_default();
    if RUNNING.contains(&first) { Date::now() } else { Date::Phone(BUILT) }
}

impl Node {
    fn new(body: Body, mode: u32, uid: u32, gid: u32) -> Arc<Node> {
        Node::dated(body, mode, uid, gid, Date::now())
    }

    fn dated(body: Body, mode: u32, uid: u32, gid: u32, date: Date) -> Arc<Node> {
        let info = Info { body, mode, uid, gid, nlink: 1, date };
        Arc::new(Node { ino: next_inode(), info: RwLock::new(info) })
    }

    /// Makes the contents of a late file. This happens without the lock, because it can use other files.
    fn settle(&self) {
        let late = match &self.info.read().body {
            Body::Late(late) => late.clone(),
            _ => return,
        };
        let contents = late.get();
        let mut info = self.info.write();
        if matches!(info.body, Body::Late(_)) {
            info.body = Body::File(contents);
        }
    }

    /// The type of the node as `st_mode` has it.
    fn kind(&self) -> u32 {
        match &self.info.read().body {
            Body::Dir(_) => S_IFDIR,
            Body::File(_) | Body::Late(_) | Body::Made(_) | Body::Hidden(..) => S_IFREG,
            Body::Link(_) => S_IFLNK,
            Body::Special(kind) => *kind,
        }
    }

    fn stat(&self) -> Stat {
        self.settle();
        let i = self.info.read();
        let (kind, size) = match &i.body {
            Body::Dir(_) => (S_IFDIR, 4096),
            Body::File(b) => (S_IFREG, b.len()),
            Body::Late(_) => (S_IFREG, 0),
            // Whoever reads it gets the error.
            Body::Made(file) => (S_IFREG, file.size().unwrap_or_default() as usize),
            Body::Hidden(_, len) => (S_IFREG, *len as usize),
            Body::Link(t) => (S_IFLNK, names::to_bytes(t).len()),
            Body::Special(kind) => (*kind, 0),
        };
        i.date.put_into(Stat {
            dev: IN_MEMORY,
            ino: self.ino,
            mode: kind | i.mode,
            nlink: i.nlink,
            uid: i.uid,
            gid: i.gid,
            size: size as i64,
            blksize: 4096,
            blocks: size.div_ceil(4096) as i64 * 8,
            ..Stat::default()
        })
    }
}

/// A folder that is there only for what lies in it.
pub(crate) fn folder_at(path: &str, mode: u32) -> Stat {
    date_at(path).put_into(folder_stat(mode))
}

pub(crate) fn folder_stat(mode: u32) -> Stat {
    let now = Time::now();
    Stat {
        dev: IN_MEMORY,
        ino: 1,
        mode: S_IFDIR | mode,
        nlink: 1,
        size: 4096,
        blksize: 4096,
        atime: now,
        mtime: now,
        ctime: now,
        ..Stat::default()
    }
}

pub(crate) fn empty_statfs() -> StatFs {
    StatFs { kind: 0x0102_1994, bsize: 4096, namemax: 255, flags: 6, ..StatFs::default() }
}

pub(crate) struct MemoryFs {
    root: Arc<Node>,
    /// Two renames at once could make a loop.
    renames: Mutex<()>,
}

impl MemoryFs {
    pub fn new(mode: u32, uid: u32, gid: u32) -> Arc<MemoryFs> {
        Arc::new(MemoryFs {
            root: Node::new(Body::Dir(BTreeMap::new()), mode, uid, gid),
            renames: Mutex::new(()),
        })
    }

    fn node(&self, path: &str) -> Result<Arc<Node>> {
        let mut at = self.root.clone();
        for name in path.split('/').filter(|n| !n.is_empty()) {
            let next = match &at.info.read().body {
                Body::Dir(names) => names.get(name).cloned().ok_or(Errno::ENOENT)?,
                _ => return Err(Errno::ENOTDIR),
            };
            at = next;
        }
        Ok(at)
    }

    /// Changes the names in the folder of `path`, if the caller may.
    fn change<T>(
        &self,
        os: &Os,
        path: &str,
        f: impl FnOnce(&mut BTreeMap<String, Arc<Node>>, &str) -> Result<T>,
    ) -> Result<T> {
        let (dir, name) = names::split(path);
        let dir = self.node(dir)?;
        if !os.caller().may(&dir.stat(), W_OK | X_OK) {
            return Err(Errno::EACCES);
        }
        self.change_unchecked(&dir, name, Date::now(), f)
    }

    fn change_unchecked<T>(
        &self,
        dir: &Node,
        name: &str,
        date: Date,
        f: impl FnOnce(&mut BTreeMap<String, Arc<Node>>, &str) -> Result<T>,
    ) -> Result<T> {
        let mut info = dir.info.write();
        let result = match &mut info.body {
            Body::Dir(names) => f(names, name)?,
            _ => return Err(Errno::ENOTDIR),
        };
        info.date = date;
        Ok(result)
    }

    /// Makes a folder and all above it, as the system does before the app runs.
    pub fn make_dirs(&self, path: &str, mode: u32, uid: u32, gid: u32) -> Result<()> {
        let mut at = self.root.clone();
        let parts: Vec<&str> = path.split('/').filter(|n| !n.is_empty()).collect();
        for (i, name) in parts.iter().enumerate() {
            let last = i + 1 == parts.len();
            // The folder above the first one is the root.
            let above = if i == 0 { "" } else { path };
            let next = self.change_unchecked(&at, name, date_at(above), |names, name| {
                let make = || {
                    let (mode, uid, gid) = if last { (mode, uid, gid) } else { (0o755, 0, 0) };
                    Node::dated(Body::Dir(BTreeMap::new()), mode, uid, gid, date_at(path))
                };
                Ok(names.entry(name.to_owned()).or_insert_with(make).clone())
            })?;
            at = next;
        }
        Ok(())
    }

    pub fn put(&self, path: &str, body: Option<Vec<u8>>, link: Option<&str>, mode: u32) -> Result<()> {
        let (dir, name) = names::split(path);
        self.make_dirs(dir, 0o755, 0, 0)?;
        let body = match link {
            Some(target) => Body::Link(target.to_owned()),
            None => Body::File(Arc::new(body.unwrap_or_default())),
        };
        self.insert(dir, name, Node::dated(body, mode, 0, 0, date_at(path)))
    }

    /// A file with everything that a caller can say of it. `owner` is its user and its group.
    pub fn put_given(
        &self,
        path: &str,
        contents: Vec<u8>,
        mode: u32,
        owner: (u32, u32),
        modified: Option<Time>,
    ) -> Result<()> {
        let (dir, name) = names::split(path);
        self.make_dirs(dir, 0o755, 0, 0)?;
        let date = modified.map_or_else(Date::now, Date::Phone);
        self.insert(dir, name, Node::dated(Body::File(Arc::new(contents)), mode, owner.0, owner.1, date))
    }

    fn insert(&self, dir: &str, name: &str, node: Arc<Node>) -> Result<()> {
        self.change_unchecked(&*self.node(dir)?, name, date_at(dir), |names, name| {
            names.insert(name.to_owned(), node);
            Ok(())
        })
    }

    /// Puts a file into the tree whose contents are made when somebody opens it or asks for its size.
    pub fn put_late(&self, path: &str, make: Make, mode: u32) -> Result<()> {
        let (dir, name) = names::split(path);
        self.make_dirs(dir, 0o755, 0, 0)?;
        let late = Late { make: Mutex::new(Some(make)), done: OnceLock::new() };
        self.insert(dir, name, Node::new(Body::Late(Arc::new(late)), mode, 0, 0))
    }

    /// Puts a file into the tree whose contents come from elsewhere each time.
    pub fn put_made(&self, path: &str, file: Arc<dyn MadeFile>, mode: u32) -> Result<()> {
        let (dir, name) = names::split(path);
        self.make_dirs(dir, 0o755, 0, 0)?;
        self.insert(dir, name, Node::dated(Body::Made(file), mode, 0, 0, date_at(path)))
    }
}

impl FileSystem for MemoryFs {
    fn find(&self, _os: &Os, path: &str) -> Result<Found> {
        Ok(match &self.node(path)?.info.read().body {
            Body::Dir(_) => Found::Dir,
            Body::Link(target) => Found::Link(target.clone()),
            _ => Found::File,
        })
    }

    fn stat(&self, _os: &Os, path: &str) -> Result<Stat> {
        Ok(self.node(path)?.stat())
    }

    fn open(&self, os: &Os, path: &str, flags: i32, mode: u32) -> Result<Box<dyn FileObject>> {
        let node = match self.node(path) {
            Err(Errno::ENOENT) if flags & O_CREAT != 0 => {
                let node = Node::new(Body::File(Arc::default()), mode, os.caller().uid, os.caller().gid);
                self.change(os, path, |names, name| {
                    names.insert(name.to_owned(), node.clone());
                    Ok(())
                })?;
                node
            }
            other => {
                let node = other?;
                let want = match flags & O_ACCMODE {
                    O_RDONLY => R_OK,
                    O_WRONLY => W_OK,
                    _ => R_OK | W_OK,
                };
                if flags & O_PATH == 0 && !os.caller().may(&node.stat(), want) {
                    return Err(Errno::EACCES);
                }
                node
            }
        };
        node.settle();
        let object = MemoryFile { node };
        if flags & O_TRUNC != 0 {
            object.set_len(0)?;
        }
        Ok(Box::new(object))
    }

    fn mkdir(&self, os: &Os, path: &str, mode: u32) -> Result<()> {
        let node = Node::new(Body::Dir(BTreeMap::new()), mode, os.caller().uid, os.caller().gid);
        self.change(os, path, |names, name| {
            names.insert(name.to_owned(), node);
            Ok(())
        })
    }

    fn rmdir(&self, os: &Os, path: &str) -> Result<()> {
        match &self.node(path)?.info.read().body {
            Body::Dir(names) if names.is_empty() => {}
            Body::Dir(_) => return Err(Errno::ENOTEMPTY),
            _ => return Err(Errno::ENOTDIR),
        }
        self.change(os, path, |names, name| names.remove(name).map(drop).ok_or(Errno::ENOENT))
    }

    fn unlink(&self, os: &Os, path: &str) -> Result<()> {
        let node = self.node(path)?;
        if node.kind() == S_IFDIR {
            return Err(Errno::EISDIR);
        }
        self.change(os, path, |names, name| names.remove(name).map(drop).ok_or(Errno::ENOENT))?;
        let mut info = node.info.write();
        info.nlink = info.nlink.saturating_sub(1);
        Ok(())
    }

    fn rename(&self, os: &Os, from: &str, to: &str, flags: i32) -> Result<()> {
        if flags & RENAME_EXCHANGE != 0 {
            return Err(Errno::EINVAL);
        }
        let _one = self.renames.lock();
        let node = self.node(from)?;
        if let Ok(old) = self.node(to)
            && matches!(&old.info.read().body, Body::Dir(names) if !names.is_empty())
        {
            return Err(Errno::ENOTEMPTY);
        }
        self.change(os, to, |_, _| Ok(()))?;
        self.change(os, from, |names, name| names.remove(name).map(drop).ok_or(Errno::ENOENT))?;
        self.change(os, to, |names, name| {
            names.insert(name.to_owned(), node);
            Ok(())
        })
    }

    fn link(&self, os: &Os, from: &str, to: &str) -> Result<()> {
        let node = self.node(from)?;
        node.info.write().nlink += 1;
        self.change(os, to, |names, name| {
            names.insert(name.to_owned(), node);
            Ok(())
        })
    }

    fn symlink(&self, os: &Os, target: &str, path: &str) -> Result<()> {
        let node = Node::new(Body::Link(target.to_owned()), 0o777, os.caller().uid, os.caller().gid);
        self.change(os, path, |names, name| {
            names.insert(name.to_owned(), node);
            Ok(())
        })
    }

    fn mknod(&self, os: &Os, path: &str, mode: u32) -> Result<()> {
        let node = Node::new(Body::Special(mode & S_IFMT), mode & 0o7777, os.caller().uid, os.caller().gid);
        self.change(os, path, |names, name| {
            names.insert(name.to_owned(), node);
            Ok(())
        })
    }

    fn chmod(&self, os: &Os, path: &str, mode: u32) -> Result<()> {
        let node = self.node(path)?;
        let mut info = node.info.write();
        let uid = os.caller().uid;
        if uid != 0 && info.uid != uid {
            return Err(Errno::EPERM);
        }
        info.mode = mode;
        Ok(())
    }

    fn utimens(&self, path: &str, _atime: Option<Time>, mtime: Option<Time>) -> Result<()> {
        if let Some(t) = mtime {
            self.node(path)?.info.write().date = Date::Host(t);
        }
        Ok(())
    }

    fn statfs(&self) -> Result<StatFs> {
        Ok(empty_statfs())
    }

    fn host_parts(&self, path: &str) -> Vec<std::path::PathBuf> {
        let Ok(node) = self.node(path) else { return Vec::new() };
        let info = node.info.read();
        if let Body::Made(file) = &info.body { file.parts() } else { Vec::new() }
    }

    fn read_only(&self) -> bool {
        false
    }
}

struct MemoryFile {
    node: Arc<Node>,
}

impl FileObject for MemoryFile {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn seekable(&self) -> bool {
        true
    }

    fn read_at(&self, buf: &mut [u8], at: u64) -> Result<usize> {
        match &self.node.info.read().body {
            Body::File(bytes) => Ok(read_slice(bytes, buf, at)),
            Body::Made(file) => file.read(buf, at),
            Body::Hidden(f, len) => {
                let n = len.saturating_sub(at).min(buf.len() as u64) as usize;
                super::native::read_at(f, &mut buf[..n], at)
            }
            Body::Dir(_) => Err(Errno::EISDIR),
            _ => Err(Errno::EINVAL),
        }
    }

    fn write_at(&self, buf: &[u8], at: u64, append: bool) -> Result<(usize, u64)> {
        let mut info = self.node.info.write();
        if matches!(info.body, Body::Made(_)) {
            return Err(Errno::EROFS);
        }
        info.date = Date::now();
        let bytes = match &mut info.body {
            Body::File(bytes) => Arc::make_mut(bytes),
            Body::Hidden(f, len) => {
                let at = if append { *len } else { at };
                let n = super::native::write_at(f, buf, at)?;
                *len = (*len).max(at + n as u64);
                return Ok((n, at + n as u64));
            }
            _ => return Err(Errno::EISDIR),
        };
        let at = if append { bytes.len() } else { usize::try_from(at).map_err(|_| Errno::EFBIG)? };
        let end = at.checked_add(buf.len()).filter(|&e| e <= 1 << 31).ok_or(Errno::EFBIG)?;
        if end > bytes.len() {
            bytes.resize(end, 0);
        }
        bytes[at..end].copy_from_slice(buf);
        Ok((buf.len(), end as u64))
    }

    fn stat(&self) -> Result<Stat> {
        Ok(self.node.stat())
    }

    fn set_len(&self, len: u64) -> Result<()> {
        let mut info = self.node.info.write();
        let bytes = match &mut info.body {
            Body::File(bytes) => bytes,
            Body::Hidden(f, old) => {
                match f.set_len(len).map_err(Errno::from) {
                    Err(e) if e != Errno::ETXTBSY => return Err(e),
                    Err(_) if len < *old => {
                        // The rest must be zero when the file grows again.
                        super::native::write_at(f, &vec![0; (*old - len) as usize], len)?;
                    }
                    _ => {}
                }
                *old = len;
                return Ok(());
            }
            Body::Made(_) => return Err(Errno::EROFS),
            _ => return Err(Errno::EINVAL),
        };
        Arc::make_mut(bytes)
            .resize(usize::try_from(len).ok().filter(|&l| l <= 1 << 31).ok_or(Errno::EFBIG)?, 0);
        info.date = Date::now();
        Ok(())
    }

    fn sync(&self, _data_only: bool) -> Result<()> {
        Ok(())
    }

    fn map_source(&self, os: &Os, shared: bool) -> Result<MapSource<'_>> {
        if shared {
            let mut info = self.node.info.write();
            let hide = |bytes: &[u8]| -> Result<(Arc<std::fs::File>, u64)> {
                let file = crate::shm::hidden_file(os)?;
                let mut done = 0;
                while done < bytes.len() {
                    done += super::native::write_at(&file, &bytes[done..], done as u64)?;
                }
                Ok((Arc::new(file), done as u64))
            };
            match &info.body {
                Body::File(bytes) => {
                    let (file, len) = hide(bytes)?;
                    info.body = Body::Hidden(file, len);
                }
                Body::Made(file) => return Ok(MapSource::Hidden(hide(&whole(&**file)?)?.0)),
                _ => {}
            }
        }
        match &self.node.info.read().body {
            Body::File(bytes) => Ok(MapSource::Bytes(bytes.clone())),
            Body::Made(file) => Ok(MapSource::Bytes(Arc::new(whole(&**file)?))),
            Body::Hidden(f, _) => Ok(MapSource::Hidden(f.clone())),
            _ => Err(Errno::ENODEV),
        }
    }

    fn entries(&self) -> Result<Vec<DirEntry>> {
        match &self.node.info.read().body {
            Body::Dir(names) => Ok(names
                .iter()
                .map(|(name, n)| DirEntry { name: name.clone(), ino: n.ino, kind: (n.kind() >> 12) as u8 })
                .collect()),
            _ => Err(Errno::ENOTDIR),
        }
    }

    fn set_times(&self, _atime: Option<Time>, mtime: Option<Time>) -> Result<()> {
        if let Some(t) = mtime {
            self.node.info.write().date = Date::Host(t);
        }
        Ok(())
    }
}

pub(crate) fn read_slice(bytes: &[u8], buf: &mut [u8], at: u64) -> usize {
    let from = usize::try_from(at).unwrap_or(usize::MAX).min(bytes.len());
    let n = buf.len().min(bytes.len() - from);
    buf[..n].copy_from_slice(&bytes[from..from + n]);
    n
}
