//! Host files on Windows. Every handle allows others to read, write and delete, as on Linux.

use std::fs::File;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::Path;

use windows_sys::Win32::Foundation::{FILETIME, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_WRITE_ATTRIBUTES,
    FindClose, FindFirstFileW, GetDiskFreeSpaceExW, GetFileInformationByHandle, SetFileTime,
    WIN32_FIND_DATAW,
};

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

/// The part of a file's number that says which one it is. Above it, NTFS counts how often the number was used before, and programs for
/// 32 bits have no place for that.
const NUMBER: u64 = (1 << 48) - 1;
/// Seconds between 1601 and 1970.
const EPOCH: i64 = 11_644_473_600;

fn from_filetime(t: FILETIME) -> Time {
    let ticks = ((t.dwHighDateTime as i64) << 32) | t.dwLowDateTime as i64;
    Time { sec: ticks / 10_000_000 - EPOCH, nsec: ticks % 10_000_000 * 100 }
}

fn to_filetime(t: Time) -> FILETIME {
    let ticks = (t.sec + EPOCH) * 10_000_000 + t.nsec / 100;
    FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 }
}

fn open_attributes(path: &Path, access: u32, follow: bool) -> Result<File> {
    let link = if follow { 0 } else { FILE_FLAG_OPEN_REPARSE_POINT };
    Ok(File::options().access_mode(access).custom_flags(FILE_FLAG_BACKUP_SEMANTICS | link).open(path)?)
}

pub fn stat(path: &Path, follow: bool) -> Result<HostStat> {
    stat_file(&open_attributes(path, FILE_READ_ATTRIBUTES, follow)?)
}

pub fn stat_file(file: &File) -> Result<HostStat> {
    // SAFETY: the structure is plain data, for which zeros are valid.
    let mut i: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the handle belongs to `file`, and `i` is a valid place for the result.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut i) } == 0 {
        return Err(Errno::last());
    }
    let size = ((i.nFileSizeHigh as u64) << 32) | i.nFileSizeLow as u64;
    let kind = if i.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
        S_IFDIR
    } else if i.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 && size == 0 {
        S_IFLNK
    } else {
        S_IFREG
    };
    let mtime = from_filetime(i.ftLastWriteTime);
    Ok(HostStat {
        ino: (((i.nFileIndexHigh as u64) << 32) | i.nFileIndexLow as u64) & NUMBER,
        kind,
        nlink: i.nNumberOfLinks,
        size: if kind == S_IFDIR { 4096 } else { size },
        blocks: size.div_ceil(4096) * 8,
        atime: from_filetime(i.ftLastAccessTime),
        mtime,
        ctime: mtime.max(from_filetime(i.ftCreationTime)),
    })
}

pub fn open(path: &Path, a: Access) -> Result<File> {
    let mut o = File::options();
    o.read(a.read || a.write).write(a.write).truncate(a.truncate);
    if a.exclusive {
        o.create_new(true);
    } else {
        o.create(a.create);
    }
    if !a.follow && !a.truncate {
        o.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    Ok(o.open(path)?)
}

/// Where the host has files that nobody keeps.
pub fn temp_dir() -> std::path::PathBuf {
    std::env::temp_dir()
}

pub fn make_dir(path: &Path) -> Result<()> {
    Ok(std::fs::create_dir(path)?)
}

pub fn read_at(file: &File, buf: &mut [u8], at: u64) -> Result<usize> {
    let _use = Use::of(buf);
    Ok(file.seek_read(buf, at)?)
}

pub fn write_at(file: &File, buf: &[u8], at: u64) -> Result<usize> {
    let _use = Use::of(buf);
    Ok(file.seek_write(buf, at)?)
}

/// There is no call that waits only for the contents.
pub fn write_contents(_: &File) -> bool {
    false
}

pub fn sync(file: &File, _data_only: bool) -> Result<()> {
    match file.sync_all() {
        // A handle that may only read cannot flush, and has nothing to flush.
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Ok(()),
        other => Ok(other?),
    }
}

/// A path for the functions of the system. They take a long one only in its exact form.
fn wide(path: &Path) -> Vec<u16> {
    /// The longest path without that form, with room for the name of a file.
    const SHORT: usize = 247;
    let mut all: Vec<u16> = path.as_os_str().encode_wide().collect();
    let has_drive = all.get(1) == Some(&u16::from(b':'));
    if all.len() > SHORT && has_drive {
        all.iter_mut().filter(|c| **c == u16::from(b'/')).for_each(|c| *c = u16::from(b'\\'));
        all.splice(0..0, r"\\?\".encode_utf16());
    }
    all.push(0);
    all
}

pub fn statfs(path: &Path) -> Result<StatFs> {
    let folder = if path.is_dir() { path } else { path.parent().unwrap_or(path) };
    let (name, mut avail, mut total, mut free) = (wide(folder), 0u64, 0u64, 0u64);
    // SAFETY: `name` ends in zero and the three numbers are valid places.
    if unsafe { GetDiskFreeSpaceExW(name.as_ptr(), &mut avail, &mut total, &mut free) } == 0 {
        return Err(Errno::last());
    }
    Ok(StatFs {
        bsize: 4096,
        blocks: total / 4096,
        bfree: free / 4096,
        bavail: avail / 4096,
        files: total / 16384,
        ffree: free / 16384,
        namemax: 255,
        ..StatFs::default()
    })
}

/// The name of a file as its folder has it.
pub fn true_name(path: &Path) -> Result<Option<String>> {
    let name = wide(path);
    // SAFETY: the structure is plain data, for which zeros are valid.
    let mut found: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    // SAFETY: `name` ends in zero, and `found` is a valid place. The handle is closed at once.
    unsafe {
        let h = FindFirstFileW(name.as_ptr(), &mut found);
        if h == INVALID_HANDLE_VALUE {
            return Err(Errno::last());
        }
        FindClose(h);
    }
    let len = found.cFileName.iter().position(|&c| c == 0).unwrap_or(found.cFileName.len());
    Ok(Some(String::from_utf16_lossy(&found.cFileName[..len])))
}

pub fn set_times(path: &Path, atime: Option<Time>, mtime: Option<Time>) -> Result<()> {
    let file = open_attributes(path, FILE_WRITE_ATTRIBUTES, false)?;
    let (a, m) = (atime.map(to_filetime), mtime.map(to_filetime));
    let pointer = |t: &Option<FILETIME>| t.as_ref().map_or(std::ptr::null(), |t| t as *const FILETIME);
    // SAFETY: the handle belongs to `file`, and the pointers are null or lead to `a` and `m`.
    match unsafe { SetFileTime(file.as_raw_handle(), std::ptr::null(), pointer(&a), pointer(&m)) } {
        0 => Err(Errno::last()),
        _ => Ok(()),
    }
}
