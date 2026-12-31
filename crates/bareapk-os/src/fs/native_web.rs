//! Files of the host for a program in a browser. They are the files that the program itself has in memory, and come through the
//! file calls of WASI.

use std::ffi::CString;
use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::Path;

use super::{Errno, Result, StatFs};
use crate::abi::*;
use crate::clock::Time;

/// All files are in memory, and nobody waits for them.
pub const HAS_DISK: bool = false;

/// `stat` as the host gives it, with Linux file types.
#[derive(Clone, Copy, Debug)]
pub struct HostStat {
    pub ino: u64,
    pub kind: u32,
    pub nlink: u32,
    pub size: u64,
    pub blocks: u64,
    pub atime: Time,
    pub mtime: Time,
    pub ctime: Time,
}

#[derive(Clone, Copy, Default)]
pub struct Access {
    pub read: bool,
    pub write: bool,
    pub create: bool,
    pub exclusive: bool,
    pub truncate: bool,
    #[allow(dead_code)]
    pub follow: bool,
}

fn name(path: &Path) -> Result<CString> {
    CString::new(path.as_os_str().as_encoded_bytes()).map_err(|_| Errno::EINVAL)
}

fn asked(ask: impl FnOnce(*mut libc::stat) -> i32) -> Result<HostStat> {
    let mut s = std::mem::MaybeUninit::<libc::stat>::zeroed();
    if ask(s.as_mut_ptr()) != 0 {
        return Err(Errno::last());
    }
    // SAFETY: the call has filled it, and all fields are numbers.
    let s = unsafe { s.assume_init() };
    let time = |t: libc::timespec| Time { sec: t.tv_sec, nsec: t.tv_nsec.into() };
    Ok(HostStat {
        ino: s.st_ino,
        kind: s.st_mode & S_IFMT,
        nlink: s.st_nlink as u32,
        size: s.st_size as u64,
        blocks: (s.st_size as u64).div_ceil(512),
        atime: time(s.st_atim),
        mtime: time(s.st_mtim),
        ctime: time(s.st_ctim),
    })
}

pub fn stat(path: &Path, follow: bool) -> Result<HostStat> {
    let name = name(path)?;
    // SAFETY: the name is a C string, and the place for the answer is valid.
    asked(|to| unsafe {
        if follow { libc::stat(name.as_ptr(), to) } else { libc::lstat(name.as_ptr(), to) }
    })
}

pub fn stat_file(file: &File) -> Result<HostStat> {
    // SAFETY: the descriptor belongs to `file`, and the place for the answer is valid.
    asked(|to| unsafe { libc::fstat(file.as_raw_fd(), to) })
}

pub fn open(path: &Path, a: Access) -> Result<File> {
    let mut o = File::options();
    o.read(a.read || a.write).write(a.write).truncate(a.truncate);
    if a.exclusive {
        o.create_new(true);
    } else {
        o.create(a.create);
    }
    Ok(o.open(path)?)
}

/// The library of the target does not know one.
pub fn temp_dir() -> std::path::PathBuf {
    "/tmp".into()
}

pub fn make_dir(path: &Path) -> Result<()> {
    Ok(std::fs::create_dir(path)?)
}

pub fn read_at(file: &File, buf: &mut [u8], at: u64) -> Result<usize> {
    let at = libc::off_t::try_from(at).map_err(|_| Errno::EINVAL)?;
    // SAFETY: the pointer and the length are those of `buf`, and the descriptor belongs to `file`.
    let n = unsafe { libc::pread(file.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), at) };
    usize::try_from(n).map_err(|_| Errno::last())
}

pub fn write_at(file: &File, buf: &[u8], at: u64) -> Result<usize> {
    let at = libc::off_t::try_from(at).map_err(|_| Errno::EINVAL)?;
    // SAFETY: as above.
    let n = unsafe { libc::pwrite(file.as_raw_fd(), buf.as_ptr().cast(), buf.len(), at) };
    usize::try_from(n).map_err(|_| Errno::last())
}

/// There is no disk that somebody could wait for.
pub fn sync(_file: &File, _data_only: bool) -> Result<()> {
    Ok(())
}

pub fn write_contents(_: &File) -> bool {
    false
}

/// The files are in the memory of the program, and nobody counts what is left for them. So this gives the memory that a program
/// can have at most.
pub fn statfs(_: &Path) -> Result<StatFs> {
    const BLOCKS: u64 = (1 << 30) / 4096;
    Ok(StatFs {
        bsize: 4096,
        blocks: BLOCKS,
        bfree: BLOCKS / 2,
        bavail: BLOCKS / 2,
        files: BLOCKS,
        ffree: BLOCKS / 2,
        namemax: 255,
        ..StatFs::default()
    })
}

/// The names of files in memory are as somebody has written them.
pub fn true_name(_path: &Path) -> Result<Option<String>> {
    Ok(None)
}

pub fn set_times(path: &Path, atime: Option<Time>, mtime: Option<Time>) -> Result<()> {
    let mut times = std::fs::FileTimes::new();
    if let Some(t) = atime {
        times = times.set_accessed(t.into());
    }
    if let Some(t) = mtime {
        times = times.set_modified(t.into());
    }
    Ok(File::options().read(true).open(path)?.set_times(times)?)
}
