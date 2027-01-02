//! Descriptors: reading, writing, waiting, locks, and the objects without a path.

use std::io::{IoSlice, IoSliceMut};
use std::time::Duration;

use bareapk_os::abi::*;
use bareapk_os::{EpollEvent, Errno, Os, PollFd, Result};

use super::files::{here, not_here};
use super::{Answer, Args, ok, x86_64};
use crate::abi::Abi;
use crate::signal::{SIGTTIN, SIGTTOU, UNBLOCKABLE};
use crate::thread::Thread;
use crate::user;

/// `struct iovec`: addresses and lengths.
pub(super) fn vectors(t: &Thread, at: u64, count: u64) -> Result<Vec<[u64; 2]>> {
    if count > 1024 {
        return Err(Errno::EINVAL);
    }
    let word = t.abi().word();
    let one = |i: u64| Ok([t.read_address(at + 2 * word * i)?, t.read_address(at + 2 * word * i + word)?]);
    (0..count).map(one).collect()
}

fn read_vectors(
    t: &Thread,
    at: u64,
    count: u64,
    f: impl FnOnce(&mut [IoSliceMut<'_>]) -> Result<usize>,
) -> Result<Answer> {
    let mut parts = vec![];
    for [at, len] in vectors(t, at, count)? {
        parts.push(IoSliceMut::new(user::buffer(at, len)?));
    }
    ok(f(&mut parts))
}

fn write_vectors(
    t: &Thread,
    at: u64,
    count: u64,
    f: impl FnOnce(&[IoSlice<'_>]) -> Result<usize>,
) -> Result<Answer> {
    let mut parts = vec![];
    for [at, len] in vectors(t, at, count)? {
        parts.push(IoSlice::new(user::input(at, len)?));
    }
    ok(f(&parts))
}

/// A relative time from `struct timespec`. A null pointer is "for ever".
pub(super) fn time_limit(t: &Thread, at: u64) -> Result<Option<Duration>> {
    if at == 0 {
        return Ok(None);
    }
    let [sec, nsec]: [i64; 2] = t.longs(at)?;
    if sec < 0 || !(0..1_000_000_000).contains(&nsec) {
        return Err(Errno::EINVAL);
    }
    Ok(Some(Duration::new(sec as u64, nsec as u32)))
}

/// Runs a call that waits with another signal mask.
fn with_mask<T>(t: &mut Thread, mask: u64, f: impl FnOnce(&Os) -> Result<T>) -> Result<T> {
    if mask != 0 {
        let new = user::read::<u64>(mask)? & !UNBLOCKABLE;
        // `deliver` puts the old mask back after a handler has got its frame.
        t.saved_mask = Some(std::mem::replace(&mut t.sigmask, new));
        if crate::stop::wakes(t).is_some() {
            return Err(Errno::EINTR);
        }
    }
    let os = t.os().clone();
    f(&os)
}

fn epoll_wait(t: &mut Thread, a: Args, timeout: Option<Duration>) -> Result<Answer> {
    let max = a[2] as i32;
    if max <= 0 {
        return Err(Errno::EINVAL);
    }
    let mut events = vec![EpollEvent::default(); max.min(1024) as usize];
    let n = with_mask(t, a[4], |os| os.epoll_wait(a[0] as i32, &mut events, timeout))?;
    for (i, e) in events[..n].iter().enumerate() {
        if t.abi() == Abi::X86_64 {
            // Without a gap between both parts.
            let parts = [e.events, e.data as u32, (e.data >> 32) as u32];
            user::write(a[1] + 12 * i as u64, parts)?;
        } else {
            // On arm64 the data begin at a multiple of 8.
            user::write(a[1] + 16 * i as u64, [e.events as u64, e.data])?;
        }
    }
    Ok(n.into())
}

/// `pselect6` over `poll`. The last argument leads to a mask and its size.
fn pselect(t: &mut Thread, a: Args) -> Result<Answer> {
    let mask = if a[5] == 0 { 0 } else { t.read_address(a[5])? };
    let limit = time_limit(t, a[4])?;
    select(t, a, limit, mask)
}

fn select(t: &mut Thread, a: Args, limit: Option<Duration>, mask: u64) -> Result<Answer> {
    let count = a[0] as i32;
    if !(0..=1024).contains(&count) {
        return Err(Errno::EINVAL);
    }
    let words = (count as usize).div_ceil(64);
    let mut sets = [[0u64; 16]; 3];
    for (set, at) in sets.iter_mut().zip(&a[1..4]) {
        for (i, w) in set.iter_mut().enumerate().take(if *at == 0 { 0 } else { words }) {
            *w = user::read(at + 8 * i as u64)?;
        }
    }
    let bits = [POLLIN | POLLHUP | POLLERR, POLLOUT | POLLERR, POLLPRI];
    let has = |set: &[u64; 16], fd: i32| set[fd as usize / 64] >> (fd % 64) & 1 != 0;
    let mut fds: Vec<PollFd> = vec![];
    for fd in 0..count {
        let events = (0..3).filter(|k| has(&sets[*k], fd)).fold(0, |e, k| e | [POLLIN, POLLOUT, POLLPRI][k]);
        if events != 0 {
            fds.push(PollFd { fd, events: events as i16, revents: 0 });
        }
    }
    with_mask(t, mask, |os| os.poll(&mut fds, limit))?;
    if fds.iter().any(|p| p.revents as u32 & POLLNVAL != 0) {
        return Err(Errno::EBADF);
    }
    let mut found = 0u64;
    let mut out = [[0u64; 16]; 3];
    for p in &fds {
        for k in 0..3 {
            if has(&sets[k], p.fd) && p.revents as u16 as u32 & bits[k] != 0 {
                out[k][p.fd as usize / 64] |= 1 << (p.fd % 64);
                found += 1;
            }
        }
    }
    for (set, at) in out.iter().zip(&a[1..4]) {
        for (i, w) in set.iter().enumerate().take(if *at == 0 { 0 } else { words }) {
            user::write(at + 8 * i as u64, *w)?;
        }
    }
    Ok(found.into())
}

/// `ppoll`, or `poll` without a mask.
fn poll(t: &mut Thread, a: Args, limit: Option<Duration>, mask: u64) -> Result<Answer> {
    if a[1] > 32768 {
        return Err(Errno::EINVAL);
    }
    let mut fds = vec![];
    for i in 0..a[1] {
        let [fd, events] = user::read::<[i32; 2]>(a[0] + 8 * i)?;
        fds.push(PollFd { fd, events: events as i16, revents: 0 });
    }
    let n = with_mask(t, mask, |os| os.poll(&mut fds, limit))?;
    for (i, p) in fds.iter().enumerate() {
        user::write(a[0] + 8 * i as u64 + 6, p.revents.to_le_bytes())?;
    }
    Ok(n.into())
}

/// A time of 0 milliseconds or more. A negative one is "for ever".
fn millis(v: i32) -> Option<Duration> {
    u64::try_from(v).ok().map(Duration::from_millis)
}

/// `struct flock`: type, whence, start, length.
fn record_lock(os: &Os, fd: i32, command: i32, at: u64) -> Result<Answer> {
    if let Some(found) = lock(os, fd, command, &user::read(at)?)? {
        user::write(at, found)?;
    }
    Ok(0u64.into())
}

/// Returns the structure to write back when the call asks for a lock that stands in the way.
pub(super) fn lock(os: &Os, fd: i32, command: i32, b: &[u8; 32]) -> Result<Option<[u8; 32]>> {
    let kind = i16::from_le_bytes([b[0], b[1]]) as i32;
    let whence = i16::from_le_bytes([b[2], b[3]]) as i32;
    let word = |i: usize| i64::from_le_bytes(b[i..i + 8].try_into().unwrap_or([0; 8]));
    let base = match whence {
        SEEK_SET => 0,
        SEEK_CUR => os.lseek(fd, 0, SEEK_CUR)? as i64,
        SEEK_END => os.fstat(fd)?.size,
        _ => return Err(Errno::EINVAL),
    };
    let (start, len) = (base + word(8), word(16));
    if !(F_RDLCK..=F_UNLCK).contains(&kind) {
        return Err(Errno::EINVAL);
    }
    match command {
        F_OFD_SETLK | F_OFD_SETLKW => {
            os.ofd_lock(fd, kind, start, len, command == F_OFD_SETLKW)?;
            Ok(None)
        }
        F_SETLK | F_SETLKW => {
            os.record_lock(fd, kind, start, len, command == F_SETLKW)?;
            Ok(None)
        }
        _ => {
            let mut b = *b;
            // Without a lock in the way, only the type changes.
            let mut there = F_UNLCK;
            if let Some(found) = os.find_lock(fd, kind, start, len, command == F_OFD_GETLK)? {
                there = if found.exclusive { F_WRLCK } else { F_RDLCK };
                b[2..4].copy_from_slice(&(SEEK_SET as i16).to_le_bytes());
                b[8..16].copy_from_slice(&found.start.to_le_bytes());
                b[16..24].copy_from_slice(&found.len.to_le_bytes());
                b[24..28].copy_from_slice(&found.pid.to_le_bytes());
            }
            b[..2].copy_from_slice(&(there as i16).to_le_bytes());
            Ok(Some(b))
        }
    }
}

/// The result of a read. A program that may not have the keys of its terminal gets a signal.
fn keys(t: &Thread, fd: i32, result: Result<usize>) -> Result<Answer> {
    if result == Err(Errno::EIO) && t.os().is_behind(fd) {
        crate::stop::behind(t, SIGTTIN)?;
    }
    ok(result)
}

fn ioctl(t: &Thread, fd: i32, request: u32, arg: u64) -> Result<Answer> {
    let os = t.os();
    if matches!(request, TCSETS | TCSETSW | TCSETSF | TCSETS2 | TCSETSW2 | TCSETSF2 | TIOCSPGRP)
        && os.is_behind(fd)
    {
        crate::stop::behind(t, SIGTTOU)?;
    }
    // The size of what the argument points to is in the number for most requests.
    let (size, writes) = match request {
        // `struct termios` of the kernel, and the size of a window.
        TCGETS => (36, true),
        TCSETS | TCSETSW | TCSETSF => (36, false),
        TIOCGWINSZ => (8, true),
        TIOCSWINSZ => (8, false),
        TIOCGPGRP | TIOCGSID | TIOCOUTQ => (4, true),
        TIOCSPGRP => (4, false),
        FIONBIO => (4, false),
        FIONREAD => (4, true),
        0x4004_667f | 0x5450 | 0x5451 => (0, false),
        // About a network interface, with a name and a value.
        0x8910..=0x8933 => (40, true),
        ASHMEM_SET_SIZE | ASHMEM_SET_PROT_MASK => (0, false),
        _ => ((request >> 16 & 0x3fff) as usize, request >> 31 != 0),
    };
    // `RNDGETENTCNT`: the bits of entropy that the kernel has. Old C libraries want to know before they use random numbers.
    if request == 0x8004_5200 && matches!(&*os.file(fd)?.path(), "/dev/urandom" | "/dev/random") {
        return ok(user::write(arg, 256i32));
    }
    if matches!(request, 0x5450 | 0x5451) {
        // `FIONCLEX` and `FIOCLEX`.
        return ok(os.set_cloexec(fd, request == 0x5451));
    }
    let mut data = if size == 0 { vec![] } else { user::read_bytes(arg, size)? };
    let r = os.ioctl(fd, request, arg as usize, &mut data)?;
    if writes {
        user::write_bytes(arg, &data)?;
    }
    Ok(r.into())
}

pub fn call(t: &mut Thread, number: u32, a: Args) -> Option<Result<Answer>> {
    let os = t.os().clone();
    let os = &*os;
    let (fd, i1, i2, i3) = (a[0] as i32, a[1] as i32, a[2] as i32, a[3] as i32);
    let mut run = || -> Result<Answer> {
        match number {
            19 => ok(os.eventfd(a[0] as u32, i1)),
            20 => ok(os.epoll_create(fd)),
            21 => {
                let event = match t.abi() {
                    _ if a[3] == 0 => EpollEvent::default(),
                    Abi::X86_64 => {
                        let [events, low, high]: [u32; 3] = user::read(a[3])?;
                        EpollEvent { events, data: low as u64 | (high as u64) << 32 }
                    }
                    _ => {
                        let [events, data]: [u64; 2] = user::read(a[3])?;
                        EpollEvent { events: events as u32, data }
                    }
                };
                ok(os.epoll_ctl(fd, i1, i2, event))
            }
            22 => epoll_wait(t, a, millis(i3)),
            441 => epoll_wait(t, a, time_limit(t, a[3])?),
            23 => ok(os.dup(fd)),
            24 => {
                if fd == i1 || i2 & !O_CLOEXEC != 0 {
                    return Err(Errno::EINVAL);
                }
                ok(os.dup2(fd, i1, i2 & O_CLOEXEC != 0))
            }
            25 => match i1 {
                F_GETLK | F_SETLK | F_SETLKW | F_OFD_GETLK | F_OFD_SETLK | F_OFD_SETLKW => {
                    record_lock(os, fd, i1, a[2])
                }
                F_GETFL if t.abi() == Abi::X86_64 => {
                    ok(os.fcntl(fd, i1, 0).map(|f| x86_64::open_flags_back(f as u64)))
                }
                _ => ok(os.fcntl(fd, i1, a[2] as i64)),
            },
            26 => ok(os.inotify_init(fd)),
            27 => ok(os.inotify_add_watch(fd, user::text(a[1])?, a[2] as u32)),
            28 => ok(os.inotify_rm_watch(fd, i1)),
            29 => ioctl(t, fd, a[1] as u32, a[2]),
            32 => ok(os.flock(fd, i1)),
            57 => ok(os.close(fd)),
            436 => ok(os.close_range(fd, if i1 < 0 { i32::MAX } else { i1 }, i2 & 4 != 0)),
            59 => {
                let (r, w) = os.pipe2(i1)?;
                user::write(a[0], [r, w]).inspect_err(|_| {
                    let _ = (os.close(r), os.close(w));
                })?;
                Ok(0u64.into())
            }
            62 => ok(os.lseek(fd, a[1] as i64, i2)),
            63 => keys(t, fd, os.read(fd, user::buffer(a[1], a[2])?)),
            64 => ok(os.write(fd, user::input(a[1], a[2])?)),
            65 => match read_vectors(t, a[1], a[2], |v| os.readv(fd, v)) {
                Err(e) => keys(t, fd, Err(e)),
                read => read,
            },
            66 => write_vectors(t, a[1], a[2], |v| os.writev(fd, v)),
            67 => ok(os.pread(fd, user::buffer(a[1], a[2])?, a[3] as i64)),
            68 => ok(os.pwrite(fd, user::input(a[1], a[2])?, a[3] as i64)),
            69 | 286 if a[3] as i64 != -1 => read_vectors(t, a[1], a[2], |v| {
                let (mut at, mut sum) = (a[3] as i64, 0);
                for part in v {
                    let n = os.pread(fd, part, at)?;
                    (at, sum) = (at + n as i64, sum + n);
                    if n < part.len() {
                        break;
                    }
                }
                Ok(sum)
            }),
            70 | 287 if a[3] as i64 != -1 => write_vectors(t, a[1], a[2], |v| {
                let (mut at, mut sum) = (a[3] as i64, 0);
                for part in v {
                    let n = os.pwrite(fd, part, at)?;
                    (at, sum) = (at + n as i64, sum + n);
                    if n < part.len() {
                        break;
                    }
                }
                Ok(sum)
            }),
            286 => read_vectors(t, a[1], a[2], |v| os.readv(fd, v)),
            287 => write_vectors(t, a[1], a[2], |v| os.writev(fd, v)),
            71 => {
                if a[2] == 0 {
                    return ok(os.sendfile(fd, i1, None, a[3] as usize));
                }
                let mut at: i64 = user::read(a[2])?;
                let r = os.sendfile(fd, i1, Some(&mut at), a[3] as usize);
                user::write(a[2], at)?;
                ok(r)
            }
            285 => {
                // `copy_file_range` with places of its own in both files.
                let mut from: Option<i64> = if a[1] == 0 { None } else { Some(user::read(a[1])?) };
                if a[3] != 0 {
                    os.lseek(i2, user::read(a[3])?, SEEK_SET)?;
                }
                let n = os.sendfile(i2, fd, from.as_mut(), a[4] as usize)?;
                if let Some(at) = from {
                    user::write(a[1], at)?;
                }
                Ok(n.into())
            }
            72 => pselect(t, a),
            73 => poll(t, a, time_limit(t, a[2])?, a[3]),
            x86_64::POLL => poll(t, a, millis(i2), 0),
            x86_64::SELECT => {
                // Seconds and microseconds.
                let limit = if a[4] == 0 { None } else { Some(t.longs::<2>(a[4])?) };
                if limit.is_some_and(|[s, us]| s < 0 || us < 0) {
                    return Err(Errno::EINVAL);
                }
                let limit = limit.map(|[s, us]| {
                    Duration::from_secs(s as u64).saturating_add(Duration::from_micros(us as u64))
                });
                select(t, a, limit, 0)
            }
            x86_64::DUP2 if fd == i1 => ok(os.file(fd).map(|_| i1)),
            x86_64::DUP2 => ok(os.dup2(fd, i1, false)),
            85 => ok(os.timerfd_create(fd, i1)),
            86 => {
                // Period, then the first end.
                let v: [i64; 4] = t.longs(a[2])?;
                let nanos = |s: i64, n: i64| {
                    if s < 0 || !(0..1_000_000_000).contains(&n) {
                        Err(Errno::EINVAL)
                    } else {
                        Ok(s.saturating_mul(1_000_000_000) + n)
                    }
                };
                let old = os.timerfd_settime(fd, i1, nanos(v[2], v[3])?, nanos(v[0], v[1])?)?;
                if a[3] != 0 {
                    t.put_longs(a[3], timer_value(old))?;
                }
                Ok(0u64.into())
            }
            87 => ok(t.put_longs(a[1], timer_value(os.timerfd_gettime(fd)?))),
            // Advice about reading ahead.
            213 | 223 => ok(os.file(fd).map(|_| ())),
            279 => ok(os.memfd_create(&String::from_utf8_lossy(&user::text(a[0])?), i1)),
            _ => not_here(),
        }
    };
    here(run())
}

/// `struct itimerspec` from the time left and the period.
fn timer_value((left, period): (i64, i64)) -> [i64; 4] {
    const S: i64 = 1_000_000_000;
    [period / S, period % S, left / S, left % S]
}
