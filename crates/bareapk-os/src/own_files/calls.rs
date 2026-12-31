//! The file calls of WASI preview 1 as exports. The page connects the imports of the standard library to them.
//!
//! A call runs on the thread that asks, in the middle of a call of the standard library. So nothing here uses `std::fs`.

use super::open::{From, Time, Ways, files, set_times};
use super::tree::{Node, What};
use super::{Error, Result};

const FOLDER: u8 = 3;
const FILE: u8 = 4;
const LINK: u8 = 7;

/// Bits of `path_open`.
const CREATE: i32 = 1;
const IS_FOLDER: i32 = 2;
const IS_NEW: i32 = 4;
const CUT: i32 = 8;
const APPEND: i32 = 1;
const FOLLOW: i32 = 1;
const RIGHT_TO_READ: i64 = 1 << 1;
const RIGHT_TO_WRITE: i64 = 1 << 6;
const ALL_RIGHTS: u64 = 0x1fff_ffff;

/// A piece of memory in a list of the caller.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Piece {
    at: *mut u8,
    len: usize,
}

fn answer(result: Result<()>) -> i32 {
    result.map_or_else(|error| error as i32, |()| 0)
}

/// # Safety
/// The caller of the export gives a valid place, and this function trusts it: both are parts of one program.
unsafe fn put<T>(at: *mut u8, value: T) {
    // SAFETY: passed on to the caller.
    unsafe { at.cast::<T>().write_unaligned(value) };
}

/// # Safety
/// As for [`put`]. The bytes stay as they are during the call.
unsafe fn bytes<'a>(at: *const u8, len: usize) -> &'a [u8] {
    // SAFETY: passed on to the caller. A length of zero can come with any address.
    if len == 0 { &[] } else { unsafe { std::slice::from_raw_parts(at, len) } }
}

/// Calls `f` for the pieces of a list until one is not full, and writes how many bytes there were.
///
/// # Safety
/// As for [`put`].
unsafe fn each(
    pieces: *const Piece,
    count: usize,
    total: *mut u8,
    mut f: impl FnMut(Piece, u64) -> Result<usize>,
) -> Result<()> {
    let mut done = 0;
    for i in 0..count {
        // SAFETY: passed on to the caller.
        let piece = unsafe { pieces.add(i).read_unaligned() };
        match f(piece, done as u64) {
            Ok(n) => {
                done += n;
                if n < piece.len {
                    break;
                }
            }
            // What is done already counts, and the next call tells the error.
            Err(_) if done > 0 => break,
            Err(error) => return Err(error),
        }
    }
    // SAFETY: as above.
    unsafe { put(total, done as u32) };
    Ok(())
}

impl Piece {
    /// # Safety
    /// As for [`put`]. Nobody else uses the bytes during the call.
    unsafe fn room<'a>(self) -> &'a mut [u8] {
        // SAFETY: passed on to the caller. A length of zero can come with any address.
        if self.len == 0 { &mut [] } else { unsafe { std::slice::from_raw_parts_mut(self.at, self.len) } }
    }

    /// # Safety
    /// As for [`bytes`].
    unsafe fn text<'a>(self) -> &'a [u8] {
        // SAFETY: passed on to the caller.
        unsafe { bytes(self.at, self.len) }
    }
}

fn kind(node: &Node) -> u8 {
    match node.what {
        What::Folder(_) => FOLDER,
        What::File(_) => FILE,
        What::Link(_) => LINK,
    }
}

/// # Safety
/// As for [`put`], with room for 64 bytes.
unsafe fn put_stat(at: *mut u8, node: &Node) {
    let times = node.times();
    let words = [1, node.number, kind(node).into(), 1, node.size(), times.read, times.changed, times.changed];
    // SAFETY: passed on to the caller.
    unsafe { put::<[u64; 8]>(at, words) };
}

fn times(read: i64, changed: i64, flags: i32) -> [Option<Time>; 2] {
    let one = |time: i64, set: i32, now: i32| match () {
        () if flags & now != 0 => Some(Time::Now),
        () if flags & set != 0 => Some(Time::At(time as u64)),
        () => None,
    };
    [one(read, 1, 2), one(changed, 4, 8)]
}

// SAFETY of all calls below: their callers are the standard library and the C library of the target, which follow WASI. Every
// pointer and length is one of theirs.

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fs_path_open(
    folder: u32,
    follow: i32,
    path: *const u8,
    len: usize,
    how: i32,
    rights: i64,
    _inherited: i64,
    flags: i32,
    number: *mut u8,
) -> i32 {
    let ways = Ways {
        read: rights & RIGHT_TO_READ != 0,
        write: rights & RIGHT_TO_WRITE != 0,
        append: flags & APPEND != 0,
        follow: follow & FOLLOW != 0,
        create: how & CREATE != 0,
        is_new: how & IS_NEW != 0,
        cut: how & CUT != 0,
        is_folder: how & IS_FOLDER != 0,
    };
    // SAFETY: see above.
    answer(files().open(folder, unsafe { bytes(path, len) }, ways).map(|new| unsafe { put(number, new) }))
}

#[unsafe(no_mangle)]
pub extern "C" fn fs_fd_close(file: u32) -> i32 {
    answer(files().close(file))
}

#[unsafe(no_mangle)]
pub extern "C" fn fs_fd_renumber(from: u32, to: u32) -> i32 {
    answer(files().renumber(from, to))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fs_fd_read(file: u32, pieces: *const Piece, count: usize, total: *mut u8) -> i32 {
    // SAFETY: see above.
    answer(
        files()
            .get(file)
            .and_then(|file| unsafe { each(pieces, count, total, |to, _| file.read(to.room())) }),
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fs_fd_pread(
    file: u32,
    pieces: *const Piece,
    count: usize,
    at: i64,
    total: *mut u8,
) -> i32 {
    let read = || {
        let (file, at) = (files().get(file)?, u64::try_from(at).map_err(|_| Error::Invalid)?);
        // SAFETY: see above.
        unsafe { each(pieces, count, total, |to, done| file.read_at(to.room(), at + done)) }
    };
    answer(read())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fs_fd_write(file: u32, pieces: *const Piece, count: usize, total: *mut u8) -> i32 {
    let write = |file: std::sync::Arc<super::open::Open>| {
        // SAFETY: see above.
        unsafe { each(pieces, count, total, |from, _| file.write(from.text()).map(|()| from.len)) }
    };
    answer(files().get(file).and_then(write))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fs_fd_pwrite(
    file: u32,
    pieces: *const Piece,
    count: usize,
    at: i64,
    total: *mut u8,
) -> i32 {
    let write = || {
        let (file, at) = (files().get(file)?, u64::try_from(at).map_err(|_| Error::Invalid)?);
        // SAFETY: see above.
        unsafe {
            each(pieces, count, total, |from, done| file.write_at(from.text(), at + done).map(|()| from.len))
        }
    };
    answer(write())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fs_fd_seek(file: u32, by: i64, from: i32, place: *mut u8) -> i32 {
    let seek = || {
        let from = match from {
            0 => From::Start,
            1 => From::Here,
            2 => From::End,
            _ => return Err(Error::Invalid),
        };
        files().get(file)?.seek(by, from)
    };
    // SAFETY: see above.
    answer(seek().map(|at| unsafe { put(place, at) }))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fs_fd_tell(file: u32, place: *mut u8) -> i32 {
    // SAFETY: see above.
    unsafe { fs_fd_seek(file, 0, 1, place) }
}

/// A folder as a row of names: the number of the next one, the node, the length of the name, the kind, and the name.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fs_fd_readdir(
    file: u32,
    to: *mut u8,
    room: usize,
    first: i64,
    used: *mut u8,
) -> i32 {
    let list = || {
        let names = files().get(file)?.names(first == 0)?;
        let mut text = Vec::with_capacity(room);
        for (i, one) in names.iter().enumerate().skip(first as usize) {
            // The caller asks again with more room, or from the last name that is whole.
            if text.len() >= room {
                break;
            }
            text.extend((i as u64 + 1).to_le_bytes());
            text.extend(one.node.number.to_le_bytes());
            text.extend((one.name.len() as u32).to_le_bytes());
            text.extend(u32::from(kind(&one.node)).to_le_bytes());
            text.extend(&one.name);
        }
        text.truncate(room);
        // SAFETY: see above. The text is not longer than the room.
        unsafe {
            std::ptr::copy_nonoverlapping(text.as_ptr(), to, text.len());
            put(used, text.len() as u32);
        }
        Ok(())
    };
    answer(list())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fs_fd_filestat_get(file: u32, stat: *mut u8) -> i32 {
    // SAFETY: see above.
    answer(files().get(file).map(|file| unsafe { put_stat(stat, &file.node) }))
}

#[unsafe(no_mangle)]
pub extern "C" fn fs_fd_filestat_set_size(file: u32, size: i64) -> i32 {
    let set = || files().get(file)?.set_size(u64::try_from(size).map_err(|_| Error::Invalid)?);
    answer(set())
}

#[unsafe(no_mangle)]
pub extern "C" fn fs_fd_filestat_set_times(file: u32, read: i64, changed: i64, flags: i32) -> i32 {
    let [read, changed] = times(read, changed, flags);
    answer(files().get(file).map(|file| set_times(&file.node, read, changed)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fs_fd_fdstat_get(file: u32, stat: *mut u8) -> i32 {
    let tell = |file: std::sync::Arc<super::open::Open>| {
        let ways = file.ways();
        let mut rights = ALL_RIGHTS;
        if !file.node.is_folder() {
            rights &= if ways.read { !0 } else { !(RIGHT_TO_READ as u64) };
            rights &= if ways.write { !0 } else { !(RIGHT_TO_WRITE as u64) };
        }
        let head = u64::from(kind(&file.node)) | u64::from(ways.append) << 16;
        // SAFETY: see above.
        unsafe { put::<[u64; 3]>(stat, [head, rights, ALL_RIGHTS]) };
    };
    answer(files().get(file).map(tell))
}

#[unsafe(no_mangle)]
pub extern "C" fn fs_fd_fdstat_set_flags(file: u32, flags: i32) -> i32 {
    let set = |file: std::sync::Arc<super::open::Open>| {
        file.ways.write().unwrap_or_else(std::sync::PoisonError::into_inner).append = flags & APPEND != 0;
    };
    answer(files().get(file).map(set))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fs_fd_prestat_get(file: u32, stat: *mut u8) -> i32 {
    if !files().is_start(file) {
        return Error::BadFile as i32;
    }
    // A folder, and the length of its name.
    // SAFETY: see above.
    unsafe { put::<[u32; 2]>(stat, [0, 1]) };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fs_fd_prestat_dir_name(file: u32, name: *mut u8, room: usize) -> i32 {
    if !files().is_start(file) {
        return Error::BadFile as i32;
    }
    if room > 0 {
        // SAFETY: see above.
        unsafe { put(name, b'/') };
    }
    0
}

/// There is no disk behind the files.
#[unsafe(no_mangle)]
pub extern "C" fn fs_fd_sync(file: u32) -> i32 {
    answer(files().get(file).map(drop))
}

#[unsafe(no_mangle)]
pub extern "C" fn fs_fd_datasync(file: u32) -> i32 {
    fs_fd_sync(file)
}

#[unsafe(no_mangle)]
pub extern "C" fn fs_fd_advise(file: u32, _at: i64, _len: i64, _advice: i32) -> i32 {
    fs_fd_sync(file)
}

#[unsafe(no_mangle)]
pub extern "C" fn fs_fd_allocate(file: u32, at: i64, len: i64) -> i32 {
    let make = || {
        let end = at.checked_add(len).and_then(|end| u64::try_from(end).ok()).ok_or(Error::Invalid)?;
        let file = files().get(file)?;
        if end > file.node.size() { file.set_size(end) } else { Ok(()) }
    };
    answer(make())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fs_path_filestat_get(
    folder: u32,
    follow: i32,
    path: *const u8,
    len: usize,
    stat: *mut u8,
) -> i32 {
    // SAFETY: see above.
    let found = files().find(folder, unsafe { bytes(path, len) }, follow & FOLLOW != 0);
    // SAFETY: see above.
    answer(found.map(|node| unsafe { put_stat(stat, &node) }))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fs_path_filestat_set_times(
    folder: u32,
    follow: i32,
    path: *const u8,
    len: usize,
    read: i64,
    changed: i64,
    flags: i32,
) -> i32 {
    let [read, changed] = times(read, changed, flags);
    // SAFETY: see above.
    let found = files().find(folder, unsafe { bytes(path, len) }, follow & FOLLOW != 0);
    answer(found.map(|node| set_times(&node, read, changed)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fs_path_create_directory(folder: u32, path: *const u8, len: usize) -> i32 {
    let files = files();
    // SAFETY: see above.
    let path = unsafe { bytes(path, len) };
    answer(files.get(folder).and_then(|folder| files.tree.make_folder(&folder.node, path)))
}

fn remove(folder: u32, path: &[u8], is_folder: bool) -> i32 {
    let files = files();
    answer(files.get(folder).and_then(|folder| files.tree.remove(&folder.node, path, is_folder)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fs_path_unlink_file(folder: u32, path: *const u8, len: usize) -> i32 {
    // SAFETY: see above.
    remove(folder, unsafe { bytes(path, len) }, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fs_path_remove_directory(folder: u32, path: *const u8, len: usize) -> i32 {
    // SAFETY: see above.
    remove(folder, unsafe { bytes(path, len) }, true)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fs_path_rename(
    folder: u32,
    path: *const u8,
    len: usize,
    new_folder: u32,
    new_path: *const u8,
    new_len: usize,
) -> i32 {
    let files = files();
    // SAFETY: see above.
    let (path, new_path) = unsafe { (bytes(path, len), bytes(new_path, new_len)) };
    let rename = || {
        let (from, to) = (files.get(folder)?, files.get(new_folder)?);
        files.tree.rename((&from.node, path), (&to.node, new_path))
    };
    answer(rename())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fs_path_symlink(
    to: *const u8,
    to_len: usize,
    folder: u32,
    path: *const u8,
    len: usize,
) -> i32 {
    let files = files();
    // SAFETY: see above.
    let (to, path) = unsafe { (bytes(to, to_len), bytes(path, len)) };
    answer(files.get(folder).and_then(|folder| files.tree.make_link(&folder.node, path, to)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fs_path_readlink(
    folder: u32,
    path: *const u8,
    len: usize,
    to: *mut u8,
    room: usize,
    used: *mut u8,
) -> i32 {
    let read = || {
        // SAFETY: see above.
        let node = files().find(folder, unsafe { bytes(path, len) }, false)?;
        let What::Link(text) = &node.what else { return Err(Error::Invalid) };
        let count = text.len().min(room);
        // SAFETY: see above.
        unsafe {
            std::ptr::copy_nonoverlapping(text.as_ptr(), to, count);
            put(used, count as u32);
        }
        Ok(())
    };
    answer(read())
}

/// A file has one name here.
#[unsafe(no_mangle)]
pub extern "C" fn fs_path_link(
    _folder: u32,
    _follow: i32,
    _path: *const u8,
    _len: usize,
    _new_folder: u32,
    _new_path: *const u8,
    _new_len: usize,
) -> i32 {
    Error::NotSupported as i32
}
