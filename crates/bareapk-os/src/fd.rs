//! The descriptor table and the calls that work on any descriptor.

use std::io::{IoSlice, IoSliceMut};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::RwLock;

use crate::Os;
use crate::abi::*;
use crate::clock::Time;
use crate::errno::{Errno, Result};
use crate::file::{DirEntry, OpenFile, Stat};
use crate::fs::host::HostFile;

pub type Fd = i32;

/// Linux moves at most this much with one `read` or `write`.
const MAX_IO: usize = 0x7fff_f000;

#[derive(Clone)]
struct Slot {
    file: Arc<OpenFile>,
    cloexec: bool,
    /// It belongs to the system or to a tool on the host, and not to the app.
    is_kept: bool,
}

/// What one number stands for.
#[derive(Clone, Default)]
enum Place {
    #[default]
    Free,
    Open(Slot),
    /// A file of an app that has ended. An object of the app can still close it, so nobody else gets the number before.
    Left,
}

impl Place {
    fn slot(&self) -> Option<&Slot> {
        if let Place::Open(slot) = self { Some(slot) } else { None }
    }

    fn slot_mut(&mut self) -> Option<&mut Slot> {
        if let Place::Open(slot) = self { Some(slot) } else { None }
    }

    fn into_slot(self) -> Option<Slot> {
        if let Place::Open(slot) = self { Some(slot) } else { None }
    }
}

/// The files that a process begins with.
pub(crate) struct Slots(Vec<Place>);

impl Slots {
    /// These files, the first with the number 0.
    pub fn of(files: Vec<Arc<OpenFile>>) -> Slots {
        Slots(
            files.into_iter().map(|file| Place::Open(Slot { file, cloexec: false, is_kept: true })).collect(),
        )
    }
}

#[derive(Default)]
pub(crate) struct FdTable {
    slots: RwLock<Vec<Place>>,
}

impl FdTable {
    pub fn get(&self, fd: Fd) -> Result<Arc<OpenFile>> {
        let slots = self.slots.read();
        let slot = usize::try_from(fd).ok().and_then(|i| slots.get(i)).and_then(Place::slot);
        slot.map(|s| s.file.clone()).ok_or(Errno::EBADF)
    }

    fn insert_from(&self, least: Fd, limit: usize, slot: Slot) -> Result<Fd> {
        let least = usize::try_from(least).map_err(|_| Errno::EINVAL)?;
        if least >= limit {
            return Err(Errno::EINVAL);
        }
        let mut slots = self.slots.write();
        let free =
            (least..slots.len()).find(|&i| matches!(slots[i], Place::Free)).unwrap_or(slots.len().max(least));
        if free >= limit {
            return Err(Errno::EMFILE);
        }
        if free >= slots.len() {
            slots.resize(free + 1, Place::Free);
        }
        slots[free] = Place::Open(slot);
        Ok(free as Fd)
    }

    fn take(&self, fd: Fd) -> Place {
        let Ok(index) = usize::try_from(fd) else { return Place::Free };
        self.slots.write().get_mut(index).map(std::mem::take).unwrap_or_default()
    }

    pub fn new(files: Slots) -> FdTable {
        FdTable { slots: RwLock::new(files.0) }
    }

    /// The same open files for another process. `all` tells if those with `FD_CLOEXEC` are there too.
    pub fn copy(&self, all: bool) -> Slots {
        let slots = self.slots.read();
        let copy = |place: &Place| match place {
            Place::Open(slot) if all || !slot.cloexec => Place::Open(slot.clone()),
            _ => Place::Free,
        };
        Slots(slots.iter().map(copy).collect())
    }

    /// Closes everything.
    pub fn clear(&self) {
        // The files close after the lock is gone, because their end can need the table.
        let old = std::mem::take(&mut *self.slots.write());
        drop(old);
    }

    pub fn list(&self) -> Vec<(Fd, Arc<OpenFile>)> {
        let slots = self.slots.read();
        slots
            .iter()
            .enumerate()
            .filter_map(|(i, place)| Some((i as Fd, place.slot()?.file.clone())))
            .collect()
    }
}

impl Os {
    pub fn file(&self, fd: Fd) -> Result<Arc<OpenFile>> {
        self.fds.get(fd)
    }

    fn slot(&self, file: Arc<OpenFile>, cloexec: bool) -> Slot {
        Slot { file, cloexec, is_kept: !self.tasks.is_of_app() }
    }

    /// Gives an open file the lowest free number.
    pub(crate) fn install(&self, file: Arc<OpenFile>, cloexec: bool) -> Result<Fd> {
        self.fds.insert_from(0, self.max_files(), self.slot(file, cloexec))
    }

    fn max_files(&self) -> usize {
        self.limits.lock()[RLIMIT_NOFILE as usize].0.min(1 << 20) as usize
    }

    pub fn close(&self, fd: Fd) -> Result<()> {
        match self.fds.take(fd) {
            Place::Open(slot) => self.unlock_closed(&slot.file),
            Place::Left => {}
            Place::Free => return Err(Errno::EBADF),
        }
        Ok(())
    }

    /// Leaves a descriptor open at the [end of the app](Self::close_files_of_app), although a thread of the app has opened it.
    pub fn keep_file(&self, fd: Fd) -> Result<()> {
        let index = usize::try_from(fd).map_err(|_| Errno::EBADF)?;
        let mut slots = self.fds.slots.write();
        slots.get_mut(index).and_then(Place::slot_mut).ok_or(Errno::EBADF)?.is_kept = true;
        Ok(())
    }

    /// Closes what threads of the app have opened, and gives back the locks. For a process that goes on after the app in it has ended:
    /// the next process of the app needs its ports and files. The objects of the app are still there, and each can close its file
    /// once more without harm.
    pub fn close_files_of_app(&self) {
        let gone: Vec<Slot> = {
            let mut slots = self.fds.slots.write();
            let of_app = slots.iter_mut().filter(|place| place.slot().is_some_and(|slot| !slot.is_kept));
            of_app.filter_map(|place| std::mem::replace(place, Place::Left).into_slot()).collect()
        };
        for slot in &gone {
            self.unlock_closed(&slot.file);
        }
        // The files close here, when nothing holds the table.
        drop(gone);
    }

    /// Called when the last reference to an open file goes away.
    pub(crate) fn file_closed(&self, file: &OpenFile) {
        self.unlock_file(file);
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
        self.fds.insert_from(least, self.max_files(), self.slot(file, cloexec))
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
                slots.resize(index + 1, Place::Free);
            }
            std::mem::replace(&mut slots[index], Place::Open(self.slot(file, cloexec)))
        };
        if let Place::Open(old) = old {
            self.unlock_closed(&old.file);
        }
        Ok(to)
    }

    pub fn cloexec(&self, fd: Fd) -> Result<bool> {
        self.file(fd)?;
        Ok(self.fds.slots.read()[fd as usize].slot().is_some_and(|s| s.cloexec))
    }

    pub fn set_cloexec(&self, fd: Fd, on: bool) -> Result<()> {
        self.file(fd)?;
        if let Some(slot) = self.fds.slots.write()[fd as usize].slot_mut() {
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
        let file = self.file(fd)?;
        crate::fs::stat_open(&file).map(|stat| self.by_clock(stat))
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
        let file = self.file(fd)?;
        if self.syncs_behind(&file)? { Ok(()) } else { file.object.sync(data_only) }
    }

    /// Like [`fsync`](Self::fsync), but it does not wait for long until the file system has noted the change in its journal. Linux
    /// writes all that other programs have changed first, and then one small file takes many seconds.
    ///
    /// The contents are on the disk when this returns. A journal keeps its order, so after a power cut a later rename or
    /// deletion is not there without them. For a database this is not enough: it also needs its writes in order.
    pub fn fsync_within(&self, fd: Fd, limit: Duration) -> Result<()> {
        let file = self.file(fd)?;
        if self.syncs_behind(&file)? {
            return Ok(());
        }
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
        self.file(fd)?.object.set_times(self.by_host(atime), self.by_host(mtime))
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
        for task in self.tasks.list_all() {
            if task.blocked_fd.load(std::sync::atomic::Ordering::SeqCst) == fd {
                task.interrupt();
            }
        }
    }
}
