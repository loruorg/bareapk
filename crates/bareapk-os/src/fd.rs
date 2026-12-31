//! The descriptor table and the calls that work on any descriptor.

use std::collections::HashMap;
use std::io::{IoSlice, IoSliceMut};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::{Mutex, RwLock};

use crate::Os;
use crate::abi::*;
use crate::clock::Time;
use crate::errno::{Errno, Result};
use crate::file::{DirEntry, OpenFile, Stat};
use crate::fs::host::HostFile;
use crate::wait::{Attempt, WaitQueue, wait_for};

pub type Fd = i32;

/// Linux moves at most this much with one `read` or `write`.
const MAX_IO: usize = 0x7fff_f000;

#[derive(Clone)]
struct Slot {
    file: Arc<OpenFile>,
    cloexec: bool,
}

/// The files that a process begins with.
pub(crate) struct Slots(Vec<Option<Slot>>);

impl Slots {
    /// These files, the first with the number 0.
    pub fn of(files: Vec<Arc<OpenFile>>) -> Slots {
        Slots(files.into_iter().map(|file| Some(Slot { file, cloexec: false })).collect())
    }
}

#[derive(Default)]
pub(crate) struct FdTable {
    slots: RwLock<Vec<Option<Slot>>>,
}

impl FdTable {
    pub fn get(&self, fd: Fd) -> Result<Arc<OpenFile>> {
        let slots = self.slots.read();
        let slot = usize::try_from(fd).ok().and_then(|i| slots.get(i)).and_then(Option::as_ref);
        slot.map(|s| s.file.clone()).ok_or(Errno::EBADF)
    }

    fn insert_from(&self, least: Fd, limit: usize, slot: Slot) -> Result<Fd> {
        let least = usize::try_from(least).map_err(|_| Errno::EINVAL)?;
        if least >= limit {
            return Err(Errno::EINVAL);
        }
        let mut slots = self.slots.write();
        let free = (least..slots.len()).find(|&i| slots[i].is_none()).unwrap_or(slots.len().max(least));
        if free >= limit {
            return Err(Errno::EMFILE);
        }
        if free >= slots.len() {
            slots.resize(free + 1, None);
        }
        slots[free] = Some(slot);
        Ok(free as Fd)
    }

    fn take(&self, fd: Fd) -> Option<Slot> {
        let index = usize::try_from(fd).ok()?;
        self.slots.write().get_mut(index)?.take()
    }

    pub fn new(files: Slots) -> FdTable {
        FdTable { slots: RwLock::new(files.0) }
    }

    /// The same open files for another process. `all` tells if those with `FD_CLOEXEC` are there too.
    pub fn copy(&self, all: bool) -> Slots {
        let slots = self.slots.read();
        Slots(slots.iter().map(|s| s.clone().filter(|s| all || !s.cloexec)).collect())
    }

    /// Closes everything.
    pub fn clear(&self) {
        // The files close after the lock is gone, because their end can need the table.
        let old = std::mem::take(&mut *self.slots.write());
        drop(old);
    }

    pub fn list(&self) -> Vec<(Fd, Arc<OpenFile>)> {
        let slots = self.slots.read();
        slots.iter().enumerate().filter_map(|(i, s)| Some((i as Fd, s.as_ref()?.file.clone()))).collect()
    }
}

/// One lock of `flock` or of an open file description.
struct Lock {
    owner: u64,
    exclusive: bool,
    start: i64,
    /// First byte after the range.
    end: i64,
}

/// Locks between open files of the session, by device and inode. Locks of `F_SETLK` belong to a process. They always
/// succeed, because the programs that an app starts almost never share a file with it in this way.
#[derive(Default)]
pub(crate) struct LockTable {
    whole: Mutex<HashMap<(u64, u64), Vec<Lock>>>,
    ranges: Mutex<HashMap<(u64, u64), Vec<Lock>>>,
    queue: WaitQueue,
}

fn try_lock(table: &Mutex<HashMap<(u64, u64), Vec<Lock>>>, key: (u64, u64), new: Lock) -> bool {
    let mut table = table.lock();
    let locks = table.entry(key).or_default();
    let meets = |l: &Lock| l.start < new.end && new.start < l.end;
    if locks.iter().any(|l| l.owner != new.owner && meets(l) && (l.exclusive || new.exclusive)) {
        return false;
    }
    cut(locks, new.owner, new.start, new.end);
    locks.push(new);
    true
}

/// Removes a range from the locks of one owner.
fn cut(locks: &mut Vec<Lock>, owner: u64, start: i64, end: i64) {
    let mut rest = vec![];
    locks.retain_mut(|l| {
        if l.owner != owner || l.end <= start || end <= l.start {
            return true;
        }
        if l.end > end {
            rest.push(Lock { owner, exclusive: l.exclusive, start: end, end: l.end });
        }
        l.end = start;
        l.start < l.end
    });
    locks.append(&mut rest);
}

impl Os {
    pub fn file(&self, fd: Fd) -> Result<Arc<OpenFile>> {
        self.fds.get(fd)
    }

    /// Gives an open file the lowest free number.
    pub(crate) fn install(&self, file: Arc<OpenFile>, cloexec: bool) -> Result<Fd> {
        self.fds.insert_from(0, self.max_files(), Slot { file, cloexec })
    }

    fn max_files(&self) -> usize {
        self.limits.lock()[RLIMIT_NOFILE as usize].0.min(1 << 20) as usize
    }

    pub fn close(&self, fd: Fd) -> Result<()> {
        self.fds.take(fd).map(drop).ok_or(Errno::EBADF)
    }

    /// Called when the last reference to an open file goes away.
    pub(crate) fn file_closed(&self, file: &OpenFile) {
        self.unlock_all(file);
        self.watched_file_closed(file);
    }

    /// Closes every descriptor from `first` to `last`, or marks them close-on-exec.
    pub fn close_range(&self, first: Fd, last: Fd, only_cloexec: bool) -> Result<()> {
        if first < 0 || last < first {
            return Err(Errno::EINVAL);
        }
        for (fd, _) in self.fds.list() {
            if (first..=last).contains(&fd) {
                if only_cloexec { self.set_cloexec(fd, true)? } else { self.close(fd)? }
            }
        }
        Ok(())
    }

    pub fn dup(&self, fd: Fd) -> Result<Fd> {
        self.dup_from(fd, 0, false)
    }

    pub fn dup_from(&self, fd: Fd, least: Fd, cloexec: bool) -> Result<Fd> {
        let file = self.file(fd)?;
        self.fds.insert_from(least, self.max_files(), Slot { file, cloexec })
    }

    /// `dup2` and `dup3`. With equal numbers it does nothing.
    pub fn dup2(&self, from: Fd, to: Fd, cloexec: bool) -> Result<Fd> {
        let file = self.file(from)?;
        if from == to {
            return Ok(to);
        }
        let index = usize::try_from(to).ok().filter(|&i| i < self.max_files()).ok_or(Errno::EBADF)?;
        let old = {
            let mut slots = self.fds.slots.write();
            if index >= slots.len() {
                slots.resize(index + 1, None);
            }
            slots[index].replace(Slot { file, cloexec })
        };
        drop(old);
        Ok(to)
    }

    pub fn cloexec(&self, fd: Fd) -> Result<bool> {
        self.file(fd)?;
        Ok(self.fds.slots.read()[fd as usize].as_ref().is_some_and(|s| s.cloexec))
    }

    pub fn set_cloexec(&self, fd: Fd, on: bool) -> Result<()> {
        self.file(fd)?;
        if let Some(slot) = &mut self.fds.slots.write()[fd as usize] {
            slot.cloexec = on;
        }
        Ok(())
    }

    /// The commands of `fcntl` that take a number. Locks have their own functions.
    pub fn fcntl(&self, fd: Fd, command: i32, arg: i64) -> Result<i32> {
        let file = self.file(fd)?;
        match command {
            F_DUPFD | F_DUPFD_CLOEXEC => {
                let least = i32::try_from(arg).map_err(|_| Errno::EINVAL)?;
                self.dup_from(fd, least, command == F_DUPFD_CLOEXEC)
            }
            F_GETFD => Ok(if self.cloexec(fd)? { FD_CLOEXEC } else { 0 }),
            F_SETFD => self.set_cloexec(fd, arg as i32 & FD_CLOEXEC != 0).map(|()| 0),
            F_GETFL => Ok(file.flags()),
            F_SETFL => {
                file.set_flags(arg as i32);
                Ok(0)
            }
            F_GETOWN => Ok(0),
            F_SETOWN => Ok(0),
            F_GETPIPE_SZ | F_SETPIPE_SZ => {
                let pipe = file.downcast::<crate::pipe::PipeEnd>().ok_or(Errno::EBADF)?;
                if command == F_SETPIPE_SZ { pipe.set_capacity(arg) } else { Ok(pipe.capacity() as i32) }
            }
            F_ADD_SEALS | F_GET_SEALS => {
                let shared = file.downcast::<crate::shm::SharedMemory>().ok_or(Errno::EINVAL)?;
                if command == F_ADD_SEALS {
                    shared.add_seals(arg as i32).map(|()| 0)
                } else {
                    Ok(shared.seals())
                }
            }
            _ => Err(Errno::EINVAL),
        }
    }

    pub fn read(&self, fd: Fd, buf: &mut [u8]) -> Result<usize> {
        let file = self.file(fd)?;
        let end = buf.len().min(MAX_IO);
        self.blocked(fd, || file.read(self, &mut buf[..end]))
    }

    pub fn write(&self, fd: Fd, buf: &[u8]) -> Result<usize> {
        let file = self.file(fd)?;
        let n = self.blocked(fd, || file.write(self, &buf[..buf.len().min(MAX_IO)]))?;
        self.modified(&file);
        Ok(n)
    }

    pub fn pread(&self, fd: Fd, buf: &mut [u8], offset: i64) -> Result<usize> {
        let file = self.file(fd)?;
        let at = u64::try_from(offset).map_err(|_| Errno::EINVAL)?;
        if !file.can_read() {
            return Err(Errno::EBADF);
        }
        let end = buf.len().min(MAX_IO);
        file.object.read_at(&mut buf[..end], at)
    }

    pub fn pwrite(&self, fd: Fd, buf: &[u8], offset: i64) -> Result<usize> {
        let file = self.file(fd)?;
        let at = u64::try_from(offset).map_err(|_| Errno::EINVAL)?;
        if !file.can_write() {
            return Err(Errno::EBADF);
        }
        let append = file.flags() & O_APPEND != 0;
        let (n, _) = file.object.write_at(&buf[..buf.len().min(MAX_IO)], at, append)?;
        self.modified(&file);
        Ok(n)
    }

    /// `readv`. One datagram or one pipe transfer goes to all parts.
    pub fn readv(&self, fd: Fd, bufs: &mut [IoSliceMut<'_>]) -> Result<usize> {
        let file = self.file(fd)?;
        if let [one] = bufs {
            return self.read(fd, one);
        }
        if !file.object.seekable() {
            let mut whole = vec![0; bufs.iter().map(|b| b.len()).sum::<usize>().min(MAX_IO)];
            let n = self.read(fd, &mut whole)?;
            let mut rest = &whole[..n];
            for b in bufs {
                let part = rest.len().min(b.len());
                b[..part].copy_from_slice(&rest[..part]);
                rest = &rest[part..];
            }
            return Ok(n);
        }
        let mut done = 0;
        for b in bufs.iter_mut().filter(|b| !b.is_empty()) {
            match file.read(self, b) {
                Ok(n) => {
                    done += n;
                    if n < b.len() {
                        break;
                    }
                }
                Err(_) if done > 0 => break,
                Err(e) => return Err(e),
            }
        }
        Ok(done)
    }

    /// `writev`. All parts are one datagram or one pipe transfer.
    pub fn writev(&self, fd: Fd, bufs: &[IoSlice<'_>]) -> Result<usize> {
        if let [one] = bufs {
            return self.write(fd, one);
        }
        let mut whole = Vec::with_capacity(bufs.iter().map(|b| b.len()).sum());
        for b in bufs {
            whole.extend_from_slice(b);
        }
        self.write(fd, &whole)
    }

    pub fn lseek(&self, fd: Fd, offset: i64, whence: i32) -> Result<u64> {
        self.file(fd)?.seek(offset, whence)
    }

    pub fn fstat(&self, fd: Fd) -> Result<Stat> {
        self.file(fd)?.object.stat()
    }

    pub fn ftruncate(&self, fd: Fd, len: i64) -> Result<()> {
        let file = self.file(fd)?;
        let len = u64::try_from(len).map_err(|_| Errno::EINVAL)?;
        if !file.can_write() {
            return Err(Errno::EINVAL);
        }
        file.object.set_len(len)?;
        self.modified(&file);
        Ok(())
    }

    /// `fallocate` and `posix_fallocate`. The host decides when it really takes the space.
    pub fn fallocate(&self, fd: Fd, mode: i32, offset: i64, len: i64) -> Result<()> {
        const KEEP_SIZE: i32 = 1;
        const PUNCH_HOLE: i32 = 2;
        const ZERO_RANGE: i32 = 16;
        let file = self.file(fd)?;
        if offset < 0 || len <= 0 {
            return Err(Errno::EINVAL);
        }
        if !file.can_write() {
            return Err(Errno::EBADF);
        }
        let end = offset.checked_add(len).ok_or(Errno::EFBIG)?;
        let size = file.object.stat()?.size;
        if mode & (PUNCH_HOLE | ZERO_RANGE) != 0 {
            let zeros = [0u8; 65536];
            let mut at = offset;
            let stop = end.min(size);
            while at < stop {
                let n = (stop - at).min(zeros.len() as i64) as usize;
                file.object.write_at(&zeros[..n], at as u64, false)?;
                at += n as i64;
            }
        } else if mode & !KEEP_SIZE != 0 {
            return Err(Errno::EOPNOTSUPP);
        }
        if mode & KEEP_SIZE == 0 && end > size {
            file.object.set_len(end as u64)?;
        }
        Ok(())
    }

    /// True for a file whose contents lie in memory, because this session has made them itself.
    pub fn is_in_memory(&self, fd: Fd) -> Result<bool> {
        Ok(matches!(self.file(fd)?.object.map_source(self, false)?, crate::file::MapSource::Bytes(_)))
    }

    pub fn fsync(&self, fd: Fd, data_only: bool) -> Result<()> {
        self.file(fd)?.object.sync(data_only)
    }

    /// Like [`fsync`](Self::fsync), but it does not wait for long until the file system has noted the change in its journal. Linux
    /// writes all that other programs have changed first, and then one small file takes many seconds.
    ///
    /// The contents are on the disk when this returns. A journal keeps its order, so after a power cut a later rename or
    /// deletion is not there without them. For a database this is not enough: it also needs its writes in order.
    pub fn fsync_within(&self, fd: Fd, limit: Duration) -> Result<()> {
        let file = self.file(fd)?;
        let work = match file.object.as_any().downcast_ref::<HostFile>() {
            Some(host) => host.sync_apart()?,
            None => None,
        };
        match work {
            Some(work) => self.behind.work(limit, Box::new(work)),
            None => file.object.sync(false),
        }
    }

    pub fn futimens(&self, fd: Fd, atime: Option<Time>, mtime: Option<Time>) -> Result<()> {
        self.file(fd)?.object.set_times(atime, mtime)
    }

    pub fn ioctl(&self, fd: Fd, request: u32, value: usize, data: &mut [u8]) -> Result<i32> {
        let file = self.file(fd)?;
        if request == FIONBIO {
            let on = data.iter().any(|&b| b != 0);
            let flags = file.flags() & !O_NONBLOCK;
            file.set_flags(if on { flags | O_NONBLOCK } else { flags });
            return Ok(0);
        }
        file.object.ioctl(&file.io(self), request, value, data)
    }

    /// The names of a directory that come next, without `.` and `..`. The caller says how many it has used.
    pub fn next_entries(&self, fd: Fd, use_them: impl FnOnce(&[DirEntry], u64) -> usize) -> Result<usize> {
        let file = self.file(fd)?;
        let listing = file.listing()?;
        let mut pos = file.pos.lock();
        let from = (*pos).min(listing.len() as u64) as usize;
        let used = use_them(&listing[from..], from as u64);
        *pos = (from + used) as u64;
        Ok(used)
    }

    /// Copies between descriptors without a buffer of the caller. `offset` is for the source and moves.
    pub fn sendfile(&self, out: Fd, input: Fd, offset: Option<&mut i64>, count: usize) -> Result<usize> {
        let mut buf = vec![0u8; count.min(256 * 1024)];
        let mut at = offset.as_ref().map(|o| **o);
        let mut done = 0;
        while done < count {
            let want = (count - done).min(buf.len());
            let n = match at {
                Some(at) => self.pread(input, &mut buf[..want], at)?,
                None => self.read(input, &mut buf[..want])?,
            };
            if n == 0 {
                break;
            }
            let mut sent = 0;
            while sent < n {
                match self.write(out, &buf[sent..n]) {
                    Ok(k) => sent += k,
                    Err(e) => {
                        if at.is_none() {
                            // What nobody took is still to be read.
                            self.lseek(input, sent as i64 - n as i64, SEEK_CUR)?;
                        }
                        if done + sent == 0 {
                            return Err(e);
                        }
                        done += sent;
                        if let (Some(o), Some(a)) = (offset, at) {
                            *o = a + sent as i64;
                        }
                        return Ok(done);
                    }
                }
            }
            done += n;
            if let Some(a) = &mut at {
                *a += n as i64;
            }
        }
        if let (Some(o), Some(a)) = (offset, at) {
            *o = a;
        }
        Ok(done)
    }

    /// `flock`.
    pub fn flock(&self, fd: Fd, operation: i32) -> Result<()> {
        let file = self.file(fd)?;
        let stat = file.object.stat()?;
        let key = (stat.dev, stat.ino);
        let exclusive = match operation & !LOCK_NB {
            LOCK_SH => false,
            LOCK_EX => true,
            LOCK_UN => {
                if let Some(locks) = self.locks.whole.lock().get_mut(&key) {
                    locks.retain(|l| l.owner != file.id);
                }
                self.locks.queue.notify();
                return Ok(());
            }
            _ => return Err(Errno::EINVAL),
        };
        let attempt = || {
            let new = Lock { owner: file.id, exclusive, start: 0, end: i64::MAX };
            if try_lock(&self.locks.whole, key, new) { Attempt::Done(Ok(())) } else { Attempt::Again(None) }
        };
        self.lock_wait(operation & LOCK_NB != 0, attempt)
    }

    /// `F_OFD_SETLK` and `F_OFD_SETLKW`. `len` 0 means up to the end. `kind` is `F_RDLCK`, `F_WRLCK` or `F_UNLCK`.
    pub fn ofd_lock(&self, fd: Fd, kind: i32, start: i64, len: i64, wait: bool) -> Result<()> {
        let file = self.file(fd)?;
        let stat = file.object.stat()?;
        let key = (stat.dev, stat.ino);
        let (start, end) = lock_range(start, len)?;
        if kind == F_UNLCK {
            if let Some(locks) = self.locks.ranges.lock().get_mut(&key) {
                cut(locks, file.id, start, end);
            }
            self.locks.queue.notify();
            return Ok(());
        }
        let attempt = || {
            let new = Lock { owner: file.id, exclusive: kind == F_WRLCK, start, end };
            if try_lock(&self.locks.ranges, key, new) { Attempt::Done(Ok(())) } else { Attempt::Again(None) }
        };
        self.lock_wait(!wait, attempt)
    }

    fn lock_wait(&self, nonblock: bool, mut attempt: impl FnMut() -> Attempt<()>) -> Result<()> {
        if nonblock {
            return match attempt() {
                Attempt::Done(r) => r,
                Attempt::Again(_) => Err(Errno::EAGAIN),
            };
        }
        wait_for(&self.task(), &[&self.locks.queue], None, attempt)
    }

    fn unlock_all(&self, file: &OpenFile) {
        if self.locks.whole.lock().is_empty() && self.locks.ranges.lock().is_empty() {
            return;
        }
        for table in [&self.locks.whole, &self.locks.ranges] {
            table.lock().retain(|_, locks| {
                locks.retain(|l| l.owner != file.id);
                !locks.is_empty()
            });
        }
        self.locks.queue.notify();
    }

    /// Runs a call that may block, and notes the descriptor so that `interrupt_fd` finds the thread.
    pub(crate) fn blocked<T>(&self, fd: Fd, call: impl FnOnce() -> Result<T>) -> Result<T> {
        use std::sync::atomic::Ordering;
        let task = self.task();
        let before = task.blocked_fd.swap(fd, Ordering::SeqCst);
        let result = call();
        task.blocked_fd.store(before, Ordering::SeqCst);
        result
    }

    /// Ends the calls of all threads that wait for `fd` with `EINTR`. Java does this when it closes a stream that another
    /// thread reads.
    pub fn interrupt_fd(&self, fd: Fd) {
        for task in self.tasks.list() {
            if task.blocked_fd.load(std::sync::atomic::Ordering::SeqCst) == fd {
                task.interrupt();
            }
        }
    }
}

fn lock_range(start: i64, len: i64) -> Result<(i64, i64)> {
    let (from, to) = match len {
        0 => (start, i64::MAX),
        n if n > 0 => (start, start.checked_add(n).ok_or(Errno::EOVERFLOW)?),
        n => (start.checked_add(n).ok_or(Errno::EINVAL)?, start),
    };
    if from < 0 { Err(Errno::EINVAL) } else { Ok((from, to)) }
}
