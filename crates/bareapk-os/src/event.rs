//! `eventfd` and `timerfd`.

use std::time::Instant;

use parking_lot::Mutex;

use crate::Os;
use crate::abi::*;
use crate::errno::{Errno, Result};
use crate::fd::Fd;
use crate::file::{FileObject, Io, OpenFile, Stat, anon_stat, next_inode};
use crate::wait::{Attempt, WaitQueue, wait_for};

struct EventFd {
    count: Mutex<u64>,
    semaphore: bool,
    queue: WaitQueue,
    ino: u64,
}

const MAX_COUNT: u64 = u64::MAX - 1;

impl FileObject for EventFd {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn read(&self, io: &Io<'_>, buf: &mut [u8]) -> Result<usize> {
        let out = buf.get_mut(..8).ok_or(Errno::EINVAL)?;
        let attempt = || {
            let mut count = self.count.lock();
            if *count == 0 {
                return Attempt::Again(None);
            }
            let taken = if self.semaphore { 1 } else { *count };
            *count -= taken;
            Attempt::Done(Ok(taken))
        };
        let value = match attempt() {
            Attempt::Done(r) => r?,
            Attempt::Again(_) if io.nonblock => return Err(Errno::EAGAIN),
            Attempt::Again(_) => wait_for(&io.os.task(), &[&self.queue], None, attempt)?,
        };
        self.queue.notify();
        out.copy_from_slice(&value.to_le_bytes());
        Ok(8)
    }

    fn write(&self, io: &Io<'_>, buf: &[u8]) -> Result<usize> {
        let add = u64::from_le_bytes(buf.get(..8).and_then(|b| b.try_into().ok()).ok_or(Errno::EINVAL)?);
        if add == u64::MAX {
            return Err(Errno::EINVAL);
        }
        let attempt = || {
            let mut count = self.count.lock();
            match count.checked_add(add).filter(|&n| n <= MAX_COUNT) {
                Some(n) => {
                    *count = n;
                    Attempt::Done(Ok(()))
                }
                None => Attempt::Again(None),
            }
        };
        match attempt() {
            Attempt::Done(r) => r?,
            Attempt::Again(_) if io.nonblock => return Err(Errno::EAGAIN),
            Attempt::Again(_) => wait_for(&io.os.task(), &[&self.queue], None, attempt)?,
        }
        self.queue.notify();
        Ok(8)
    }

    fn stat(&self) -> Result<Stat> {
        Ok(anon_stat(0, self.ino))
    }

    fn poll(&self, _os: &Os) -> u32 {
        let count = *self.count.lock();
        let mut ready = 0;
        if count > 0 {
            ready |= POLLIN | POLLRDNORM;
        }
        if count < MAX_COUNT {
            ready |= POLLOUT | POLLWRNORM;
        }
        ready
    }

    fn queue(&self) -> Option<&WaitQueue> {
        Some(&self.queue)
    }
}

#[derive(Clone, Copy, Default)]
struct Timer {
    /// When it ends next. `None` when it is off.
    next: Option<Instant>,
    interval: u64,
    /// Ends that nobody has read, up to the last look at the clock.
    ended: u64,
}

impl Timer {
    fn advance(&mut self) {
        let now = Instant::now();
        let Some(next) = self.next.filter(|n| *n <= now) else { return };
        if self.interval == 0 {
            self.ended += 1;
            self.next = None;
            return;
        }
        let periods = (now - next).as_nanos() as u64 / self.interval + 1;
        self.ended += periods;
        self.next = next.checked_add(std::time::Duration::from_nanos(self.interval.saturating_mul(periods)));
    }
}

pub(crate) struct TimerFd {
    clock: i32,
    timer: Mutex<Timer>,
    queue: WaitQueue,
    ino: u64,
}

impl FileObject for TimerFd {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn read(&self, io: &Io<'_>, buf: &mut [u8]) -> Result<usize> {
        let out = buf.get_mut(..8).ok_or(Errno::EINVAL)?;
        let attempt = || {
            let mut t = self.timer.lock();
            t.advance();
            match std::mem::take(&mut t.ended) {
                0 => Attempt::Again(t.next),
                n => Attempt::Done(Ok(n)),
            }
        };
        let n = match attempt() {
            Attempt::Done(r) => r?,
            Attempt::Again(_) if io.nonblock => return Err(Errno::EAGAIN),
            Attempt::Again(_) => wait_for(&io.os.task(), &[&self.queue], None, attempt)?,
        };
        out.copy_from_slice(&n.to_le_bytes());
        Ok(8)
    }

    fn stat(&self) -> Result<Stat> {
        Ok(anon_stat(0, self.ino))
    }

    fn poll(&self, _os: &Os) -> u32 {
        let mut t = self.timer.lock();
        t.advance();
        if t.ended > 0 { POLLIN | POLLRDNORM } else { 0 }
    }

    fn queue(&self) -> Option<&WaitQueue> {
        Some(&self.queue)
    }

    fn deadline(&self, _os: &Os) -> Option<Instant> {
        self.timer.lock().next
    }
}

impl Os {
    /// `eventfd2`.
    pub fn eventfd(&self, value: u32, flags: i32) -> Result<Fd> {
        if flags & !(EFD_SEMAPHORE | EFD_CLOEXEC | EFD_NONBLOCK) != 0 {
            return Err(Errno::EINVAL);
        }
        let object = EventFd {
            count: Mutex::new(value as u64),
            semaphore: flags & EFD_SEMAPHORE != 0,
            queue: WaitQueue::default(),
            ino: next_inode(),
        };
        let file =
            OpenFile::new(self, Box::new(object), O_RDWR | flags & O_NONBLOCK, "anon_inode:[eventfd]".into());
        self.install(file, flags & O_CLOEXEC != 0)
    }

    /// `timerfd_create`. Flags are `O_NONBLOCK` and `O_CLOEXEC`.
    pub fn timerfd_create(&self, clock: i32, flags: i32) -> Result<Fd> {
        if !matches!(
            clock,
            CLOCK_REALTIME | CLOCK_MONOTONIC | CLOCK_BOOTTIME | CLOCK_REALTIME_ALARM | CLOCK_BOOTTIME_ALARM
        ) || flags & !(O_NONBLOCK | O_CLOEXEC) != 0
        {
            return Err(Errno::EINVAL);
        }
        if matches!(clock, CLOCK_REALTIME_ALARM | CLOCK_BOOTTIME_ALARM) {
            return Err(Errno::EPERM);
        }
        let object =
            TimerFd { clock, timer: Mutex::default(), queue: WaitQueue::default(), ino: next_inode() };
        let file =
            OpenFile::new(self, Box::new(object), O_RDWR | flags & O_NONBLOCK, "anon_inode:[timerfd]".into());
        self.install(file, flags & O_CLOEXEC != 0)
    }

    /// `timerfd_settime`: first end and period in nanoseconds, 0 turns it off. Returns the old time left and period.
    pub fn timerfd_settime(&self, fd: Fd, flags: i32, value: i64, interval: i64) -> Result<(i64, i64)> {
        let file = self.file(fd)?;
        let timer = file.downcast::<TimerFd>().ok_or(Errno::EINVAL)?;
        if value < 0 || interval < 0 {
            return Err(Errno::EINVAL);
        }
        let old = self.timerfd_gettime(fd)?;
        let next = if value == 0 {
            None
        } else if flags & TFD_TIMER_ABSTIME != 0 {
            self.instant_of(timer.clock, value)?
        } else {
            Instant::now().checked_add(std::time::Duration::from_nanos(value as u64))
        };
        *timer.timer.lock() = Timer { next, interval: interval as u64, ended: 0 };
        timer.queue.notify();
        Ok(old)
    }

    /// Time left until the next end, and the period.
    pub fn timerfd_gettime(&self, fd: Fd) -> Result<(i64, i64)> {
        let file = self.file(fd)?;
        let timer = file.downcast::<TimerFd>().ok_or(Errno::EINVAL)?;
        let mut t = timer.timer.lock();
        t.advance();
        let left = t.next.map_or(0, |n| n.saturating_duration_since(Instant::now()).as_nanos().max(1) as i64);
        Ok((left, t.interval as i64))
    }
}
