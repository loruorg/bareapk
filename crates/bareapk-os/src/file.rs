//! Open files: what every kind of descriptor can do, and the state that `dup` shares.

use std::any::Any;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Instant;

use parking_lot::Mutex;

use crate::Os;
use crate::abi::*;
use crate::clock::Time;
use crate::errno::{Errno, Result};
use crate::wait::WaitQueue;

/// The result of `stat`, with Linux values in every field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stat {
    pub dev: u64,
    pub ino: u64,
    /// File type and permission bits.
    pub mode: u32,
    pub nlink: u32,
    pub uid: u32,
    pub gid: u32,
    pub rdev: u64,
    pub size: i64,
    pub blksize: i64,
    /// In units of 512 bytes.
    pub blocks: i64,
    pub atime: Time,
    pub mtime: Time,
    pub ctime: Time,
    /// `mtime` is by the clock of the phone, because the phone has the file from its start.
    pub is_phone_time: bool,
}

impl Stat {
    pub fn is_dir(&self) -> bool {
        self.mode & S_IFMT == S_IFDIR
    }

    pub fn is_file(&self) -> bool {
        self.mode & S_IFMT == S_IFREG
    }

    pub fn is_symlink(&self) -> bool {
        self.mode & S_IFMT == S_IFLNK
    }
}

/// The result of `statvfs`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StatFs {
    /// Magic number of the file system, as `statfs` gives it.
    pub kind: i64,
    pub bsize: u64,
    pub blocks: u64,
    pub bfree: u64,
    pub bavail: u64,
    pub files: u64,
    pub ffree: u64,
    pub namemax: u64,
    /// `ST_RDONLY` = 1, `ST_NOSUID` = 2, `ST_NODEV` = 4, `ST_NOEXEC` = 8, `ST_NOATIME` = 1024.
    pub flags: u64,
}

/// One name in a directory. `kind` is a `DT_*` value, which is the file type of `Stat::mode` shifted right by 12.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    pub ino: u64,
    pub kind: u8,
}

/// What `mmap` maps for a descriptor.
pub(crate) enum MapSource<'a> {
    Host(&'a Arc<std::fs::File>),
    /// A hidden file of the host that holds the contents of a file in memory.
    Hidden(Arc<std::fs::File>),
    /// Contents that exist only in memory. A mapping gets a copy.
    Bytes(Arc<Vec<u8>>),
    /// `/dev/zero`: the same as anonymous memory.
    Zero,
}

/// One kind of open file. Methods that a kind does not have answer with the error of Linux.
pub(crate) trait FileObject: Send + Sync + Any {
    fn as_any(&self) -> &dyn Any;

    /// Reads from an object without a position: a pipe, a socket, an event counter.
    fn read(&self, _io: &Io<'_>, _buf: &mut [u8]) -> Result<usize> {
        Err(Errno::EINVAL)
    }

    fn write(&self, _io: &Io<'_>, _buf: &[u8]) -> Result<usize> {
        Err(Errno::EINVAL)
    }

    /// True for objects with a position, which use `read_at` and `write_at`.
    fn seekable(&self) -> bool {
        false
    }

    fn read_at(&self, _buf: &mut [u8], _at: u64) -> Result<usize> {
        Err(Errno::ESPIPE)
    }

    /// Returns the bytes written and the position after them. With `append`, `at` has no meaning.
    fn write_at(&self, _buf: &[u8], _at: u64, _append: bool) -> Result<(usize, u64)> {
        Err(Errno::ESPIPE)
    }

    fn stat(&self) -> Result<Stat>;

    fn poll(&self, _os: &Os) -> u32 {
        POLLIN | POLLOUT | POLLRDNORM | POLLWRNORM
    }

    /// `None` for objects that are always ready, such as regular files.
    fn queue(&self) -> Option<&WaitQueue> {
        None
    }

    /// When the object becomes ready without anybody's help.
    fn deadline(&self, _os: &Os) -> Option<Instant> {
        None
    }

    /// Somebody waits for these events, or no longer. Host sockets need to know it.
    fn watch(&self, _os: &Os, _events: u32) {}

    /// `value` is the argument itself, `data` the memory that it points to, sized by the request number.
    fn ioctl(&self, _io: &Io<'_>, _request: u32, _value: usize, _data: &mut [u8]) -> Result<i32> {
        Err(Errno::ENOTTY)
    }

    fn set_len(&self, _len: u64) -> Result<()> {
        Err(Errno::EINVAL)
    }

    fn sync(&self, _data_only: bool) -> Result<()> {
        Err(Errno::EINVAL)
    }

    /// `shared`: changes through the mapping must reach the file.
    fn map_source(&self, _os: &Os, _shared: bool) -> Result<MapSource<'_>> {
        Err(Errno::ENODEV)
    }

    /// All names, for a directory.
    fn entries(&self) -> Result<Vec<DirEntry>> {
        Err(Errno::ENOTDIR)
    }

    fn set_times(&self, _atime: Option<Time>, _mtime: Option<Time>) -> Result<()> {
        Err(Errno::EPERM)
    }
}

/// What an object may know about the call that uses it.
pub(crate) struct Io<'a> {
    pub os: &'a Os,
    pub file: &'a OpenFile,
    /// The call does not wait: `O_NONBLOCK` or `MSG_DONTWAIT`.
    pub nonblock: bool,
}

/// An open file description. Descriptors made by `dup` share it.
pub struct OpenFile {
    pub(crate) object: Box<dyn FileObject>,
    flags: AtomicI32,
    pub(crate) pos: Mutex<u64>,
    path: String,
    pub(crate) id: u64,
    os: Weak<Os>,
    /// The names of a directory from the time of the first `getdents`.
    listing: Mutex<Option<Arc<Vec<DirEntry>>>>,
}

static NEXT_FILE: AtomicU64 = AtomicU64::new(1);

impl OpenFile {
    pub(crate) fn new(os: &Os, object: Box<dyn FileObject>, flags: i32, path: String) -> Arc<OpenFile> {
        let kept = flags & !(O_CREAT | O_EXCL | O_TRUNC | O_CLOEXEC | O_NOCTTY);
        Arc::new(OpenFile {
            object,
            flags: AtomicI32::new(kept),
            pos: Mutex::new(0),
            path,
            id: NEXT_FILE.fetch_add(1, Ordering::Relaxed),
            os: os.me.clone(),
            listing: Mutex::new(None),
        })
    }

    pub(crate) fn downcast<T: 'static>(&self) -> Option<&T> {
        self.object.as_any().downcast_ref()
    }

    /// The status flags that `F_GETFL` gives.
    pub fn flags(&self) -> i32 {
        self.flags.load(Ordering::Relaxed)
    }

    /// `F_SETFL`: only these flags can change after `open`.
    pub(crate) fn set_flags(&self, new: i32) {
        const CAN_CHANGE: i32 = O_APPEND | O_NONBLOCK | O_ASYNC | O_DIRECT | O_NOATIME;
        let _ = self.flags.try_update(Ordering::Relaxed, Ordering::Relaxed, |old| {
            Some(old & !CAN_CHANGE | new & CAN_CHANGE)
        });
    }

    pub fn nonblocking(&self) -> bool {
        self.flags() & O_NONBLOCK != 0
    }

    /// The guest path, or a name such as `pipe:[12]`.
    pub fn path(&self) -> String {
        self.path.clone()
    }

    pub(crate) fn can_read(&self) -> bool {
        self.flags() & O_ACCMODE != O_WRONLY && self.flags() & O_PATH == 0
    }

    pub(crate) fn can_write(&self) -> bool {
        self.flags() & O_ACCMODE != O_RDONLY && self.flags() & O_PATH == 0
    }

    pub(crate) fn io<'a>(&'a self, os: &'a Os) -> Io<'a> {
        Io { os, file: self, nonblock: self.nonblocking() }
    }

    pub(crate) fn read(&self, os: &Os, buf: &mut [u8]) -> Result<usize> {
        if !self.can_read() {
            return Err(Errno::EBADF);
        }
        if !self.object.seekable() {
            return self.object.read(&self.io(os), buf);
        }
        let mut pos = self.pos.lock();
        let n = self.object.read_at(buf, *pos)?;
        *pos += n as u64;
        Ok(n)
    }

    pub(crate) fn write(&self, os: &Os, buf: &[u8]) -> Result<usize> {
        if !self.can_write() {
            return Err(Errno::EBADF);
        }
        if !self.object.seekable() {
            return self.object.write(&self.io(os), buf);
        }
        let mut pos = self.pos.lock();
        let (n, after) = self.object.write_at(buf, *pos, self.flags() & O_APPEND != 0)?;
        *pos = after;
        Ok(n)
    }

    pub(crate) fn seek(&self, offset: i64, whence: i32) -> Result<u64> {
        let size = || self.object.stat().map(|s| s.size);
        // Objects with a position are no directories. Players of music come here very often.
        if !self.object.seekable() && self.object.stat()?.is_dir() {
            let mut pos = self.pos.lock();
            *pos = match whence {
                SEEK_SET => u64::try_from(offset).map_err(|_| Errno::EINVAL)?,
                SEEK_CUR => pos.checked_add_signed(offset).ok_or(Errno::EINVAL)?,
                _ => return Err(Errno::EINVAL),
            };
            if *pos == 0 {
                *self.listing.lock() = None;
            }
            return Ok(*pos);
        }
        if !self.object.seekable() {
            return Err(Errno::ESPIPE);
        }
        let mut pos = self.pos.lock();
        let base = match whence {
            SEEK_SET => 0,
            SEEK_CUR => *pos as i64,
            SEEK_END => size()?,
            // A file without holes is one piece of data with a hole at its end.
            SEEK_DATA | SEEK_HOLE => {
                let end = size()?;
                if offset < 0 || offset >= end {
                    return Err(Errno::ENXIO);
                }
                if whence == SEEK_HOLE { end - offset } else { 0 }
            }
            _ => return Err(Errno::EINVAL),
        };
        let new = base.checked_add(offset).ok_or(Errno::EOVERFLOW)?;
        *pos = u64::try_from(new).map_err(|_| Errno::EINVAL)?;
        Ok(*pos)
    }

    /// The names from the position on. The position moves by the number that the caller says it has used.
    pub(crate) fn listing(&self) -> Result<Arc<Vec<DirEntry>>> {
        let mut listing = self.listing.lock();
        if let Some(l) = &*listing {
            return Ok(l.clone());
        }
        let l = Arc::new(self.object.entries()?);
        *listing = Some(l.clone());
        Ok(l)
    }
}

impl Drop for OpenFile {
    fn drop(&mut self) {
        if let Some(os) = self.os.upgrade() {
            os.file_closed(self);
        }
    }
}

/// Numbers for objects without a file: pipes, sockets, event counters. They never meet the numbers of a host file system,
/// because the device number differs.
pub(crate) fn next_inode() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(10_000);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// `stat` of an object that has no file.
pub(crate) fn anon_stat(kind: u32, ino: u64) -> Stat {
    let now = Time::now();
    Stat {
        dev: 0xb,
        ino,
        mode: kind | 0o600,
        nlink: 1,
        blksize: 4096,
        atime: now,
        mtime: now,
        ctime: now,
        ..Stat::default()
    }
}
