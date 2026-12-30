//! `poll` and `epoll` over every kind of descriptor.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::Os;
use crate::abi::*;
use crate::errno::{Errno, Result};
use crate::fd::Fd;
use crate::file::{FileObject, OpenFile, Stat, anon_stat, next_inode};
use crate::wait::{Attempt, Observer, WaitQueue, wait_for};

/// One entry of `poll`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PollFd {
    pub fd: Fd,
    pub events: i16,
    pub revents: i16,
}

/// One entry that `epoll_wait` returns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EpollEvent {
    pub events: u32,
    pub data: u64,
}

/// Always reported, asked for or not.
const ALWAYS: u32 = POLLERR | POLLHUP;

fn deadline(timeout: Option<Duration>) -> Option<Instant> {
    timeout.and_then(|t| Instant::now().checked_add(t))
}

impl Os {
    /// `poll`. `None` waits for ever. Returns the number of entries with an answer.
    pub fn poll(&self, fds: &mut [PollFd], timeout: Option<Duration>) -> Result<usize> {
        let numbers: Vec<Fd> = fds.iter().map(|p| p.fd).collect();
        let files: Vec<Option<Result<Arc<OpenFile>>>> =
            fds.iter().map(|p| (p.fd >= 0).then(|| self.file(p.fd))).collect();
        let mut look = |arm: bool| {
            let (mut ready, mut next) = (0, None::<Instant>);
            for (p, file) in fds.iter_mut().zip(&files) {
                p.revents = match file {
                    None => 0,
                    Some(Err(_)) => POLLNVAL as i16,
                    Some(Ok(f)) => {
                        let want = p.events as u16 as u32 | ALWAYS;
                        let got = f.object.poll(self) & want;
                        if got == 0 && arm {
                            f.object.watch(self, want);
                            next = [next, f.object.deadline(self)].into_iter().flatten().min();
                        }
                        got as i16
                    }
                };
                ready += (p.revents != 0) as usize;
            }
            (ready, next)
        };
        let (ready, _) = look(false);
        if ready > 0 || timeout == Some(Duration::ZERO) {
            return Ok(ready);
        }
        let queues: Vec<&WaitQueue> =
            files.iter().flatten().flatten().filter_map(|f| f.object.queue()).collect();
        let mut wait = || {
            wait_for(&self.task(), &queues, deadline(timeout), || match look(true) {
                (0, next) => Attempt::Again(next),
                (n, _) => Attempt::Done(Ok(n)),
            })
        };
        // Whoever closes the only descriptor can end the call.
        let result = if let [fd] = numbers[..] { self.blocked(fd, wait) } else { wait() };
        if result == Err(Errno::ETIMEDOUT) { Ok(0) } else { result }
    }

    /// `epoll_create1`.
    pub fn epoll_create(&self, flags: i32) -> Result<Fd> {
        if flags & !EPOLL_CLOEXEC != 0 {
            return Err(Errno::EINVAL);
        }
        let object = Epoll { set: Arc::new(Set::default()), ino: next_inode() };
        let file = OpenFile::new(self, Box::new(object), O_RDWR, "anon_inode:[eventpoll]".into());
        self.install(file, flags & EPOLL_CLOEXEC != 0)
    }

    /// `epoll_ctl`. `event` has no meaning for `EPOLL_CTL_DEL`.
    pub fn epoll_ctl(&self, epfd: Fd, operation: i32, fd: Fd, event: EpollEvent) -> Result<()> {
        let epoll = self.file(epfd)?;
        let file = self.file(fd)?;
        let set = &epoll.downcast::<Epoll>().ok_or(Errno::EINVAL)?.set;
        if epoll.id == file.id {
            return Err(Errno::EINVAL);
        }
        let Some(queue) = file.object.queue() else { return Err(Errno::EPERM) };
        if let Some(inner) = file.downcast::<Epoll>()
            && operation == EPOLL_CTL_ADD
            && inner.set.contains(set, 0)?
        {
            return Err(Errno::ELOOP);
        }
        let name = (fd, file.id);
        let mut items = set.items.lock();
        match operation {
            EPOLL_CTL_ADD => {
                if items.by_name.contains_key(&name) {
                    return Err(Errno::EEXIST);
                }
                static NEXT: AtomicU64 = AtomicU64::new(1);
                let key = NEXT.fetch_add(1, Ordering::Relaxed);
                let timed =
                    file.downcast::<crate::event::TimerFd>().is_some() || file.downcast::<Epoll>().is_some();
                set.timed.fetch_add(timed as usize, Ordering::Relaxed);
                let entry = queue.enter(set.clone(), key);
                let item = Item { file: Arc::downgrade(&file), name, event, entry, timed, muted: false };
                items.by_name.insert(name, key);
                items.by_key.insert(key, item);
                drop(items);
                set.wake(key);
            }
            EPOLL_CTL_MOD => {
                let key = *items.by_name.get(&name).ok_or(Errno::ENOENT)?;
                if let Some(item) = items.by_key.get_mut(&key) {
                    item.event = event;
                    item.muted = false;
                }
                drop(items);
                set.wake(key);
            }
            EPOLL_CTL_DEL => {
                let key = *items.by_name.get(&name).ok_or(Errno::ENOENT)?;
                if let Some(item) = items.remove(key) {
                    set.timed.fetch_sub(item.timed as usize, Ordering::Relaxed);
                    queue.leave(item.entry);
                }
            }
            _ => return Err(Errno::EINVAL),
        }
        Ok(())
    }

    /// `epoll_wait`. Fills `out` and returns how many entries it has used. `None` waits for ever.
    pub fn epoll_wait(&self, epfd: Fd, out: &mut [EpollEvent], timeout: Option<Duration>) -> Result<usize> {
        let epoll = self.file(epfd)?;
        let set = &epoll.downcast::<Epoll>().ok_or(Errno::EINVAL)?.set;
        if out.is_empty() {
            return Err(Errno::EINVAL);
        }
        let n = set.collect(self, out, false);
        if n > 0 || timeout == Some(Duration::ZERO) {
            return Ok(n);
        }
        let result =
            wait_for(&self.task(), &[&set.queue], deadline(timeout), || match set.collect(self, out, true) {
                0 => Attempt::Again(set.deadline(self)),
                n => Attempt::Done(Ok(n)),
            });
        if result == Err(Errno::ETIMEDOUT) { Ok(0) } else { result }
    }
}

struct Item {
    file: Weak<OpenFile>,
    name: (Fd, u64),
    event: EpollEvent,
    /// Its place in the queue of the object.
    entry: u64,
    timed: bool,
    /// `EPOLLONESHOT` has reported it.
    muted: bool,
}

#[derive(Default)]
struct Items {
    by_name: HashMap<(Fd, u64), u64>,
    by_key: HashMap<u64, Item>,
}

impl Items {
    fn remove(&mut self, key: u64) -> Option<Item> {
        let item = self.by_key.remove(&key)?;
        self.by_name.remove(&item.name);
        Some(item)
    }
}

/// The contents of an epoll descriptor.
#[derive(Default)]
struct Set {
    items: Mutex<Items>,
    /// Keys of items that may be ready, each once.
    ready: Mutex<VecDeque<u64>>,
    queue: WaitQueue,
    /// Number of items that become ready by the clock.
    timed: AtomicUsize,
}

impl Observer for Set {
    fn wake(&self, key: u64) {
        self.may_be_ready(key);
        self.queue.notify();
    }
}

impl Set {
    fn may_be_ready(&self, key: u64) {
        let mut ready = self.ready.lock();
        if !ready.contains(&key) {
            ready.push_back(key);
        }
    }

    /// Looks at the items that may be ready. With `arm`, objects learn that somebody waits for them.
    fn collect(&self, os: &Os, out: &mut [EpollEvent], arm: bool) -> usize {
        if self.timed.load(Ordering::Relaxed) > 0 {
            let due: Vec<u64> = {
                let items = self.items.lock();
                let timed = items.by_key.iter().filter(|(_, i)| i.timed && !i.muted);
                timed
                    .filter(|(_, i)| i.file.upgrade().is_some_and(|f| f.object.poll(os) != 0))
                    .map(|(k, _)| *k)
                    .collect()
            };
            for key in due {
                self.may_be_ready(key);
            }
        }
        let mut n = 0;
        let candidates = self.ready.lock().len();
        for _ in 0..candidates {
            if n == out.len() {
                break;
            }
            let Some(key) = self.ready.lock().pop_front() else { break };
            let mut items = self.items.lock();
            let Some(item) = items.by_key.get_mut(&key) else { continue };
            let Some(file) = item.file.upgrade() else {
                let timed = item.timed;
                items.remove(key);
                self.timed.fetch_sub(timed as usize, Ordering::Relaxed);
                continue;
            };
            if item.muted {
                continue;
            }
            let events = item.event.events;
            let got = file.object.poll(os) & (events & 0xffff | ALWAYS);
            if got == 0 {
                continue;
            }
            out[n] = EpollEvent { events: got, data: item.event.data };
            n += 1;
            if events & EPOLLONESHOT != 0 {
                item.muted = true;
            } else if events & EPOLLET == 0 {
                // Level-triggered: the next call looks again. The queue has no new waiter to wake.
                drop(items);
                self.may_be_ready(key);
            }
        }
        if n == 0 && arm {
            for item in self.items.lock().by_key.values().filter(|i| !i.muted) {
                if let Some(file) = item.file.upgrade() {
                    file.object.watch(os, item.event.events & 0xffff | ALWAYS);
                }
            }
        }
        n
    }

    fn deadline(&self, os: &Os) -> Option<Instant> {
        if self.timed.load(Ordering::Relaxed) == 0 {
            return None;
        }
        let files: Vec<Arc<OpenFile>> = {
            let items = self.items.lock();
            items.by_key.values().filter(|i| i.timed && !i.muted).filter_map(|i| i.file.upgrade()).collect()
        };
        files.iter().filter_map(|f| f.object.deadline(os)).min()
    }

    /// True when `other` is in this set or in a set inside of it.
    fn contains(&self, other: &Arc<Set>, depth: usize) -> Result<bool> {
        if depth > 4 {
            return Err(Errno::ELOOP);
        }
        if std::ptr::eq(self, &**other) {
            return Ok(true);
        }
        let files: Vec<Arc<OpenFile>> =
            self.items.lock().by_key.values().filter_map(|i| i.file.upgrade()).collect();
        for f in files {
            if let Some(e) = f.downcast::<Epoll>()
                && e.set.contains(other, depth + 1)?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

struct Epoll {
    set: Arc<Set>,
    ino: u64,
}

impl Drop for Epoll {
    fn drop(&mut self) {
        // The queues of the objects hold the set. Without this they would keep it for as long as they live.
        for item in self.set.items.lock().by_key.values() {
            if let Some(file) = item.file.upgrade()
                && let Some(queue) = file.object.queue()
            {
                queue.leave(item.entry);
            }
        }
    }
}

impl FileObject for Epoll {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn stat(&self) -> Result<Stat> {
        Ok(anon_stat(0, self.ino))
    }

    fn poll(&self, os: &Os) -> u32 {
        let files: Vec<(Arc<OpenFile>, u32)> = {
            let items = self.set.items.lock();
            let open = items.by_key.values().filter(|i| !i.muted);
            open.filter_map(|i| Some((i.file.upgrade()?, i.event.events & 0xffff | ALWAYS))).collect()
        };
        if files.iter().any(|(f, want)| f.object.poll(os) & want != 0) { POLLIN | POLLRDNORM } else { 0 }
    }

    fn queue(&self) -> Option<&WaitQueue> {
        Some(&self.set.queue)
    }

    fn deadline(&self, os: &Os) -> Option<Instant> {
        self.set.deadline(os)
    }

    fn watch(&self, os: &Os, _events: u32) {
        let files: Vec<(Arc<OpenFile>, u32)> = {
            let items = self.set.items.lock();
            items
                .by_key
                .values()
                .filter_map(|i| Some((i.file.upgrade()?, i.event.events & 0xffff | ALWAYS)))
                .collect()
        };
        for (f, want) in files {
            f.object.watch(os, want);
        }
    }
}
