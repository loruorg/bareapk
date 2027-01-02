//! Calls with paths, and the state of files.

use bareapk_os::abi::{AT_EMPTY_PATH, AT_FDCWD};
use bareapk_os::{Errno, Os, Result, Stat, StatFs, Time};

use super::{Answer, Args, ok};
use crate::abi::Abi;
use crate::thread::Thread;
use crate::user;

/// `struct stat` of x86-64. The number of links has 64 bits there, and comes before the mode.
fn stat_bytes_x86(s: &Stat) -> [u8; 144] {
    let mut b = [0; 144];
    let mut put = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
    put(0, &s.dev.to_le_bytes());
    put(8, &s.ino.to_le_bytes());
    put(16, &(s.nlink as u64).to_le_bytes());
    put(24, &s.mode.to_le_bytes());
    put(28, &s.uid.to_le_bytes());
    put(32, &s.gid.to_le_bytes());
    put(40, &s.rdev.to_le_bytes());
    put(48, &s.size.to_le_bytes());
    put(56, &s.blksize.to_le_bytes());
    put(64, &s.blocks.to_le_bytes());
    for (i, t) in [s.atime, s.mtime, s.ctime].iter().enumerate() {
        put(72 + 16 * i, &t.sec.to_le_bytes());
        put(80 + 16 * i, &t.nsec.to_le_bytes());
    }
    b
}

/// The path that a folder and a text name, for a call that needs it as one text.
pub(super) fn path_at(t: &Thread, folder: i32, at: u64, flags: i32) -> Result<String> {
    let path = String::from_utf8_lossy(&user::text(at)?).into_owned();
    if path.starts_with('/') || folder == AT_FDCWD && !path.is_empty() {
        return Ok(path);
    }
    if path.is_empty() && flags & AT_EMPTY_PATH == 0 {
        return Err(Errno::ENOENT);
    }
    let folder = t.os().file(folder)?.path();
    Ok(if path.is_empty() { folder } else { format!("{folder}/{path}") })
}

fn write_stat(abi: Abi, at: u64, s: &Stat) -> Result<()> {
    if abi == Abi::X86_64 { user::write(at, stat_bytes_x86(s)) } else { user::write(at, stat_bytes(s)) }
}

/// `struct stat` of arm64.
fn stat_bytes(s: &Stat) -> [u8; 128] {
    let mut b = [0; 128];
    let mut put = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
    put(0, &s.dev.to_le_bytes());
    put(8, &s.ino.to_le_bytes());
    put(16, &s.mode.to_le_bytes());
    put(20, &s.nlink.to_le_bytes());
    put(24, &s.uid.to_le_bytes());
    put(28, &s.gid.to_le_bytes());
    put(32, &s.rdev.to_le_bytes());
    put(48, &s.size.to_le_bytes());
    put(56, &(s.blksize as i32).to_le_bytes());
    put(64, &s.blocks.to_le_bytes());
    for (i, t) in [s.atime, s.mtime, s.ctime].iter().enumerate() {
        put(72 + 16 * i, &t.sec.to_le_bytes());
        put(80 + 16 * i, &t.nsec.to_le_bytes());
    }
    b
}

fn statx_bytes(s: &Stat) -> [u8; 256] {
    let mut b = [0; 256];
    let mut put = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
    // All of the basic fields.
    put(0, &0x7ffu32.to_le_bytes());
    put(4, &(s.blksize as u32).to_le_bytes());
    put(16, &s.nlink.to_le_bytes());
    put(20, &s.uid.to_le_bytes());
    put(24, &s.gid.to_le_bytes());
    put(28, &(s.mode as u16).to_le_bytes());
    put(32, &s.ino.to_le_bytes());
    put(40, &s.size.to_le_bytes());
    put(48, &s.blocks.to_le_bytes());
    for (at, t) in [(64, s.atime), (96, s.ctime), (112, s.mtime)] {
        put(at, &t.sec.to_le_bytes());
        put(at + 8, &(t.nsec as u32).to_le_bytes());
    }
    let (major, minor) = ((s.dev >> 8) as u32 & 0xfff, (s.dev & 0xff) as u32);
    put(136, &major.to_le_bytes());
    put(140, &minor.to_le_bytes());
    b
}

fn statfs_bytes(s: &StatFs) -> [u8; 120] {
    let mut b = [0; 120];
    let words = [
        s.kind as u64,
        s.bsize,
        s.blocks,
        s.bfree,
        s.bavail,
        s.files,
        s.ffree,
        0,
        s.namemax,
        s.bsize,
        s.flags | 0x20,
    ];
    for (i, w) in words.iter().enumerate() {
        b[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
    }
    b
}

/// The two times of `utimensat`. A null pointer means "now" for both.
fn two_times(t: &Thread, at: u64) -> Result<(Option<Time>, Option<Time>)> {
    const NOW: i64 = 0x3fff_ffff;
    const OMIT: i64 = 0x3fff_fffe;
    if at == 0 {
        return Ok((Some(t.os().wall()), Some(t.os().wall())));
    }
    let v: [i64; 4] = t.longs(at)?;
    let one = |sec: i64, nsec: i64| match nsec {
        NOW => Ok(Some(t.os().wall())),
        OMIT => Ok(None),
        0..1_000_000_000 => Ok(Some(Time { sec, nsec })),
        _ => Err(Errno::EINVAL),
    };
    Ok((one(v[0], v[1])?, one(v[2], v[3])?))
}

fn getdents(os: &Os, abi: Abi, fd: i32, at: u64, len: usize) -> Result<usize> {
    let mut b = Vec::with_capacity(len.min(1 << 16));
    let mut full = false;
    os.next_entries(fd, |entries, first| {
        let mut n = 0;
        for (i, e) in entries.iter().enumerate() {
            let name = bareapk_os::fs::names::to_bytes(&e.name);
            // Number, offset of the next entry, length, type, name with a zero, all up to a multiple of 8.
            let size = (19 + name.len() + 1).next_multiple_of(8);
            if b.len() + size > len {
                full = true;
                break;
            }
            let start = b.len();
            let ino = if abi == Abi::Arm32 { super::arm32::file_number(e.ino).into() } else { e.ino };
            b.extend(ino.to_le_bytes());
            b.extend((first + i as u64 + 1).to_le_bytes());
            b.extend((size as u16).to_le_bytes());
            b.push(e.kind);
            b.extend_from_slice(&name);
            b.resize(start + size, 0);
            n += 1;
        }
        n
    })?;
    if b.is_empty() && full {
        return Err(Errno::EINVAL);
    }
    user::write_bytes(at, &b)?;
    Ok(b.len())
}

fn xattr(value: Result<Vec<u8>>, at: u64, size: u64) -> Result<Answer> {
    let v = value?;
    if size != 0 {
        if v.len() as u64 > size {
            return Err(Errno::ERANGE);
        }
        user::write_bytes(at, &v)?;
    }
    Ok(v.len().into())
}

/// `setxattr`, `getxattr`, `listxattr` and `removexattr`. Each has a form for a path, one that follows no link at its end, and
/// one for a descriptor.
fn attributes(os: &Os, number: u32, a: Args) -> Result<Answer> {
    let (what, form) = ((number - 5) / 3, (number - 5) % 3);
    let file = if form == 2 {
        let path = os.file(a[0] as i32)?.path().to_owned();
        if !path.starts_with('/') {
            return Err(if what == 1 { Errno::ENODATA } else { Errno::EOPNOTSUPP });
        }
        path.into_bytes()
    } else {
        user::text(a[0])?
    };
    let follow = form != 1;
    let name = || user::text(a[1]).map(|n| String::from_utf8_lossy(&n).into_owned());
    match what {
        0 => {
            // `XATTR_SIZE_MAX`.
            if a[3] > 65536 {
                return Err(Errno::E2BIG);
            }
            let value = if a[3] == 0 { Vec::new() } else { user::read_bytes(a[2], a[3] as usize)? };
            ok(os.setxattr(file, &name()?, &value, a[4] as i32, follow))
        }
        1 => xattr(os.getxattr(file, &name()?, follow), a[2], a[3]),
        2 => {
            let names = os.listxattr(file, follow)?;
            let all = names.iter().flat_map(|n| n.bytes().chain([0])).collect();
            xattr(Ok(all), a[1], a[2])
        }
        _ => ok(os.removexattr(file, &name()?, follow)),
    }
}

pub fn call(t: &mut Thread, number: u32, a: Args) -> Option<Result<Answer>> {
    let abi = t.abi();
    let os = t.os().clone();
    let os = &*os;
    let (d0, i1, i2, i3, i4) = (a[0] as i32, a[1] as i32, a[2] as i32, a[3] as i32, a[4] as i32);
    let path = user::text;
    let run = || -> Result<Answer> {
        match number {
            5..=16 => attributes(os, number, a),
            17 => {
                let mut cwd = os.getcwd();
                cwd.push(0);
                if cwd.len() as u64 > a[1] {
                    return Err(Errno::ERANGE);
                }
                user::write_bytes(a[0], &cwd)?;
                Ok(cwd.len().into())
            }
            33 => ok(os.mknodat(d0, path(a[1])?, i2 as u32)),
            34 => ok(os.mkdirat(d0, path(a[1])?, i2 as u32)),
            35 => ok(os.unlinkat(d0, path(a[1])?, i2)),
            36 => ok(os.symlinkat(path(a[0])?, i1, path(a[2])?)),
            37 => ok(os.linkat(d0, path(a[1])?, i2, path(a[3])?, i4)),
            38 => ok(os.renameat2(d0, path(a[1])?, i2, path(a[3])?, 0)),
            276 => ok(os.renameat2(d0, path(a[1])?, i2, path(a[3])?, i4)),
            43 => ok(user::write(a[1], statfs_bytes(&os.statfs(path(a[0])?)?))),
            44 => ok(user::write(a[1], statfs_bytes(&os.fstatfs(d0)?))),
            45 => ok(os.truncate(path(a[0])?, a[1] as i64)),
            46 => ok(os.ftruncate(d0, a[1] as i64)),
            47 => ok(os.fallocate(d0, i1, a[2] as i64, a[3] as i64)),
            48 => ok(os.faccessat(d0, path(a[1])?, i2, 0)),
            439 => ok(os.faccessat(d0, path(a[1])?, i2, i3)),
            49 => ok(os.chdir(path(a[0])?)),
            50 => ok(os.fchdir(d0)),
            52 => ok(os.fchmod(d0, i1 as u32)),
            53 => ok(os.fchmodat(d0, path(a[1])?, i2 as u32)),
            54 => ok(os.fchownat(d0, path(a[1])?, a[2] as u32, a[3] as u32, i4)),
            55 => ok(os.fchown(d0, a[1] as u32, a[2] as u32)),
            56 => ok(os.openat(d0, path(a[1])?, i2, i3 as u32)),
            61 => ok(getdents(os, abi, d0, a[1], a[2] as u32 as usize)),
            78 => {
                let target = os.readlinkat(d0, path(a[1])?)?;
                let n = target.len().min(a[3] as usize);
                user::write_bytes(a[2], &target[..n])?;
                Ok(n.into())
            }
            79 => ok(write_stat(abi, a[2], &os.fstatat(d0, path(a[1])?, i3)?)),
            80 => ok(write_stat(abi, a[1], &os.fstat(d0)?)),
            291 => ok(user::write(a[4], statx_bytes(&os.fstatat(d0, path(a[1])?, i2)?))),
            81 | 267 => Ok(0u64.into()),
            82 => ok(os.fsync(d0, false)),
            83 | 84 => ok(os.fsync(d0, true)),
            88 => {
                let (at, mt) = two_times(t, a[2])?;
                if a[1] == 0 {
                    ok(os.futimens(d0, at, mt))
                } else {
                    ok(os.utimensat(d0, path(a[1])?, at, mt, i3))
                }
            }
            166 => Ok(os.umask(Some(a[0] as u32)).into()),
            _ => Err(NOT_HERE),
        }
    };
    here(run())
}

/// A number that no error has. It stands for "this file does not know the call".
const NOT_HERE: Errno = Errno::from_raw(i32::MAX);

pub(super) fn here(r: Result<Answer>) -> Option<Result<Answer>> {
    if matches!(r, Err(NOT_HERE)) { None } else { Some(r) }
}

pub(super) fn not_here<T>() -> Result<T> {
    Err(NOT_HERE)
}
