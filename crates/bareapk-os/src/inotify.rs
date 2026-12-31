//! `inotify`: the session tells its own changes to files. What other programs of the host change is not seen.

use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};

use parking_lot::Mutex;

use crate::Os;
use crate::abi::*;
use crate::errno::{Errno, Result};
use crate::fd::Fd;
use crate::file::{FileObject, Io, OpenFile, Stat, anon_stat, next_inode};
use crate::fs::names;
use crate::wait::{Attempt, WaitQueue, wait_for};

struct Watch {
    id: i32,
    path: String,
    mask: u32,
}

#[derive(Default)]
struct State {
    watches: Vec<Watch>,
    next: i32,
    events: VecDeque<Vec<u8>>,
}

/// One `inotify` descriptor.
#[derive(Default)]
pub(crate) struct Watcher {
    state: Mutex<State>,
    queue: WaitQueue,
}

const MAX_EVENTS: usize = 16384;

fn encode(watch: i32, mask: u32, cookie: u32, name: &str) -> Vec<u8> {
    let name = names::to_bytes(name);
    // The name ends in zero and fills up to a multiple of 16.
    let len = if name.is_empty() { 0 } else { (name.len() + 1).next_multiple_of(16) };
    let mut e = Vec::with_capacity(16 + len);
    for n in [watch as u32, mask, cookie, len as u32] {
        e.extend_from_slice(&n.to_le_bytes());
    }
    e.extend_from_slice(&name);
    e.resize(16 + len, 0);
    e
}

impl Watcher {
    fn tell(&self, path: &str, mask: u32, cookie: u32, name: &str) {
        let mut s = self.state.lock();
        let State { watches, events, .. } = &mut *s;
        let mut told = false;
        let mut done = vec![];
        for w in watches.iter().filter(|w| w.path == path) {
            // The watch ends with its file, and hears that also when it did not ask for the event.
            if mask & IN_DELETE_SELF != 0 {
                done.push(w.id);
            }
            if w.mask & mask & IN_ALL_EVENTS == 0 {
                continue;
            }
            let event = encode(w.id, mask, cookie, name);
            if events.back() == Some(&event) {
                continue;
            }
            if events.len() >= MAX_EVENTS {
                if events.len() == MAX_EVENTS {
                    events.push_back(encode(-1, IN_Q_OVERFLOW, 0, ""));
                }
                continue;
            }
            events.push_back(event);
            told = true;
            if w.mask & IN_ONESHOT != 0 && !done.contains(&w.id) {
                done.push(w.id);
            }
        }
        told |= !done.is_empty();
        for id in done {
            watches.retain(|w| w.id != id);
            events.push_back(encode(id, IN_IGNORED, 0, ""));
        }
        drop(s);
        if told {
            self.queue.notify();
        }
    }
}

struct Inotify {
    watcher: Arc<Watcher>,
    ino: u64,
}

impl FileObject for Inotify {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn read(&self, io: &Io<'_>, buf: &mut [u8]) -> Result<usize> {
        let mut attempt = || {
            let events = &mut self.watcher.state.lock().events;
            let mut n = 0;
            while let Some(e) = events.front() {
                if n + e.len() > buf.len() {
                    if n == 0 {
                        return Attempt::Done(Err(Errno::EINVAL));
                    }
                    break;
                }
                buf[n..n + e.len()].copy_from_slice(e);
                n += e.len();
                events.pop_front();
            }
            if n > 0 { Attempt::Done(Ok(n)) } else { Attempt::Again(None) }
        };
        match attempt() {
            Attempt::Done(r) => r,
            Attempt::Again(_) if io.nonblock => Err(Errno::EAGAIN),
            Attempt::Again(_) => wait_for(&io.os.task(), &[&self.watcher.queue], None, attempt),
        }
    }

    fn stat(&self) -> Result<Stat> {
        Ok(anon_stat(0, self.ino))
    }

    fn poll(&self, _os: &Os) -> u32 {
        if self.watcher.state.lock().events.is_empty() { 0 } else { POLLIN | POLLRDNORM }
    }

    fn queue(&self) -> Option<&WaitQueue> {
        Some(&self.watcher.queue)
    }

    fn ioctl(&self, _io: &Io<'_>, request: u32, _value: usize, data: &mut [u8]) -> Result<i32> {
        if request != FIONREAD {
            return Err(Errno::ENOTTY);
        }
        let n: usize = self.watcher.state.lock().events.iter().map(Vec::len).sum();
        data.get_mut(..4).ok_or(Errno::EFAULT)?.copy_from_slice(&(n as i32).to_le_bytes());
        Ok(0)
    }
}

pub(crate) type Watchers = Mutex<Vec<Weak<Watcher>>>;

/// The storage that all apps share, and the folders in it that an app keeps for itself.
const SHARED: &str = "/storage/emulated/0/";
const PRIVATE: [&str; 2] = ["Android/data/", "Android/obb/"];

impl Os {
    /// Counts the changes that programs of this session make to files that all apps share: new files, files that were written
    /// and closed, other names, and files that go away.
    pub fn storage_changes(&self) -> u64 {
        self.storage_changes.load(Ordering::Relaxed)
    }

    fn count_change(&self, path: &str) {
        let shared = path.strip_prefix(SHARED);
        if shared.is_some_and(|path| !PRIVATE.iter().any(|folder| path.starts_with(folder))) {
            self.storage_changes.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// `inotify_init1`.
    pub fn inotify_init(&self, flags: i32) -> Result<Fd> {
        if flags & !(O_NONBLOCK | O_CLOEXEC) != 0 {
            return Err(Errno::EINVAL);
        }
        let watcher = Arc::new(Watcher::default());
        self.watchers.lock().push(Arc::downgrade(&watcher));
        let object = Inotify { watcher, ino: next_inode() };
        let file =
            OpenFile::new(self, Box::new(object), O_RDONLY | flags & O_NONBLOCK, "anon_inode:inotify".into());
        self.install(file, flags & O_CLOEXEC != 0)
    }

    /// `inotify_add_watch`.
    pub fn inotify_add_watch(&self, fd: Fd, path: impl AsRef<[u8]>, mask: u32) -> Result<i32> {
        let file = self.file(fd)?;
        let watcher = &file.downcast::<Inotify>().ok_or(Errno::EINVAL)?.watcher;
        if mask & IN_ALL_EVENTS == 0 {
            return Err(Errno::EINVAL);
        }
        let path = names::from_bytes(path.as_ref());
        let place = self.walk_at(AT_FDCWD, &path, mask & IN_DONT_FOLLOW == 0)?;
        let stat = place.fs.stat(self, &place.rel)?;
        if mask & IN_ONLYDIR != 0 && !stat.is_dir() {
            return Err(Errno::ENOTDIR);
        }
        if !self.caller().may(&stat, R_OK) {
            return Err(Errno::EACCES);
        }
        let mut s = watcher.state.lock();
        if let Some(w) = s.watches.iter_mut().find(|w| w.path == place.path) {
            if mask & IN_MASK_CREATE != 0 {
                return Err(Errno::EEXIST);
            }
            w.mask = if mask & IN_MASK_ADD != 0 { w.mask | mask } else { mask };
            return Ok(w.id);
        }
        s.next += 1;
        let id = s.next;
        s.watches.push(Watch { id, path: place.path, mask });
        Ok(id)
    }

    /// `inotify_rm_watch`.
    pub fn inotify_rm_watch(&self, fd: Fd, watch: i32) -> Result<()> {
        let file = self.file(fd)?;
        let watcher = &file.downcast::<Inotify>().ok_or(Errno::EINVAL)?.watcher;
        let mut s = watcher.state.lock();
        let before = s.watches.len();
        s.watches.retain(|w| w.id != watch);
        if s.watches.len() == before {
            return Err(Errno::EINVAL);
        }
        s.events.push_back(encode(watch, IN_IGNORED, 0, ""));
        drop(s);
        watcher.queue.notify();
        Ok(())
    }

    fn each_watcher(&self, f: impl Fn(&Watcher)) {
        let all: Vec<Arc<Watcher>> = {
            let mut list = self.watchers.lock();
            if list.is_empty() {
                return;
            }
            list.retain(|w| w.strong_count() > 0);
            list.iter().filter_map(Weak::upgrade).collect()
        };
        for w in &all {
            f(w);
        }
    }

    /// Something happened to the file at `path`. Watches of the folder and of the file itself hear it.
    pub(crate) fn changed(&self, path: &str, mask: u32, dir: bool) {
        let bits = if dir { mask | IN_ISDIR } else { mask };
        if mask & (IN_CREATE | IN_DELETE | IN_CLOSE_WRITE) != 0 {
            self.count_change(path);
        }
        self.each_watcher(|w| {
            let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
            w.tell(parent, bits, 0, name);
            if mask & (IN_CREATE | IN_DELETE) == 0 {
                w.tell(path, bits, 0, "");
            }
        });
    }

    pub(crate) fn changed_self(&self, path: &str, mask: u32) {
        self.each_watcher(|w| w.tell(path, mask, 0, ""));
    }

    pub(crate) fn moved(&self, from: &str, to: &str, dir: bool) {
        static COOKIE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
        let cookie = COOKIE.fetch_add(1, Ordering::Relaxed);
        self.count_change(from);
        self.count_change(to);
        let bits = if dir { IN_ISDIR } else { 0 };
        self.each_watcher(|w| {
            let (a, name_a) = from.rsplit_once('/').unwrap_or(("", from));
            let (b, name_b) = to.rsplit_once('/').unwrap_or(("", to));
            w.tell(a, IN_MOVED_FROM | bits, cookie, name_a);
            w.tell(b, IN_MOVED_TO | bits, cookie, name_b);
            w.tell(from, IN_MOVE_SELF, 0, "");
            for watch in w.state.lock().watches.iter_mut().filter(|x| x.path == from) {
                watch.path = to.to_owned();
            }
        });
    }

    pub(crate) fn modified(&self, file: &OpenFile) {
        if self.watchers.lock().is_empty() {
            return;
        }
        let path = file.path();
        if path.starts_with('/') {
            self.changed(&path, IN_MODIFY, false);
        }
    }

    pub(crate) fn watched_file_closed(&self, file: &OpenFile) {
        if !file.can_write() && self.watchers.lock().is_empty() {
            return;
        }
        let path = file.path();
        if path.starts_with('/') {
            let dir = file.object.stat().is_ok_and(|s| s.is_dir());
            self.changed(&path, if file.can_write() { IN_CLOSE_WRITE } else { IN_CLOSE_NOWRITE }, dir);
        }
    }
}
