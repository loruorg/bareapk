//! Pipes and FIFOs. They live in the session, so they work the same on every host.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Weak};

use parking_lot::Mutex;

use crate::Os;
use crate::abi::*;
use crate::errno::{Errno, Result};
use crate::fd::Fd;
use crate::file::{FileObject, Io, OpenFile, Stat, anon_stat, next_inode};
use crate::wait::{Attempt, WaitQueue, wait_for};

/// Writes up to this size are never mixed with others.
const PIPE_BUF: usize = 4096;
const DEFAULT_CAPACITY: usize = 65536;
const MAX_CAPACITY: usize = 1 << 20;
/// What a copy of a process can write without a reader, because that is often its parent, which waits for its end.
const CAPACITY_FOR_COPY: usize = 64 << 20;

struct State {
    bytes: VecDeque<u8>,
    capacity: usize,
    readers: usize,
    writers: usize,
    /// How often each side was opened. A FIFO that waits for its other side also counts one that came and left.
    reader_opens: u64,
    writer_opens: u64,
}

pub(crate) struct Pipe {
    state: Mutex<State>,
    queue: WaitQueue,
    ino: u64,
    fifo: bool,
}

impl Pipe {
    fn new(fifo: bool) -> Arc<Pipe> {
        let state = State {
            bytes: VecDeque::new(),
            capacity: DEFAULT_CAPACITY,
            readers: 0,
            writers: 0,
            reader_opens: 0,
            writer_opens: 0,
        };
        Arc::new(Pipe { state: Mutex::new(state), queue: WaitQueue::default(), ino: next_inode(), fifo })
    }
}

pub(crate) struct PipeEnd {
    pipe: Arc<Pipe>,
    reads: bool,
    writes: bool,
}

impl PipeEnd {
    fn new(pipe: &Arc<Pipe>, reads: bool, writes: bool) -> PipeEnd {
        let mut s = pipe.state.lock();
        s.readers += reads as usize;
        s.writers += writes as usize;
        s.reader_opens += reads as u64;
        s.writer_opens += writes as u64;
        drop(s);
        pipe.queue.notify();
        PipeEnd { pipe: pipe.clone(), reads, writes }
    }

    pub fn capacity(&self) -> usize {
        self.pipe.state.lock().capacity
    }

    pub fn set_capacity(&self, size: i64) -> Result<i32> {
        let size = usize::try_from(size).ok().filter(|&s| s <= 1 << 30).ok_or(Errno::EINVAL)?;
        if size > MAX_CAPACITY {
            return Err(Errno::EPERM);
        }
        let size = size.max(GUEST_PAGE).next_power_of_two();
        let mut s = self.pipe.state.lock();
        if s.bytes.len() > size {
            return Err(Errno::EBUSY);
        }
        s.capacity = size;
        Ok(size as i32)
    }
}

impl Drop for PipeEnd {
    fn drop(&mut self) {
        let mut s = self.pipe.state.lock();
        s.readers -= self.reads as usize;
        s.writers -= self.writes as usize;
        drop(s);
        self.pipe.queue.notify();
    }
}

/// Takes bytes from the front of a queue.
pub(crate) fn take_front(bytes: &mut VecDeque<u8>, buf: &mut [u8]) -> usize {
    let n = buf.len().min(bytes.len());
    let (a, b) = bytes.as_slices();
    let first = n.min(a.len());
    buf[..first].copy_from_slice(&a[..first]);
    buf[first..n].copy_from_slice(&b[..n - first]);
    bytes.drain(..n);
    n
}

impl FileObject for PipeEnd {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn read(&self, io: &Io<'_>, buf: &mut [u8]) -> Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let mut attempt = || {
            let mut s = self.pipe.state.lock();
            if !s.bytes.is_empty() {
                return Attempt::Done(Ok(take_front(&mut s.bytes, buf)));
            }
            if s.writers == 0 {
                return Attempt::Done(Ok(0));
            }
            Attempt::Again(None)
        };
        let n = match attempt() {
            Attempt::Done(r) => r?,
            Attempt::Again(_) if io.nonblock => return Err(Errno::EAGAIN),
            Attempt::Again(_) => wait_for(&io.os.task(), &[&self.pipe.queue], None, attempt)?,
        };
        if n > 0 {
            self.pipe.queue.notify();
        }
        Ok(n)
    }

    fn write(&self, io: &Io<'_>, buf: &[u8]) -> Result<usize> {
        let mut sent = 0;
        let mut attempt = || {
            let mut s = self.pipe.state.lock();
            if s.readers == 0 {
                return Attempt::Done(if sent > 0 { Ok(sent) } else { Err(Errno::EPIPE) });
            }
            let capacity = if io.os.is_copy { CAPACITY_FOR_COPY } else { s.capacity };
            let room = capacity - s.bytes.len().min(capacity);
            let left = buf.len() - sent;
            if room >= left || (left > PIPE_BUF && room > 0) {
                let n = room.min(left);
                s.bytes.extend(&buf[sent..sent + n]);
                sent += n;
                drop(s);
                self.pipe.queue.notify();
            }
            if sent == buf.len() { Attempt::Done(Ok(sent)) } else { Attempt::Again(None) }
        };
        match attempt() {
            Attempt::Done(r) => r,
            Attempt::Again(_) if io.nonblock => {
                if sent > 0 {
                    Ok(sent)
                } else {
                    Err(Errno::EAGAIN)
                }
            }
            Attempt::Again(_) => match wait_for(&io.os.task(), &[&self.pipe.queue], None, attempt) {
                Err(_) if sent > 0 => Ok(sent),
                other => other,
            },
        }
    }

    fn stat(&self) -> Result<Stat> {
        Ok(anon_stat(S_IFIFO, self.pipe.ino))
    }

    fn poll(&self, _os: &Os) -> u32 {
        let s = self.pipe.state.lock();
        let mut ready = 0;
        if self.reads {
            if !s.bytes.is_empty() {
                ready |= POLLIN | POLLRDNORM;
            }
            if s.writers == 0 {
                ready |= POLLHUP;
            }
        }
        if self.writes {
            if s.capacity - s.bytes.len().min(s.capacity) >= PIPE_BUF {
                ready |= POLLOUT | POLLWRNORM;
            }
            if s.readers == 0 {
                ready |= POLLERR;
            }
        }
        ready
    }

    fn queue(&self) -> Option<&WaitQueue> {
        Some(&self.pipe.queue)
    }

    fn ioctl(&self, _io: &Io<'_>, request: u32, _value: usize, data: &mut [u8]) -> Result<i32> {
        if request != FIONREAD {
            return Err(Errno::ENOTTY);
        }
        let n = self.pipe.state.lock().bytes.len() as i32;
        data.get_mut(..4).ok_or(Errno::EFAULT)?.copy_from_slice(&n.to_le_bytes());
        Ok(0)
    }
}

/// The pipes behind FIFO names that somebody has open.
pub(crate) type Fifos = Mutex<HashMap<String, Weak<Pipe>>>;

impl Os {
    /// `pipe2`: the end that reads and the end that writes.
    pub fn pipe2(&self, flags: i32) -> Result<(Fd, Fd)> {
        if flags & !(O_CLOEXEC | O_NONBLOCK | O_DIRECT) != 0 {
            return Err(Errno::EINVAL);
        }
        let pipe = Pipe::new(false);
        let name = format!("pipe:[{}]", pipe.ino);
        let ends = (PipeEnd::new(&pipe, true, false), PipeEnd::new(&pipe, false, true));
        let status = flags & O_NONBLOCK;
        let cloexec = flags & O_CLOEXEC != 0;
        let r =
            self.install(OpenFile::new(self, Box::new(ends.0), O_RDONLY | status, name.clone()), cloexec)?;
        match self.install(OpenFile::new(self, Box::new(ends.1), O_WRONLY | status, name), cloexec) {
            Ok(w) => Ok((r, w)),
            Err(e) => {
                self.close(r)?;
                Err(e)
            }
        }
    }

    /// Opens a FIFO. It waits until the other end is open too, unless the caller does not want to wait.
    pub(crate) fn open_fifo(&self, path: &str, flags: i32) -> Result<Box<dyn FileObject>> {
        let pipe = {
            let mut all = self.fifos.lock();
            all.retain(|_, p| p.strong_count() > 0);
            match all.get(path).and_then(Weak::upgrade) {
                Some(p) => p,
                None => {
                    let p = Pipe::new(true);
                    all.insert(path.to_owned(), Arc::downgrade(&p));
                    p
                }
            }
        };
        let (reads, writes) = match flags & O_ACCMODE {
            O_RDONLY => (true, false),
            O_WRONLY => (false, true),
            _ => (true, true),
        };
        if writes && !reads && flags & O_NONBLOCK != 0 && pipe.state.lock().readers == 0 {
            return Err(Errno::ENXIO);
        }
        let opens = |s: &State| if reads { s.writer_opens } else { s.reader_opens };
        let before = opens(&pipe.state.lock());
        let end = PipeEnd::new(&pipe, reads, writes);
        if reads != writes && flags & O_NONBLOCK == 0 {
            wait_for(&self.task(), &[&pipe.queue], None, || {
                let s = pipe.state.lock();
                let other = if reads { s.writers } else { s.readers };
                if other > 0 || opens(&s) != before { Attempt::Done(Ok(())) } else { Attempt::Again(None) }
            })?;
        }
        debug_assert!(pipe.fifo);
        Ok(Box::new(end))
    }
}
