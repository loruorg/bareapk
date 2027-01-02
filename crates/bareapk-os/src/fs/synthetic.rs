//! Files whose contents are made when somebody reads them: `/proc`, `/sys` and `/dev`.

use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

use parking_lot::RwLock;

use super::memory::{empty_statfs, folder_stat, read_slice};
use super::{FileSystem, Found, names};
use crate::abi::*;
use crate::errno::{Errno, Result};
use crate::file::{DirEntry, FileObject, Io, MapSource, OpenFile, Stat, StatFs};
use crate::{Os, tty};

/// Makes the contents of a file.
pub type Content = Arc<dyn Fn(&Os) -> Vec<u8> + Send + Sync>;
/// Takes what a guest writes to a file.
pub type Sink = Arc<dyn Fn(&Os, &[u8]) -> Result<()> + Send + Sync>;
/// Opens a device, with the flags of `open`. The descriptor says the same about it as its path does, and programs compare the
/// two.
pub(crate) type Device = fn(&Os, Stat, i32) -> Result<Box<dyn FileObject>>;

#[derive(Clone)]
pub(crate) enum Item {
    Dir(Vec<(String, u32)>),
    Text(Content),
    Writable(Content, Sink),
    /// Type and permission bits, device number, and how to open it.
    Device(u32, u32, Device),
    Link(String),
    Magic(Arc<OpenFile>),
    /// It is there, but not for apps.
    Denied,
    /// The same for a folder.
    Closed,
    /// The command line reads it, apps do not.
    ForShell(Content),
}

impl Item {
    fn kind(&self) -> u32 {
        match self {
            Item::Dir(_) | Item::Closed => S_IFDIR,
            Item::Text(_) | Item::Writable(..) | Item::Denied | Item::ForShell(_) => S_IFREG,
            Item::Device(mode, ..) => mode & S_IFMT,
            Item::Link(_) | Item::Magic(_) => S_IFLNK,
        }
    }

    pub fn text(f: impl Fn(&Os) -> String + Send + Sync + 'static) -> Item {
        Item::Text(Arc::new(move |os| f(os).into_bytes()))
    }

    pub fn fixed(text: &str) -> Item {
        let text = text.to_owned();
        Item::text(move |_| text.clone())
    }
}

/// Names that depend on the moment, such as those of `/proc/self/fd`.
pub(crate) type Dynamic = fn(&Os, &str) -> Option<Result<Item>>;
/// The process that a name of `/proc` belongs to, when that is not the one that asks. It answers with its own files.
pub(crate) type Owner = fn(&Os, &str) -> Result<Option<Arc<Os>>>;

pub(crate) struct SyntheticFs {
    items: RwLock<BTreeMap<String, Item>>,
    dynamic: Option<Dynamic>,
    owner: Option<Owner>,
    name: &'static str,
    me: Weak<SyntheticFs>,
}

impl SyntheticFs {
    pub fn new(name: &'static str, dynamic: Option<Dynamic>) -> Arc<SyntheticFs> {
        SyntheticFs::with_owner(name, dynamic, None)
    }

    pub fn with_owner(
        name: &'static str,
        dynamic: Option<Dynamic>,
        owner: Option<Owner>,
    ) -> Arc<SyntheticFs> {
        Arc::new_cyclic(|me| SyntheticFs { items: RwLock::default(), dynamic, owner, name, me: me.clone() })
    }

    fn owner(&self, os: &Os, path: &str) -> Result<Option<Arc<Os>>> {
        self.owner.map_or(Ok(None), |f| f(os, path))
    }

    pub fn put(&self, path: &str, item: Item) {
        self.items.write().insert(path.to_owned(), item);
    }

    pub fn has(&self, path: &str) -> bool {
        self.items.read().contains_key(path)
    }

    fn fixed_names(&self, dir: &str) -> Vec<(String, u32)> {
        let start = if dir.is_empty() { String::new() } else { format!("{dir}/") };
        let mut all: Vec<(String, u32)> = vec![];
        for (path, item) in self.items.read().range(start.clone()..) {
            let Some(rest) = path.strip_prefix(&start) else { break };
            let (name, kind) = match rest.split_once('/') {
                Some((name, _)) => (name, S_IFDIR),
                None => (rest, item.kind()),
            };
            if all.last().is_none_or(|(n, _)| n != name) {
                all.push((name.to_owned(), kind));
            }
        }
        all
    }

    fn get(&self, os: &Os, path: &str) -> Result<Item> {
        let dynamic = self.dynamic.and_then(|f| f(os, path)).transpose()?;
        if let Some(item) = dynamic {
            let Item::Dir(mut names) = item else { return Ok(item) };
            for (name, kind) in self.fixed_names(path) {
                if !names.iter().any(|(n, _)| *n == name) {
                    names.push((name, kind));
                }
            }
            return Ok(Item::Dir(names));
        }
        if let Some(item) = self.items.read().get(path) {
            return Ok(item.clone());
        }
        let names = self.fixed_names(path);
        if names.is_empty() && !path.is_empty() { Err(Errno::ENOENT) } else { Ok(Item::Dir(names)) }
    }

    fn stat_of(&self, os: &Os, path: &str, item: &Item) -> Stat {
        let perm = match item {
            Item::Dir(_) => 0o555,
            Item::Text(_) => 0o444,
            Item::Writable(..) => 0o644,
            Item::Device(mode, ..) => mode & 0o7777,
            Item::Link(_) => 0o777,
            Item::Magic(_) => 0o700,
            Item::Denied => 0o400,
            Item::Closed => 0o700,
            Item::ForShell(_) => 0o440,
        };
        let own = !matches!(item, Item::Device(..) | Item::Denied | Item::Closed)
            && path.starts_with(&os.identity.pid.to_string());
        let (uid, gid) = match item {
            Item::ForShell(_) => (0, crate::config::SHELL),
            // A terminal belongs to the app that made it.
            Item::Device(mode, ..) if mode & 0o777 == 0o600 => (os.identity.uid, os.identity.gid),
            _ if own => (os.identity.uid, os.identity.gid),
            _ => (0, 0),
        };
        let ino =
            path.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
        Stat {
            dev: 0x10,
            // A kernel has 32 bits for these.
            ino: ino >> 32,
            mode: item.kind() | perm,
            uid,
            gid,
            size: if let Item::Link(t) = item { t.len() as i64 } else { 0 },
            blksize: 1024,
            blocks: 0,
            rdev: if let Item::Device(_, number, _) = item { *number as u64 } else { 0 },
            ..folder_stat(0)
        }
    }
}

impl FileSystem for SyntheticFs {
    fn find(&self, os: &Os, path: &str) -> Result<Found> {
        if let Some(owner) = self.owner(os, path)? {
            return owner.proc_fs.find(&owner, path);
        }
        Ok(match self.get(os, path)? {
            Item::Dir(_) | Item::Closed => Found::Dir,
            Item::Link(target) => Found::Link(target),
            Item::Magic(file) => Found::Magic(file),
            _ => Found::File,
        })
    }

    fn stat(&self, os: &Os, path: &str) -> Result<Stat> {
        if let Some(owner) = self.owner(os, path)? {
            return owner.proc_fs.stat(&owner, path);
        }
        Ok(self.stat_of(os, path, &self.get(os, path)?))
    }

    fn open(&self, os: &Os, path: &str, flags: i32, _mode: u32) -> Result<Box<dyn FileObject>> {
        if let Some(owner) = self.owner(os, path)? {
            return owner.proc_fs.open(&owner, path, flags, 0);
        }
        let item = match self.get(os, path) {
            Err(Errno::ENOENT) if flags & O_CREAT != 0 => return Err(Errno::EACCES),
            other => other?,
        };
        let stat = self.stat_of(os, path, &item);
        let write = flags & O_ACCMODE != O_RDONLY;
        let (content, sink) = match item {
            Item::Dir(names) => return Ok(Box::new(SyntheticDir { names, stat })),
            Item::Device(_, _, open) => return open(os, stat, flags),
            Item::Text(_) if write => return Err(Errno::EACCES),
            Item::ForShell(_) if write || !os.caller().may(&stat, R_OK) => return Err(Errno::EACCES),
            Item::Text(content) | Item::ForShell(content) => (content, None),
            Item::Writable(content, sink) => (content, Some(sink)),
            Item::Link(_) | Item::Magic(_) => return Err(Errno::ELOOP),
            Item::Denied | Item::Closed => return Err(Errno::EACCES),
        };
        let os = os.me.clone();
        let fs = self.me.clone();
        Ok(Box::new(SyntheticFile { content, sink, stat, os, _fs: fs, bytes: RwLock::default() }))
    }

    fn statfs(&self) -> Result<StatFs> {
        let kind = match self.name {
            "proc" => 0x9fa0,
            "sysfs" => 0x6265_6572,
            _ => 0x0102_1994,
        };
        Ok(StatFs { kind, ..empty_statfs() })
    }
}

struct SyntheticFile {
    content: Content,
    sink: Option<Sink>,
    stat: Stat,
    os: Weak<Os>,
    _fs: Weak<SyntheticFs>,
    /// Made anew when somebody reads from the start.
    bytes: RwLock<Option<Arc<Vec<u8>>>>,
}

impl SyntheticFile {
    fn bytes(&self, fresh: bool) -> Result<Arc<Vec<u8>>> {
        if !fresh && let Some(b) = &*self.bytes.read() {
            return Ok(b.clone());
        }
        let new = Arc::new((self.content)(&*self.os.upgrade().ok_or(Errno::EIO)?));
        *self.bytes.write() = Some(new.clone());
        Ok(new)
    }
}

impl FileObject for SyntheticFile {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn seekable(&self) -> bool {
        true
    }

    fn read_at(&self, buf: &mut [u8], at: u64) -> Result<usize> {
        Ok(read_slice(&self.bytes(at == 0)?, buf, at))
    }

    fn write_at(&self, buf: &[u8], at: u64, _append: bool) -> Result<(usize, u64)> {
        let sink = self.sink.as_ref().ok_or(Errno::EACCES)?;
        sink(&*self.os.upgrade().ok_or(Errno::EIO)?, buf)?;
        Ok((buf.len(), at + buf.len() as u64))
    }

    fn stat(&self) -> Result<Stat> {
        Ok(self.stat)
    }

    fn set_len(&self, _len: u64) -> Result<()> {
        Ok(())
    }

    fn map_source(&self, _os: &Os, _shared: bool) -> Result<MapSource<'_>> {
        Ok(MapSource::Bytes(self.bytes(false)?))
    }
}

struct SyntheticDir {
    names: Vec<(String, u32)>,
    stat: Stat,
}

impl FileObject for SyntheticDir {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn stat(&self) -> Result<Stat> {
        Ok(self.stat)
    }

    fn entries(&self) -> Result<Vec<DirEntry>> {
        let entry =
            |(name, kind): &(String, u32)| DirEntry { name: name.clone(), ino: 1, kind: (kind >> 12) as u8 };
        Ok(self.names.iter().map(entry).collect())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Null,
    Zero,
    Full,
    Random,
}

struct Simple {
    kind: Kind,
    stat: Stat,
}

impl FileObject for Simple {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn read(&self, io: &Io<'_>, buf: &mut [u8]) -> Result<usize> {
        match self.kind {
            Kind::Null => return Ok(0),
            Kind::Zero | Kind::Full => buf.fill(0),
            Kind::Random => io.os.getrandom(buf),
        }
        Ok(buf.len())
    }

    fn write(&self, _io: &Io<'_>, buf: &[u8]) -> Result<usize> {
        if self.kind == Kind::Full { Err(Errno::ENOSPC) } else { Ok(buf.len()) }
    }

    fn stat(&self) -> Result<Stat> {
        Ok(self.stat)
    }

    fn map_source(&self, _os: &Os, _shared: bool) -> Result<MapSource<'_>> {
        if self.kind == Kind::Zero { Ok(MapSource::Zero) } else { Err(Errno::ENODEV) }
    }
}

/// `/dev` with the devices that apps may open.
pub(crate) fn dev() -> Arc<SyntheticFs> {
    let fs = SyntheticFs::new("tmpfs", Some(tty::entry));
    fs.put("ptmx", Item::Device(S_IFCHR | 0o666, 0x502, tty::open_master));
    fs.put("pts", Item::Dir(Vec::new()));
    fs.put(
        "null",
        Item::Device(S_IFCHR | 0o666, 0x103, |_, stat, _| Ok(Box::new(Simple { kind: Kind::Null, stat }))),
    );
    fs.put(
        "zero",
        Item::Device(S_IFCHR | 0o666, 0x105, |_, stat, _| Ok(Box::new(Simple { kind: Kind::Zero, stat }))),
    );
    fs.put(
        "full",
        Item::Device(S_IFCHR | 0o666, 0x107, |_, stat, _| Ok(Box::new(Simple { kind: Kind::Full, stat }))),
    );
    fs.put(
        "random",
        Item::Device(S_IFCHR | 0o666, 0x108, |_, stat, _| Ok(Box::new(Simple { kind: Kind::Random, stat }))),
    );
    fs.put(
        "urandom",
        Item::Device(S_IFCHR | 0o666, 0x109, |_, stat, _| Ok(Box::new(Simple { kind: Kind::Random, stat }))),
    );
    fs.put(
        "ashmem",
        Item::Device(S_IFCHR | 0o666, 0xa3c, |os, stat, _| {
            crate::shm::SharedMemory::ashmem(os, stat).map(|m| Box::new(m) as _)
        }),
    );
    fs.put("tty", Item::Device(S_IFCHR | 0o666, 0x500, tty::open_own));
    // Programs connect to these. Some look first whether they are there.
    for (socket, mode) in [("socket/logdw", 0o222), ("socket/dnsproxyd", 0o666)] {
        fs.put(socket, Item::Device(S_IFSOCK | mode, 0, |_, _, _| Err(Errno::ENXIO)));
    }
    for denied in ["kmsg", "binder", "hwbinder", "vndbinder"] {
        fs.put(denied, Item::Denied);
    }
    fs.put("fd", Item::Link("/proc/self/fd".to_owned()));
    fs.put("stdin", Item::Link("/proc/self/fd/0".to_owned()));
    fs.put("stdout", Item::Link("/proc/self/fd/1".to_owned()));
    fs.put("stderr", Item::Link("/proc/self/fd/2".to_owned()));
    fs
}

impl Os {
    /// Adds a file to `/proc`, `/sys` or `/dev`, or replaces one. `path` is the full guest path.
    pub fn add_synthetic(
        &self,
        path: &str,
        content: impl Fn(&Os) -> Vec<u8> + Send + Sync + 'static,
    ) -> Result<()> {
        self.put_synthetic(path, Item::Text(Arc::new(content)))
    }

    /// As `add_synthetic`, for a file that guests may write.
    pub fn add_synthetic_writable(&self, path: &str, content: Content, sink: Sink) -> Result<()> {
        self.put_synthetic(path, Item::Writable(content, sink))
    }

    fn put_synthetic(&self, path: &str, item: Item) -> Result<()> {
        let path = path.trim_start_matches('/');
        let (top, rest) = path.split_once('/').ok_or(Errno::EINVAL)?;
        let fs = match top {
            "proc" => &self.proc_fs,
            "sys" => &self.sys_fs,
            "dev" => &self.dev_fs,
            _ => return Err(Errno::EINVAL),
        };
        // `self` is a link to the number of the process.
        match rest.strip_prefix("self/") {
            Some(own) if top == "proc" => fs.put(&names::join(&self.identity.pid.to_string(), own), item),
            _ => fs.put(rest, item),
        }
        Ok(())
    }
}
