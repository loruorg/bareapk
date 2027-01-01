//! Terminals without a device: a program that shows one has the master, `/dev/ptmx`, and the shell in it the other side,
//! `/dev/pts/N`. They live in the kernel of the app, so they work the same on every host.

mod line;
mod settings;

use std::collections::BTreeMap;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::Os;
use crate::abi::*;
use crate::child::Family;
use crate::errno::{Errno, Result};
use crate::fd::Fd;
use crate::file::{FileObject, Io, OpenFile, Stat};
use crate::fs::synthetic::Item;
use crate::wait::{Attempt, WaitQueue, wait_for};
use line::Line;
use settings::{ICANON, VMIN, VTIME};

const SIGHUP: i32 = 1;
const SIGCONT: i32 = 18;
const SIGWINCH: i32 = 28;

/// The number of the kind of device for `/dev/pts`, above that of the terminal.
const MAJOR: u32 = 136 << 8;
/// As many as fit into the lower part of a device number.
const MOST: u32 = 256;

/// The terminals of an app and its programs, by number.
#[derive(Default)]
pub(crate) struct Terminals(Mutex<BTreeMap<u32, Weak<Terminal>>>);

#[derive(Default)]
struct State {
    line: Line,
    /// `struct winsize`: rows, columns, and the same in pixels.
    size: [u8; 8],
    /// When the last byte was typed, for programs that wait for a pause.
    typed: Option<Instant>,
    /// Open files of the side of the programs, and if there were any.
    programs: usize,
    had_programs: bool,
    /// The side of the screen has gone. Nobody types or sees anything any more.
    is_over: bool,
    /// Until `unlockpt`, no program can open its side.
    is_locked: bool,
    /// The session that has this terminal, and the group of it that gets its signals. 0 for none.
    session: i32,
    foreground: i32,
}

struct Terminal {
    number: u32,
    state: Mutex<State>,
    queue: WaitQueue,
    family: Weak<Family>,
}

/// The side of the screen.
struct Master {
    terminal: Arc<Terminal>,
    stat: Stat,
}

/// The side of the programs.
struct Slave {
    terminal: Arc<Terminal>,
    stat: Stat,
}

impl Terminals {
    fn get(&self, number: u32) -> Option<Arc<Terminal>> {
        self.0.lock().get(&number).and_then(Weak::upgrade)
    }

    fn all(&self) -> Vec<Arc<Terminal>> {
        self.0.lock().values().filter_map(Weak::upgrade).collect()
    }

    /// The terminal that a session has.
    fn of_session(&self, session: i32) -> Option<Arc<Terminal>> {
        self.all().into_iter().find(|t| t.state.lock().session == session)
    }

    fn add(&self, family: &Arc<Family>) -> Result<Arc<Terminal>> {
        let mut all = self.0.lock();
        all.retain(|_, t| t.strong_count() > 0);
        let number = (0..MOST).find(|n| !all.contains_key(n)).ok_or(Errno::ENOSPC)?;
        let new = Arc::new(Terminal {
            number,
            state: Mutex::new(State { is_locked: true, ..State::default() }),
            queue: WaitQueue::default(),
            family: Arc::downgrade(family),
        });
        all.insert(number, Arc::downgrade(&new));
        Ok(new)
    }

    /// For `/proc/PID/stat`: the number of the terminal of a session as a device, and the group in front.
    pub fn for_stat(&self, session: i32) -> (u32, i32) {
        let found = self.of_session(session);
        found.map_or((0, -1), |t| (MAJOR | t.number, t.state.lock().foreground))
    }
}

/// The names in `/dev/pts`.
pub(crate) fn entry(os: &Os, path: &str) -> Option<Result<Item>> {
    let rest = path.strip_prefix("pts")?;
    let item = |t: &Terminal| Item::Device(S_IFCHR | 0o600, MAJOR | t.number, open_slave);
    match rest.strip_prefix('/') {
        None if rest.is_empty() => {
            let names = os.terminals().all().iter().map(|t| (t.number.to_string(), S_IFCHR)).collect();
            Some(Ok(Item::Dir(names)))
        }
        None => None,
        Some(name) => {
            let found = name.parse().ok().and_then(|n: u32| os.terminals().get(n));
            Some(found.map(|t| item(&t)).ok_or(Errno::ENOENT))
        }
    }
}

/// `/dev/ptmx`: a new terminal.
pub(crate) fn open_master(os: &Os, stat: Stat, _flags: i32) -> Result<Box<dyn FileObject>> {
    Ok(Box::new(Master { terminal: os.terminals().add(&os.family)?, stat }))
}

/// `/dev/pts/N`, with its number in that of the device.
fn open_slave(os: &Os, stat: Stat, flags: i32) -> Result<Box<dyn FileObject>> {
    let terminal = os.terminals().get(stat.rdev as u32 & (MOST - 1)).ok_or(Errno::EIO)?;
    Slave::open(os, terminal, stat, flags).map(|s| Box::new(s) as _)
}

/// `/dev/tty`: the terminal of the session.
pub(crate) fn open_own(os: &Os, stat: Stat, _flags: i32) -> Result<Box<dyn FileObject>> {
    let terminal = os.terminals().of_session(os.own_place().session).ok_or(Errno::ENXIO)?;
    Slave::open(os, terminal, stat, O_NOCTTY).map(|s| Box::new(s) as _)
}

impl Slave {
    fn open(os: &Os, terminal: Arc<Terminal>, stat: Stat, flags: i32) -> Result<Slave> {
        {
            let mut state = terminal.state.lock();
            if state.is_locked || state.is_over {
                return Err(Errno::EIO);
            }
            state.programs += 1;
            state.had_programs = true;
        }
        let slave = Slave { terminal, stat };
        // The first process of a session gets the first terminal that it opens, unless it does not want one.
        if flags & O_NOCTTY == 0 {
            let _ = slave.terminal.take_session(os);
        }
        slave.terminal.queue.notify();
        Ok(slave)
    }
}

impl Os {
    /// True for a terminal of the session of this process that has another group in front. What is typed is for that group.
    pub fn is_behind(&self, fd: Fd) -> bool {
        let file = self.file(fd);
        let slave = file.as_ref().ok().and_then(|f| f.object.as_any().downcast_ref::<Slave>());
        slave.is_some_and(|slave| slave.terminal.is_behind(self))
    }
}

impl Terminal {
    fn is_behind(&self, os: &Os) -> bool {
        let place = os.own_place();
        let state = self.state.lock();
        state.session == place.session && state.foreground > 0 && state.foreground != place.group
    }

    fn signal(&self, group: i32, signals: &[i32]) {
        let Some(family) = self.family.upgrade().filter(|_| group > 0) else { return };
        for signal in signals {
            // A group can have ended.
            let _ = family.signal_group(group, *signal);
        }
    }

    /// Gives the terminal to the session of a process, which must be its first one and without a terminal.
    fn take_session(&self, os: &Os) -> Result<()> {
        let place = os.own_place();
        if place.session != os.getpid() {
            return Err(Errno::EPERM);
        }
        match os.terminals().of_session(place.session) {
            Some(other) if other.number != self.number => return Err(Errno::EPERM),
            Some(_) => return Ok(()),
            None => {}
        }
        let mut state = self.state.lock();
        // One whose first process has ended has no terminal any more.
        let is_taken = state.session != 0 && os.family.place(state.session).is_some();
        if is_taken {
            return Err(Errno::EPERM);
        }
        (state.session, state.foreground) = (place.session, place.group);
        Ok(())
    }

    fn leave_session(&self, os: &Os) -> Result<()> {
        let session = os.own_place().session;
        let group = {
            let mut state = self.state.lock();
            if state.session != session {
                return Err(Errno::ENOTTY);
            }
            if session != os.getpid() {
                return Ok(());
            }
            state.session = 0;
            std::mem::take(&mut state.foreground)
        };
        self.signal(group, &[SIGHUP, SIGCONT]);
        Ok(())
    }

    /// The requests that both sides know.
    fn ioctl(&self, os: &Os, request: u32, value: usize, data: &mut [u8]) -> Result<i32> {
        let put = |data: &mut [u8], number: i32| {
            data.get_mut(..4).ok_or(Errno::EFAULT)?.copy_from_slice(&number.to_le_bytes());
            Ok(0)
        };
        let mut state = self.state.lock();
        match request {
            TCGETS | TCGETS2 => state.line.settings().write(data).ok_or(Errno::EFAULT)?,
            TCSETS | TCSETSW | TCSETSF | TCSETS2 | TCSETSW2 | TCSETSF2 => {
                let mut new = *state.line.settings();
                new.read(data).ok_or(Errno::EFAULT)?;
                if matches!(request, TCSETSF | TCSETSF2) {
                    state.line.forget_input();
                }
                state.line.set(new);
                drop(state);
                self.queue.notify();
            }
            TIOCGWINSZ => data.get_mut(..8).ok_or(Errno::EFAULT)?.copy_from_slice(&state.size),
            TIOCSWINSZ => {
                let new = data.get(..8).and_then(|d| d.try_into().ok()).ok_or(Errno::EFAULT)?;
                if state.size != new {
                    state.size = new;
                    let group = state.foreground;
                    drop(state);
                    self.signal(group, &[SIGWINCH]);
                }
            }
            TIOCSCTTY => {
                drop(state);
                self.take_session(os)?;
            }
            TIOCNOTTY => {
                drop(state);
                self.leave_session(os)?;
            }
            TIOCSPGRP => {
                let group = data.get(..4).and_then(|d| d.try_into().ok()).ok_or(Errno::EFAULT)?;
                let (group, session) = (i32::from_le_bytes(group), os.own_place().session);
                if state.session != session {
                    return Err(Errno::ENOTTY);
                }
                if group < 0 {
                    return Err(Errno::EINVAL);
                }
                if os.family.place(group).is_none_or(|place| place.session != session) {
                    // The process that began the group can have ended before the others.
                    let others = os.group_members(group).0;
                    let first = others.first().ok_or(Errno::ESRCH)?;
                    if os.getsid(*first)? != session {
                        return Err(Errno::EPERM);
                    }
                }
                state.foreground = group;
            }
            TIOCGSID if state.session == 0 => return Err(Errno::ENOTTY),
            TIOCGSID => return put(data, state.session),
            TIOCOUTQ => return put(data, state.line.shown_later() as i32),
            TCFLSH => {
                const INPUT: usize = 0;
                const OUTPUT: usize = 1;
                const BOTH: usize = 2;
                if value > BOTH {
                    return Err(Errno::EINVAL);
                }
                if value != OUTPUT {
                    state.line.forget_input();
                }
                if value != INPUT {
                    state.line.forget_output();
                }
                drop(state);
                self.queue.notify();
            }
            // Nothing is on a wire here, and only the own programs could open it a second time.
            TCSBRK | TCXONC | TIOCEXCL | TIOCNXCL => {}
            _ => return Err(Errno::ENOTTY),
        }
        Ok(0)
    }

    fn front(&self, os: &Os, is_master: bool, data: &mut [u8]) -> Result<i32> {
        let state = self.state.lock();
        if !is_master && state.session != os.own_place().session {
            return Err(Errno::ENOTTY);
        }
        data.get_mut(..4).ok_or(Errno::EFAULT)?.copy_from_slice(&state.foreground.to_le_bytes());
        Ok(0)
    }
}

impl Drop for Master {
    fn drop(&mut self) {
        let (session, group) = {
            let mut state = self.terminal.state.lock();
            state.is_over = true;
            state.line.forget_output();
            (std::mem::take(&mut state.session), std::mem::take(&mut state.foreground))
        };
        self.terminal.queue.notify();
        // The first process of the session hears it, and the group in front.
        if let Some(family) = self.terminal.family.upgrade().filter(|_| session > 0) {
            for signal in [SIGHUP, SIGCONT] {
                family.signal_any(session, signal);
            }
        }
        if group != session {
            self.terminal.signal(group, &[SIGHUP, SIGCONT]);
        }
    }
}

impl Drop for Slave {
    fn drop(&mut self) {
        self.terminal.state.lock().programs -= 1;
        self.terminal.queue.notify();
    }
}

impl FileObject for Master {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    /// What programs write and what comes back of the typed characters. An error when all programs have gone.
    fn read(&self, io: &Io<'_>, buffer: &mut [u8]) -> Result<usize> {
        let t = &self.terminal;
        let count = t.attempt(io, |state| match state.line.show(buffer) {
            0 if state.had_programs && state.programs == 0 => Some(Err(Errno::EIO)),
            0 if !buffer.is_empty() => None,
            count => Some(Ok(count)),
        })?;
        t.queue.notify();
        Ok(count)
    }

    fn write(&self, io: &Io<'_>, bytes: &[u8]) -> Result<usize> {
        let t = &self.terminal;
        let mut done = 0;
        t.attempt(io, |state| {
            let (taken, signals) = state.line.typed(&bytes[done..]);
            if taken > 0 {
                state.typed = Some(Instant::now());
            }
            done += taken;
            let group = state.foreground;
            (done > 0 || bytes.is_empty()).then_some(Ok((signals, group)))
        })
        .map(|(signals, group)| {
            t.queue.notify();
            t.signal(group, &signals);
            done
        })
    }

    fn stat(&self) -> Result<Stat> {
        Ok(self.stat)
    }

    fn poll(&self, _os: &Os) -> u32 {
        let state = self.terminal.state.lock();
        let mut ready = 0;
        if state.line.shown_later() > 0 {
            ready |= POLLIN | POLLRDNORM;
        }
        if state.had_programs && state.programs == 0 {
            ready |= POLLHUP;
        }
        if state.line.has_room_for_typing() {
            ready |= POLLOUT | POLLWRNORM;
        }
        ready
    }

    fn queue(&self) -> Option<&WaitQueue> {
        Some(&self.terminal.queue)
    }

    fn ioctl(&self, io: &Io<'_>, request: u32, value: usize, data: &mut [u8]) -> Result<i32> {
        let t = &self.terminal;
        let mut put = |number: i32| {
            data.get_mut(..4).ok_or(Errno::EFAULT)?.copy_from_slice(&number.to_le_bytes());
            Ok(0)
        };
        match request {
            TIOCGPTN => put(t.number as i32),
            TIOCGPTLCK => put(i32::from(t.state.lock().is_locked)),
            TIOCSPTLCK => {
                t.state.lock().is_locked = data.iter().any(|b| *b != 0);
                Ok(0)
            }
            // The other side without its path.
            TIOCGPTPEER => {
                let path = format!("/dev/pts/{}", t.number);
                let stat = io.os.stat(&path)?;
                let flags = value as i32;
                let slave = Slave::open(io.os, t.clone(), stat, flags)?;
                let file = OpenFile::new(io.os, Box::new(slave), flags, path);
                io.os.install(file, flags & O_CLOEXEC != 0)
            }
            FIONREAD => put(t.state.lock().line.shown_later() as i32),
            TIOCGPGRP => t.front(io.os, true, data),
            _ => t.ioctl(io.os, request, value, data),
        }
    }
}

impl Terminal {
    /// Repeats something until it has a result, or says at once that it has none for those who do not wait.
    fn attempt<T>(&self, io: &Io<'_>, mut step: impl FnMut(&mut State) -> Option<Result<T>>) -> Result<T> {
        if let Some(result) = step(&mut self.state.lock()) {
            return result;
        }
        if io.nonblock {
            return Err(Errno::EAGAIN);
        }
        wait_for(&io.os.task(), &[&self.queue], None, || {
            step(&mut self.state.lock()).map_or(Attempt::Again(None), Attempt::Done)
        })
    }
}

impl FileObject for Slave {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    /// What was typed: a line, or as many bytes as the program wants to wait for. 0 when the screen has gone. `EIO` for a
    /// program [behind](Os::is_behind) the one that has the keys. A program with machine code gets a signal in its place.
    fn read(&self, io: &Io<'_>, buffer: &mut [u8]) -> Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let t = &self.terminal;
        if t.is_behind(io.os) {
            return Err(Errno::EIO);
        }
        let begin = Instant::now();
        let room = buffer.len();
        let mut attempt = || {
            let mut state = t.state.lock();
            let settings = *state.line.settings();
            let (most, pause) = (settings.chars[VMIN] as usize, settings.chars[VTIME]);
            let pause = (pause > 0).then(|| Duration::from_millis(u64::from(pause) * 100));
            if state.line.is_readable(most.min(room)) {
                return Attempt::Done(Ok(state.line.read(buffer)));
            }
            if state.is_over {
                return Attempt::Done(Ok(0));
            }
            if settings.has(ICANON) {
                return Attempt::Again(None);
            }
            // With a number, the pause counts from the last byte, and without one from the call.
            let until = match (most, pause) {
                (0, None) => return Attempt::Done(Ok(0)),
                (0, Some(pause)) => begin + pause,
                (_, Some(pause)) if state.line.waiting() > 0 => state.typed.unwrap_or(begin) + pause,
                _ => return Attempt::Again(None),
            };
            if Instant::now() < until {
                return Attempt::Again(Some(until));
            }
            Attempt::Done(Ok(state.line.read(buffer)))
        };
        let count = match attempt() {
            Attempt::Done(result) => result?,
            Attempt::Again(_) if io.nonblock => return Err(Errno::EAGAIN),
            Attempt::Again(_) => wait_for(&io.os.task(), &[&t.queue], None, attempt)?,
        };
        t.queue.notify();
        Ok(count)
    }

    fn write(&self, io: &Io<'_>, bytes: &[u8]) -> Result<usize> {
        let t = &self.terminal;
        let mut done = 0;
        let sent = t.attempt(io, |state| {
            if state.is_over {
                return Some(Err(Errno::EIO));
            }
            let taken = state.line.printed(&bytes[done..]);
            done += taken;
            if taken > 0 {
                t.queue.notify();
            }
            // One who does not wait is content with a part.
            (done == bytes.len() || io.nonblock && done > 0).then_some(Ok(()))
        });
        match sent {
            Err(_) if done > 0 => Ok(done),
            other => other.map(|()| done),
        }
    }

    fn stat(&self) -> Result<Stat> {
        Ok(self.stat)
    }

    fn poll(&self, _os: &Os) -> u32 {
        let state = self.terminal.state.lock();
        if state.is_over {
            return POLLIN | POLLOUT | POLLERR | POLLHUP | POLLRDNORM | POLLWRNORM;
        }
        let settings = state.line.settings();
        let least = if settings.chars[VTIME] == 0 { settings.chars[VMIN] as usize } else { 1 };
        let mut ready = 0;
        if state.line.is_readable(least) {
            ready |= POLLIN | POLLRDNORM;
        }
        if state.line.has_room_for_printing() {
            ready |= POLLOUT | POLLWRNORM;
        }
        ready
    }

    fn queue(&self) -> Option<&WaitQueue> {
        Some(&self.terminal.queue)
    }

    fn ioctl(&self, io: &Io<'_>, request: u32, value: usize, data: &mut [u8]) -> Result<i32> {
        let t = &self.terminal;
        if t.state.lock().is_over {
            return Err(Errno::EIO);
        }
        match request {
            FIONREAD => {
                let count = t.state.lock().line.waiting() as i32;
                data.get_mut(..4).ok_or(Errno::EFAULT)?.copy_from_slice(&count.to_le_bytes());
                Ok(0)
            }
            TIOCGPGRP => t.front(io.os, false, data),
            _ => t.ioctl(io.os, request, value, data),
        }
    }
}

#[cfg(test)]
mod tests;
