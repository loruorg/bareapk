//! Locks of files: those of `flock`, of an open file, and of a process. All processes of an app see them, and other programs of
//! the host do not.

use std::collections::HashMap;

use parking_lot::Mutex;

use crate::Os;
use crate::abi::*;
use crate::errno::{Errno, Result};
use crate::fd::Fd;
use crate::file::OpenFile;
use crate::wait::{Attempt, WaitQueue, wait_for};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Owner {
    /// Ends with the open file.
    File(u64),
    /// Ends when the process closes any descriptor of the file.
    Process(i32),
}

#[derive(Clone)]
struct Lock {
    owner: Owner,
    exclusive: bool,
    start: i64,
    /// First byte after the range.
    end: i64,
}

/// A file by its device and inode.
type Key = (u64, u64);
type Table = HashMap<Key, Vec<Lock>>;

#[derive(Default)]
pub(crate) struct LockTable {
    whole: Mutex<Table>,
    ranges: Mutex<Table>,
    /// What processes wait for. Two that wait for each other would do it for ever.
    waits: Mutex<HashMap<i32, (Key, Lock)>>,
    queue: WaitQueue,
}

/// A lock that stands in the way of another one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Obstacle {
    pub exclusive: bool,
    pub start: i64,
    /// 0 for a range without an end.
    pub len: i64,
    /// The process that has it, or -1 for a lock of an open file.
    pub pid: i32,
}

fn in_the_way<'a>(table: &'a Table, key: &Key, new: &Lock) -> Option<&'a Lock> {
    let meets = |l: &&Lock| l.start < new.end && new.start < l.end;
    let mut others = table.get(key)?.iter().filter(|l| l.owner != new.owner);
    others.find(|l| meets(l) && (l.exclusive || new.exclusive))
}

/// Gives the owner of the lock that stands in the way.
fn try_lock(table: &mut Table, key: Key, new: &Lock) -> std::result::Result<(), Owner> {
    if let Some(other) = in_the_way(table, &key, new) {
        return Err(other.owner);
    }
    let locks = table.entry(key).or_default();
    cut(locks, new.owner, new.start, new.end);
    locks.push(new.clone());
    Ok(())
}

/// Removes a range from the locks of one owner.
fn cut(locks: &mut Vec<Lock>, owner: Owner, start: i64, end: i64) {
    let mut rest = vec![];
    locks.retain_mut(|l| {
        if l.owner != owner || l.end <= start || end <= l.start {
            return true;
        }
        if l.end > end {
            rest.push(Lock { start: end, ..l.clone() });
        }
        l.end = start;
        l.start < l.end
    });
    locks.append(&mut rest);
}

fn range(start: i64, len: i64) -> Result<(i64, i64)> {
    let (from, to) = match len {
        0 => (start, i64::MAX),
        n if n > 0 => (start, start.checked_add(n).ok_or(Errno::EOVERFLOW)?),
        n => (start.checked_add(n).ok_or(Errno::EINVAL)?, start),
    };
    if from < 0 { Err(Errno::EINVAL) } else { Ok((from, to)) }
}

fn key_of(file: &OpenFile) -> Result<Key> {
    let stat = file.object.stat()?;
    Ok((stat.dev, stat.ino))
}

impl LockTable {
    /// True when `pid` waits for a process that waits for `me`, over any number of others.
    fn is_circle(&self, table: &Table, me: i32, owner: Owner) -> bool {
        let waits = self.waits.lock();
        let mut at = owner;
        for _ in 0..=waits.len() {
            let Owner::Process(pid) = at else { return false };
            if pid == me {
                return true;
            }
            let Some((key, lock)) = waits.get(&pid) else { return false };
            let Some(next) = in_the_way(table, key, lock) else { return false };
            at = next.owner;
        }
        false
    }
}

impl Os {
    /// `flock`.
    pub fn flock(&self, fd: Fd, operation: i32) -> Result<()> {
        let file = self.file(fd)?;
        let key = key_of(&file)?;
        let owner = Owner::File(file.id);
        let exclusive = match operation & !LOCK_NB {
            LOCK_SH => false,
            LOCK_EX => true,
            LOCK_UN => {
                if let Some(locks) = self.locks.whole.lock().get_mut(&key) {
                    locks.retain(|l| l.owner != owner);
                }
                self.locks.queue.notify();
                return Ok(());
            }
            _ => return Err(Errno::EINVAL),
        };
        let new = Lock { owner, exclusive, start: 0, end: i64::MAX };
        self.lock_wait(operation & LOCK_NB != 0, || match try_lock(&mut self.locks.whole.lock(), key, &new) {
            Ok(()) => Attempt::Done(Ok(())),
            Err(_) => Attempt::Again(None),
        })
    }

    /// `F_SETLK` and `F_SETLKW`, whose locks belong to the process. `len` 0 means up to the end. `kind` is `F_RDLCK`, `F_WRLCK`
    /// or `F_UNLCK`. `EDEADLK` when the other process waits for this one.
    pub fn record_lock(&self, fd: Fd, kind: i32, start: i64, len: i64, wait: bool) -> Result<()> {
        self.lock_range(fd, Some(Owner::Process(self.identity.pid)), kind, (start, len), wait)
    }

    /// `F_OFD_SETLK` and `F_OFD_SETLKW`, whose locks belong to the open file. The arguments are those of
    /// [`record_lock`](Self::record_lock).
    pub fn ofd_lock(&self, fd: Fd, kind: i32, start: i64, len: i64, wait: bool) -> Result<()> {
        self.lock_range(fd, None, kind, (start, len), wait)
    }

    /// `F_GETLK`, and `F_OFD_GETLK` when `is_file`: the first lock that stands in the way of one, if any.
    pub fn find_lock(
        &self,
        fd: Fd,
        kind: i32,
        start: i64,
        len: i64,
        is_file: bool,
    ) -> Result<Option<Obstacle>> {
        let file = self.file(fd)?;
        let key = key_of(&file)?;
        let (start, end) = range(start, len)?;
        let owner = if is_file { Owner::File(file.id) } else { Owner::Process(self.identity.pid) };
        let new = Lock { owner, exclusive: kind == F_WRLCK, start, end };
        let table = self.locks.ranges.lock();
        Ok(in_the_way(&table, &key, &new).map(|l| Obstacle {
            exclusive: l.exclusive,
            start: l.start,
            len: if l.end == i64::MAX { 0 } else { l.end - l.start },
            pid: if let Owner::Process(pid) = l.owner { pid } else { -1 },
        }))
    }

    fn lock_range(
        &self,
        fd: Fd,
        owner: Option<Owner>,
        kind: i32,
        (start, len): (i64, i64),
        wait: bool,
    ) -> Result<()> {
        let file = self.file(fd)?;
        let (start, end) = range(start, len)?;
        let owner = owner.unwrap_or(Owner::File(file.id));
        let key = key_of(&file)?;
        match kind {
            F_RDLCK if !file.can_read() => return Err(Errno::EBADF),
            F_WRLCK if !file.can_write() => return Err(Errno::EBADF),
            F_RDLCK | F_WRLCK => {}
            F_UNLCK => {
                if let Some(locks) = self.locks.ranges.lock().get_mut(&key) {
                    cut(locks, owner, start, end);
                }
                self.locks.queue.notify();
                return Ok(());
            }
            _ => return Err(Errno::EINVAL),
        }
        let new = Lock { owner, exclusive: kind == F_WRLCK, start, end };
        let result = self.lock_wait(!wait, || {
            let mut table = self.locks.ranges.lock();
            let Err(other) = try_lock(&mut table, key, &new) else { return Attempt::Done(Ok(())) };
            if let (Owner::Process(me), true) = (owner, wait) {
                if self.locks.is_circle(&table, me, other) {
                    return Attempt::Done(Err(Errno::EDEADLK));
                }
                self.locks.waits.lock().insert(me, (key, new.clone()));
            }
            Attempt::Again(None)
        });
        if let (Owner::Process(me), true) = (owner, wait) {
            self.locks.waits.lock().remove(&me);
        }
        result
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

    /// The last descriptor of an open file is gone.
    pub(crate) fn unlock_file(&self, file: &OpenFile) {
        let mut is_changed = false;
        for table in [&self.locks.whole, &self.locks.ranges] {
            table.lock().retain(|_, locks| {
                let before = locks.len();
                locks.retain(|l| l.owner != Owner::File(file.id));
                is_changed |= locks.len() != before;
                !locks.is_empty()
            });
        }
        if is_changed {
            self.locks.queue.notify();
        }
    }

    /// The process closes a descriptor. That ends its own locks of the file, also when it has other descriptors for it.
    pub(crate) fn unlock_closed(&self, file: &OpenFile) {
        let me = Owner::Process(self.identity.pid);
        // Almost no process has such locks, and to ask for the number of the file takes longer.
        if !self.locks.ranges.lock().values().flatten().any(|l| l.owner == me) {
            return;
        }
        if let Ok(key) = key_of(file)
            && let Some(locks) = self.locks.ranges.lock().get_mut(&key)
        {
            locks.retain(|l| l.owner != me);
        }
        self.locks.queue.notify();
    }

    /// The process has ended.
    pub(crate) fn unlock_process(&self) {
        let me = Owner::Process(self.identity.pid);
        self.locks.ranges.lock().retain(|_, locks| {
            locks.retain(|l| l.owner != me);
            !locks.is_empty()
        });
        self.locks.queue.notify();
    }
}
