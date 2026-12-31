//! Files that are only read. Nothing is mapped in a browser, so the contents are a copy. All readers of a file get the same one,
//! which goes away with the last of them.

use std::alloc::{Layout, alloc, dealloc};
use std::fs::File;
use std::io;
use std::ops::Deref;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, PoisonError, Weak};

/// Maps of files begin at multiples of this on a phone, and some readers count on it.
const ALIGN: usize = 4096;

#[derive(Debug)]
struct Bytes {
    at: NonNull<u8>,
    layout: Layout,
}

// SAFETY: nobody writes to the bytes after `read`.
unsafe impl Send for Bytes {}
// SAFETY: as above.
unsafe impl Sync for Bytes {}

impl Bytes {
    /// Room for so many bytes, which nobody has written yet, and zeros up to the next multiple of [`ALIGN`].
    fn new(len: usize) -> io::Result<Bytes> {
        let size = len.max(1).checked_next_multiple_of(ALIGN).ok_or(io::ErrorKind::OutOfMemory)?;
        let layout = Layout::from_size_align(size, ALIGN).map_err(io::Error::other)?;
        // SAFETY: the size is not zero.
        let at = NonNull::new(unsafe { alloc(layout) }).ok_or(io::ErrorKind::OutOfMemory)?;
        // SAFETY: the bytes behind `len` are new, and belong to this value.
        unsafe { at.as_ptr().add(len).write_bytes(0, size - len) };
        Ok(Bytes { at, layout })
    }

    fn read(file: &File, len: usize) -> io::Result<Bytes> {
        let bytes = Bytes::new(len)?;
        let mut done = 0;
        while done < len {
            // SAFETY: the rest of the bytes is new, and belongs to this value. The call does not move the place that others read at.
            let n = unsafe {
                libc::pread(
                    file.as_raw_fd(),
                    bytes.at.as_ptr().add(done).cast(),
                    len - done,
                    done as libc::off_t,
                )
            };
            match usize::try_from(n) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => done += n,
                Err(_) => {
                    let error = io::Error::last_os_error();
                    if error.kind() != io::ErrorKind::Interrupted {
                        return Err(error);
                    }
                }
            }
        }
        Ok(bytes)
    }
}

impl Drop for Bytes {
    fn drop(&mut self) {
        // SAFETY: `read` made it with this layout.
        unsafe { dealloc(self.at.as_ptr(), self.layout) };
    }
}

/// What tells a file from others, and from itself after a change: its number, its length, and the time of the last change.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    number: u64,
    len: u64,
    changed: (i64, i64),
}

impl Key {
    fn of(file: &File) -> io::Result<Key> {
        // SAFETY: the structure is plain data, and the call fills it.
        let (result, s) = unsafe {
            let mut s: libc::stat = std::mem::zeroed();
            (libc::fstat(file.as_raw_fd(), &mut s), s)
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        let changed = (s.st_mtim.tv_sec, s.st_mtim.tv_nsec.into());
        Ok(Key { number: s.st_ino, len: s.st_size as u64, changed })
    }
}

static OPEN: Mutex<Vec<(Key, Weak<Bytes>)>> = Mutex::new(Vec::new());

/// The bytes that others have of this file already, or those from `read`. Another thread that wants a file waits meanwhile, so
/// that it does not read the same one.
fn shared(key: Key, read: impl FnOnce() -> io::Result<Bytes>) -> io::Result<Arc<Bytes>> {
    let mut open = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
    open.retain(|(_, bytes)| bytes.strong_count() > 0);
    // A host that gives no numbers does not tell its files apart.
    let known = open.iter().find(|(other, _)| *other == key && key.number != 0);
    if let Some(bytes) = known.and_then(|(_, bytes)| bytes.upgrade()) {
        return Ok(bytes);
    }
    let bytes = Arc::new(read()?);
    open.push((key, Arc::downgrade(&bytes)));
    Ok(bytes)
}

/// The contents of a file. The file must not change while this lives.
///
/// They begin at a multiple of 4096, and behind them lie zeros up to the next one, as in a map of a file.
#[derive(Clone, Debug)]
pub struct MappedFile {
    bytes: Arc<Bytes>,
    len: usize,
}

impl MappedFile {
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        Self::of(&File::open(path)?)
    }

    /// The contents of an open file, from its start to its present end.
    pub fn of(file: &File) -> io::Result<Self> {
        let key = Key::of(file)?;
        let len = usize::try_from(key.len).map_err(io::Error::other)?;
        Ok(Self { bytes: shared(key, || Bytes::read(file, len))?, len })
    }
}

impl Deref for MappedFile {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        // SAFETY: `read` has filled so many bytes, and nobody changes them.
        unsafe { std::slice::from_raw_parts(self.bytes.at.as_ptr(), self.len) }
    }
}

impl AsRef<[u8]> for MappedFile {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

/// Whether these bytes lie in the contents of a file that somebody reads, so that they cost nothing to keep.
pub fn is_in_file(bytes: &[u8]) -> bool {
    let (start, end) = (bytes.as_ptr() as usize, bytes.as_ptr() as usize + bytes.len());
    let open = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
    open.iter().filter_map(|(_, bytes)| bytes.upgrade()).any(|file| {
        let at = file.at.as_ptr() as usize;
        at <= start && end <= at + file.layout.size()
    })
}

/// Files that the runtime puts to places of its own are no maps here.
pub fn note_file_pages(_start: *const u8, _len: usize) {}

/// See [`note_file_pages`].
pub fn forget_file_pages(_start: *const u8, _len: usize) {}

/// Nothing goes back.
pub fn release_files() {}

/// Nothing goes back.
pub fn release_pages() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readers_of_a_file_share_it() {
        let key = |number, second| Key { number, len: 5000, changed: (second, 0) };
        let new = || Bytes::new(5000);
        let never = || -> io::Result<Bytes> { panic!("somebody has it already") };
        let first = shared(key(1, 7), new).unwrap();
        let second = shared(key(1, 7), never).unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert!((first.at.as_ptr() as usize).is_multiple_of(ALIGN));
        // SAFETY: the bytes belong to the test, and only their addresses count.
        let inside = unsafe { std::slice::from_raw_parts(first.at.as_ptr().add(100), 4900) };
        assert!(is_in_file(inside));
        // SAFETY: as above. The last page has zeros behind the end.
        let rest = unsafe { std::slice::from_raw_parts(first.at.as_ptr().add(5000), 2 * ALIGN - 5000) };
        assert!(rest.iter().all(|b| *b == 0));
        // A change makes another file of it, and another file has another number.
        assert!(!Arc::ptr_eq(&first, &shared(key(1, 8), new).unwrap()));
        assert!(!Arc::ptr_eq(&first, &shared(key(2, 7), new).unwrap()));
        // Without a number nobody knows.
        let unknown = shared(key(0, 7), new).unwrap();
        assert!(!Arc::ptr_eq(&unknown, &shared(key(0, 7), new).unwrap()));
        assert!(shared(key(3, 7), || Err(io::ErrorKind::NotFound.into())).is_err());
        drop((first, second));
        assert!(!is_in_file(inside));
        let mut was_read = false;
        let again = shared(key(1, 7), || {
            was_read = true;
            new()
        });
        assert!(again.is_ok() && was_read, "the last reader was gone");
    }
}
