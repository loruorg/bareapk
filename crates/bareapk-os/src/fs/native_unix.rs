//! Host files on macOS, Linux and other Unix systems.

use std::ffi::CString;
use std::fs::{File, Metadata};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::Path;

use super::{Errno, Result, StatFs};
use crate::abi::*;
use crate::clock::Time;
use crate::mem::Use;

/// Files can be on a disk that answers late.
pub const HAS_DISK: bool = true;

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
    pub follow: bool,
}

fn convert(m: &Metadata) -> HostStat {
    HostStat {
        ino: m.ino(),
        kind: m.mode() & S_IFMT,
        nlink: m.nlink() as u32,
        size: m.size(),
        blocks: m.blocks(),
        atime: Time { sec: m.atime(), nsec: m.atime_nsec() },
        mtime: Time { sec: m.mtime(), nsec: m.mtime_nsec() },
        ctime: Time { sec: m.ctime(), nsec: m.ctime_nsec() },
    }
}

pub fn stat(path: &Path, follow: bool) -> Result<HostStat> {
    let m = if follow { std::fs::metadata(path) } else { std::fs::symlink_metadata(path) };
    Ok(convert(&m?))
}

pub fn stat_file(file: &File) -> Result<HostStat> {
    Ok(convert(&file.metadata()?))
}

pub fn open(path: &Path, a: Access) -> Result<File> {
    let mut o = File::options();
    // The host always lets us read what the guest may only write, for `mmap` and `pread` of our own.
    o.read(a.read || a.write).write(a.write).truncate(a.truncate).mode(0o600);
    if a.exclusive {
        o.create_new(true);
    } else {
        o.create(a.create);
    }
    o.custom_flags(libc::O_CLOEXEC | if a.follow { 0 } else { libc::O_NOFOLLOW });
    Ok(o.open(path)?)
}

/// Where the host has files that nobody keeps.
pub fn temp_dir() -> std::path::PathBuf {
    std::env::temp_dir()
}

pub fn make_dir(path: &Path) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    Ok(std::fs::DirBuilder::new().mode(0o700).create(path)?)
}

pub fn read_at(file: &File, buf: &mut [u8], at: u64) -> Result<usize> {
    let _use = Use::of(buf);
    loop {
        match file.read_at(buf, at) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            other => return Ok(other?),
        }
    }
}

pub fn write_at(file: &File, buf: &[u8], at: u64) -> Result<usize> {
    let _use = Use::of(buf);
    loop {
        match file.write_at(buf, at) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            other => return Ok(other?),
        }
    }
}

/// `sync_all` of the standard library waits for the platter on macOS, which Linux does not do.
pub fn sync(file: &File, _data_only: bool) -> Result<()> {
    // SAFETY: the descriptor belongs to `file`, which lives through the call.
    match unsafe { libc::fsync(file.as_raw_fd()) } {
        0 => Ok(()),
        _ => Err(Errno::last()),
    }
}

/// Writes the contents of the file to the disk and waits for them, but not for the journal of the file system. False when the
/// system cannot do that.
#[cfg(target_os = "linux")]
pub fn write_contents(file: &File) -> bool {
    let flags =
        libc::SYNC_FILE_RANGE_WAIT_BEFORE | libc::SYNC_FILE_RANGE_WRITE | libc::SYNC_FILE_RANGE_WAIT_AFTER;
    // SAFETY: the descriptor belongs to `file`, which lives through the call. A length of zero means the whole file.
    unsafe { libc::sync_file_range(file.as_raw_fd(), 0, 0, flags) == 0 }
}

/// Elsewhere `sync` does not wait for the changes of other programs.
#[cfg(not(target_os = "linux"))]
pub fn write_contents(_: &File) -> bool {
    false
}

pub fn statfs(path: &Path) -> Result<StatFs> {
    let c = CString::new(path.as_os_str().as_bytes()).map_err(|_| Errno::EINVAL)?;
    let mut s = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: `c` is a C string and `s` is a valid place for the result, which is zeroed and has no invalid values.
    let s = unsafe {
        if libc::statvfs(c.as_ptr(), s.as_mut_ptr()) != 0 {
            return Err(Errno::last());
        }
        s.assume_init()
    };
    // The unit of the block counts is `f_frsize`. Guests expect it to be their page size.
    #[allow(clippy::unnecessary_cast)]
    let scale = |blocks: u64| (blocks as u128 * s.f_frsize as u128 / 4096) as u64;
    #[allow(clippy::unnecessary_cast)]
    Ok(StatFs {
        bsize: 4096,
        blocks: scale(s.f_blocks as u64),
        bfree: scale(s.f_bfree as u64),
        bavail: scale(s.f_bavail as u64),
        files: s.f_files as u64,
        ffree: s.f_ffree as u64,
        namemax: 255,
        ..StatFs::default()
    })
}

/// The name of a file as its folder has it. `None` when the host cannot tell without a look at the whole folder.
#[cfg(target_vendor = "apple")]
pub fn true_name(path: &Path) -> Result<Option<String>> {
    #[repr(C, packed(4))]
    struct Answer {
        len: u32,
        offset: i32,
        size: u32,
        text: [u8; 1024],
    }
    let c = CString::new(path.as_os_str().as_bytes()).map_err(|_| Errno::EINVAL)?;
    let mut ask = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_NAME,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    let mut answer = Answer { len: 0, offset: 0, size: 0, text: [0; 1024] };
    // SAFETY: all three pointers are valid, and the size is that of the answer.
    let r = unsafe {
        libc::getattrlist(
            c.as_ptr(),
            (&raw mut ask).cast(),
            (&raw mut answer).cast(),
            size_of::<Answer>(),
            libc::FSOPT_NOFOLLOW,
        )
    };
    if r != 0 {
        return Err(Errno::last());
    }
    // The offset counts from the field that has it, and the size includes the zero at the end.
    let start = answer.offset as usize - 8;
    let end = start + (answer.size as usize).saturating_sub(1);
    let text = answer.text.get(start..end).ok_or(Errno::EIO)?;
    Ok(Some(String::from_utf8_lossy(text).into_owned()))
}

#[cfg(not(target_vendor = "apple"))]
pub fn true_name(_path: &Path) -> Result<Option<String>> {
    Ok(None)
}

pub fn set_times(path: &Path, atime: Option<Time>, mtime: Option<Time>) -> Result<()> {
    let one = |t: Option<Time>| match t {
        Some(t) => libc::timespec { tv_sec: t.sec as _, tv_nsec: t.nsec as _ },
        None => libc::timespec { tv_sec: 0, tv_nsec: libc::UTIME_OMIT as _ },
    };
    let c = CString::new(path.as_os_str().as_bytes()).map_err(|_| Errno::EINVAL)?;
    let times = [one(atime), one(mtime)];
    // SAFETY: `c` is a C string and `times` has the two entries that the call reads.
    match unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), times.as_ptr(), libc::AT_SYMLINK_NOFOLLOW) } {
        0 => Ok(()),
        _ => Err(Errno::last()),
    }
}
