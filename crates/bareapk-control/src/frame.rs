//! Screens in a memory-mapped file. One process writes, any number of processes read.
//!
//! The file has a header and two pictures. The writer fills the picture that is not current, then makes it current. A
//! reader copies the current picture and looks again: when the writer has started on the same picture in the meantime,
//! the copy is thrown away. So nobody waits for anybody.
//!
//! Pixels are only written while somebody looks, so the pages of the file cost nothing in a session that nobody watches. A
//! reader who comes later finds an old picture, and asks the session for the present one.

use std::{
    fs::{File, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicU32, AtomicU64, Ordering, fence},
    },
    time::{Duration, Instant},
};

use memmap2::MmapMut;

use crate::Bounds;

const MAGIC: u32 = u32::from_le_bytes(*b"BAF2");
/// A page, so that the pixels start at one.
const HEADER: usize = 1 << 14;
const PIXEL: usize = 4;

/// Offsets of the header fields. `COUNTER` counts pictures: picture `n` is in slot `n % 2`. `WRITING` is the number of the
/// picture that the writer works on.
const AT_MAGIC: usize = 0;
const AT_WIDTH: usize = 4;
const AT_HEIGHT: usize = 8;
const AT_COUNTER: usize = 16;
const AT_WRITING: usize = 24;
/// How many pictures the app has shown, also those that are not in the file.
const AT_SHOWN: usize = 64;
/// Changes when somebody looks.
const AT_LOOKS: usize = 72;
/// For each of the two pictures, how many the app had shown with it.
const AT_NUMBER: usize = 80;

/// Pictures are written for this time after the last look.
const WATCHED: Duration = Duration::from_secs(1);

/// Borrowed pixels in RGBA order, premultiplied, rows from the top.
#[derive(Clone, Copy, Debug)]
pub struct FrameView<'a> {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Bytes from one row to the next.
    pub stride: usize,
    /// The pixels.
    pub pixels: &'a [u8],
    /// The part that differs from the picture before. The rest can be taken from there when the size is the same.
    pub damage: Bounds,
}

impl<'a> FrameView<'a> {
    /// A picture that is new everywhere.
    pub fn new(width: u32, height: u32, stride: usize, pixels: &'a [u8]) -> Self {
        let new = Self { width, height, stride, pixels, damage: Bounds::default() };
        Self { damage: new.all(), ..new }
    }

    /// The whole picture as a rectangle.
    pub fn all(&self) -> Bounds {
        Bounds { left: 0, top: 0, right: self.width as i32, bottom: self.height as i32 }
    }

    /// Whether the pixels have the size that the other fields say.
    pub fn is_complete(&self) -> bool {
        let row = self.width as usize * PIXEL;
        let rows = self.height as usize;
        let last = rows.checked_sub(1).and_then(|above| self.stride.checked_mul(above)?.checked_add(row));
        row > 0 && self.stride >= row && last.is_some_and(|bytes| self.pixels.len() >= bytes)
    }
}

/// A picture of the screen: RGBA, rows without gaps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Number of the picture, which grows with each new one.
    pub sequence: u64,
    /// `width * height * 4` bytes.
    pub pixels: Vec<u8>,
}

/// A file that carries the screen of a session from one process to others.
#[derive(Debug)]
pub struct FrameBuffer {
    map: MmapMut,
    file: File,
    /// The last value of `AT_LOOKS` that the writer has seen, and when it changed.
    seen: Mutex<(u32, Option<Instant>)>,
    path: PathBuf,
    capacity: usize,
}

impl FrameBuffer {
    /// Makes one that lies in memory if the system has such files, and else in the folder for temporary files. Others open it
    /// by its [`path`](Self::path) while this process has it. A write to a file on a disk waits for the disk, and with much
    /// other work that takes seconds, in which the app stands still.
    pub fn share(name: &str, width: u32, height: u32) -> io::Result<Self> {
        #[cfg(target_os = "linux")]
        if let Ok(own) = Self::in_memory(name, width, height) {
            return Ok(own);
        }
        Self::create(&std::env::temp_dir().join(format!("{name}.frames")), width, height)
    }

    #[cfg(target_os = "linux")]
    fn in_memory(name: &str, width: u32, height: u32) -> io::Result<Self> {
        use std::os::fd::{AsRawFd, FromRawFd};
        // SAFETY: the call only asks for a setting of this process.
        if unsafe { libc::prctl(libc::PR_GET_DUMPABLE) } != 1 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "no other process may see its files",
            ));
        }
        let name = std::ffi::CString::new(name)?;
        // SAFETY: the name ends with a zero.
        let new = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
        if new < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the descriptor is new, and nobody else has it.
        let file = unsafe { File::from_raw_fd(new) };
        let path = PathBuf::from(format!("/proc/{}/fd/{}", std::process::id(), file.as_raw_fd()));
        let own = Self::fill(file, &path, width, height)?;
        // There are systems without `/proc`.
        Self::open(&path)?;
        Ok(own)
    }

    /// Makes the file, large enough for pictures of `width * height` pixels in any shape.
    pub fn create(path: &Path, width: u32, height: u32) -> io::Result<Self> {
        let mut options = OpenOptions::new();
        #[cfg(windows)]
        {
            // The pages stay in memory while there is room.
            const FILE_ATTRIBUTE_TEMPORARY: u32 = 0x100;
            std::os::windows::fs::OpenOptionsExt::attributes(&mut options, FILE_ATTRIBUTE_TEMPORARY);
        }
        let file = options.read(true).write(true).create(true).truncate(true).open(path)?;
        Self::fill(file, path, width, height)
    }

    fn fill(file: File, path: &Path, width: u32, height: u32) -> io::Result<Self> {
        let capacity = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(PIXEL))
            .filter(|bytes| *bytes > 0 && *bytes <= 1 << 30)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the screen is empty or too large"))?;
        file.set_len((HEADER + 2 * capacity) as u64)?;
        let buffer = Self::map(file, path, capacity)?;
        buffer.word(AT_MAGIC).store(MAGIC, Ordering::Release);
        Ok(buffer)
    }

    /// Opens a file that [`create`](Self::create) made.
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        let length = usize::try_from(file.metadata()?.len()).unwrap_or(0);
        if length < HEADER + 2 * PIXEL {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "not a frame file"));
        }
        let buffer = Self::map(file, path, (length - HEADER) / 2)?;
        if buffer.word(AT_MAGIC).load(Ordering::Acquire) != MAGIC {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "not a frame file"));
        }
        Ok(buffer)
    }

    fn map(file: File, path: &Path, capacity: usize) -> io::Result<Self> {
        // SAFETY: the file belongs to this pair of processes. Other access to its bytes goes through atomics or through
        // copies whose result is dropped when the counters show a conflict.
        let map = unsafe { MmapMut::map_mut(&file)? };
        Ok(Self { map, file, seen: Mutex::default(), path: path.to_owned(), capacity })
    }

    /// Where the file is.
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn word(&self, at: usize) -> &AtomicU32 {
        // SAFETY: `at` is one of the aligned header offsets, and the map is at least as long as the header.
        unsafe { &*self.map.as_ptr().add(at).cast() }
    }

    fn long(&self, at: usize) -> &AtomicU64 {
        // SAFETY: as in `word`. The map starts at a page, so multiples of 8 are aligned.
        unsafe { &*self.map.as_ptr().add(at).cast() }
    }

    /// Counts a new picture, and writes it when somebody has looked at the last ones. Only one thread of one process may call
    /// this at a time.
    pub fn show(&self, frame: FrameView<'_>) -> io::Result<()> {
        if self.pass() { Ok(()) } else { self.write(frame).map(drop) }
    }

    /// Counts a new picture when nobody looks. False when somebody does and has to get it. As for [`show`](Self::show),
    /// there is one caller at a time.
    pub fn pass(&self) -> bool {
        let passes = !self.is_watched();
        if passes {
            self.long(AT_SHOWN).fetch_add(1, Ordering::SeqCst);
        }
        passes
    }

    /// Whether somebody has looked a short time ago.
    fn is_watched(&self) -> bool {
        let looks = self.word(AT_LOOKS).load(Ordering::SeqCst);
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        if seen.0 != looks {
            *seen = (looks, Some(Instant::now()));
        }
        seen.1.is_some_and(|last| last.elapsed() < WATCHED)
    }

    /// Gives the memory of the pixels back. False when somebody looks, and then nothing happens. Only the writer may call
    /// this, and not during a write.
    pub fn rest(&self) -> bool {
        if self.is_watched() {
            return false;
        }
        // Readers that copy one of the pictures now see that they are too late.
        self.long(AT_WRITING).fetch_add(2, Ordering::SeqCst);
        self.long(AT_COUNTER).fetch_add(2, Ordering::SeqCst);
        self.long(AT_NUMBER).store(0, Ordering::SeqCst);
        self.long(AT_NUMBER + 8).store(0, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        clear_pages(&self.file, HEADER, 2 * self.capacity);
        true
    }

    /// Writes a new picture. Only one thread of one process may call this at a time.
    pub fn write(&self, frame: FrameView<'_>) -> io::Result<u64> {
        let row = frame.width as usize * PIXEL;
        let height = frame.height as usize;
        let bad = |text| Err(io::Error::new(io::ErrorKind::InvalidInput, text));
        if row == 0 || height == 0 || row * height > self.capacity {
            return bad("the picture does not fit into the frame file");
        }
        if !frame.is_complete() {
            return bad("the picture has fewer bytes than its size says");
        }
        let next = self.long(AT_COUNTER).load(Ordering::Relaxed) + 1;
        self.long(AT_WRITING).store(next, Ordering::SeqCst);
        // The pixel writes below must not become visible before the mark above.
        fence(Ordering::SeqCst);
        let slot = self.slot(next);
        for (index, line) in frame.pixels.chunks(frame.stride).take(height).enumerate() {
            // SAFETY: the slot has `capacity` bytes and `row * height` is not more. Readers copy and check.
            unsafe { std::ptr::copy_nonoverlapping(line.as_ptr(), slot.add(index * row), row) };
        }
        self.word(AT_WIDTH + (next as usize % 2) * 32).store(frame.width, Ordering::Relaxed);
        self.word(AT_HEIGHT + (next as usize % 2) * 32).store(frame.height, Ordering::Relaxed);
        let shown = self.long(AT_SHOWN).load(Ordering::Relaxed) + 1;
        self.long(AT_NUMBER + (next as usize % 2) * 8).store(shown, Ordering::SeqCst);
        self.long(AT_COUNTER).store(next, Ordering::SeqCst);
        self.long(AT_SHOWN).store(shown, Ordering::SeqCst);
        Ok(shown)
    }

    /// Number of the last picture that the app has shown. It is 0 before the first one.
    pub fn sequence(&self) -> u64 {
        self.long(AT_SHOWN).load(Ordering::Acquire)
    }

    /// Notes that somebody looks, so that the next pictures are written. True when the last one is in the file already, or
    /// there is none. Else the session has to show it once more.
    pub fn look(&self) -> bool {
        self.word(AT_LOOKS).fetch_add(1, Ordering::SeqCst);
        let slot = self.long(AT_COUNTER).load(Ordering::SeqCst) as usize % 2;
        self.long(AT_NUMBER + slot * 8).load(Ordering::SeqCst) == self.sequence()
    }

    /// Copies the last picture in the file. `None` means that there is none.
    pub fn read(&self) -> Option<Frame> {
        loop {
            let sequence = self.long(AT_COUNTER).load(Ordering::SeqCst);
            let number = self.long(AT_NUMBER + (sequence as usize % 2) * 8).load(Ordering::SeqCst);
            if number == 0 {
                return None;
            }
            let width = self.word(AT_WIDTH + (sequence as usize % 2) * 32).load(Ordering::Relaxed);
            let height = self.word(AT_HEIGHT + (sequence as usize % 2) * 32).load(Ordering::Relaxed);
            let length = width as usize * height as usize * PIXEL;
            let mut pixels = vec![0; length.min(self.capacity)];
            // SAFETY: the length is not more than the slot. A write at the same time gives wrong pixels, never wrong
            // memory, and the check below drops them.
            unsafe { std::ptr::copy_nonoverlapping(self.slot(sequence), pixels.as_mut_ptr(), pixels.len()) };
            fence(Ordering::SeqCst);
            if self.long(AT_WRITING).load(Ordering::SeqCst) < sequence + 2 && length <= self.capacity {
                return Some(Frame { width, height, sequence: number, pixels });
            }
        }
    }

    fn slot(&self, sequence: u64) -> *mut u8 {
        let offset = HEADER + (sequence as usize % 2) * self.capacity;
        // SAFETY: the map has a header and two slots.
        unsafe { self.map.as_ptr().cast_mut().add(offset) }
    }
}

/// Makes a part of a file empty without a change of its length. Pages that hold it are free afterwards.
fn clear_pages(file: &File, start: usize, len: usize) {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    // SAFETY: the call only changes the file, which belongs to this buffer.
    unsafe {
        use std::os::fd::AsRawFd;
        let mode = libc::FALLOC_FL_PUNCH_HOLE | libc::FALLOC_FL_KEEP_SIZE;
        // A file system without holes keeps the pixels, which only costs space.
        let _ = libc::fallocate(file.as_raw_fd(), mode, start as libc::off_t, len as libc::off_t);
    }
    #[cfg(target_vendor = "apple")]
    // SAFETY: as above. The call reads the structure.
    unsafe {
        use std::os::fd::AsRawFd;
        let whole = len / HEADER * HEADER;
        let hole = libc::fpunchhole_t {
            fp_flags: 0,
            reserved: 0,
            fp_offset: start as libc::off_t,
            fp_length: whole as libc::off_t,
        };
        let _ = libc::fcntl(file.as_raw_fd(), libc::F_PUNCHHOLE, &raw const hole);
    }
    #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
    // Windows writes the pages of a file that rests to the disk when it needs their memory.
    let _ = (file, start, len);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixels_are_written_for_those_who_look() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("frames");
        let writer = FrameBuffer::create(&path, 100, 100).unwrap();
        let reader = FrameBuffer::open(&path).unwrap();
        let show = |value| {
            let pixels = solid(100, 100, value);
            writer.show(FrameView::new(100, 100, 400, &pixels)).unwrap();
        };
        assert!(reader.look(), "there is nothing to miss");
        std::thread::sleep(WATCHED * 2);
        // The writer notes the look above with this picture.
        show(1);
        std::thread::sleep(WATCHED * 2);
        show(2);
        assert_eq!(reader.sequence(), 2);
        assert!(!reader.look(), "the second picture is not in the file");
        show(3);
        assert!(reader.look());
        let frame = reader.read().unwrap();
        assert_eq!((frame.sequence, frame.pixels[0]), (3, 3));
        assert!(!writer.rest() && !writer.pass(), "somebody looks");
        assert_eq!(reader.read().map(|f| f.sequence), Some(3));
        std::thread::sleep(WATCHED * 2);
        assert!(writer.rest());
        assert!(reader.read().is_none());
        assert!(!reader.look());
        show(4);
        assert_eq!(reader.read().unwrap().pixels, solid(100, 100, 4));
        assert_eq!(reader.sequence(), 4);
    }

    fn solid(width: u32, height: u32, value: u8) -> Vec<u8> {
        vec![value; (width * height) as usize * PIXEL]
    }

    #[test]
    fn a_shared_one_opens_by_its_path() {
        let writer = FrameBuffer::share("bareapk-test-share", 8, 4).unwrap();
        #[cfg(target_os = "linux")]
        assert!(writer.path().starts_with("/proc"), "it lies on a disk: {}", writer.path().display());
        let reader = FrameBuffer::open(writer.path()).unwrap();
        writer.write(FrameView::new(8, 4, 32, &solid(8, 4, 7))).unwrap();
        assert_eq!(reader.read().unwrap().pixels, solid(8, 4, 7));
        drop(reader);
        let path = writer.path().to_owned();
        drop(writer);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_picture_crosses_the_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("frames");
        let writer = FrameBuffer::create(&path, 8, 4).unwrap();
        let reader = FrameBuffer::open(&path).unwrap();
        assert_eq!(reader.read(), None);
        for (number, (width, height)) in [(8, 4), (4, 8), (2, 2)].into_iter().enumerate() {
            let pixels = solid(width, height, number as u8 + 1);
            let view = FrameView::new(width, height, width as usize * PIXEL, &pixels);
            writer.write(view).unwrap();
            let frame = reader.read().unwrap();
            assert_eq!((frame.width, frame.height, frame.sequence), (width, height, number as u64 + 1));
            assert_eq!(frame.pixels, pixels);
        }
    }

    #[test]
    fn rows_can_have_gaps() {
        let folder = tempfile::tempdir().unwrap();
        let buffer = FrameBuffer::create(&folder.path().join("frames"), 1, 2).unwrap();
        let pixels = [1, 2, 3, 4, 0, 0, 5, 6, 7, 8];
        buffer.write(FrameView::new(1, 2, 6, &pixels)).unwrap();
        assert_eq!(buffer.read().unwrap().pixels, [1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn wrong_sizes_are_errors() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("frames");
        let buffer = FrameBuffer::create(&path, 2, 2).unwrap();
        let large = solid(3, 3, 1);
        assert!(buffer.write(FrameView::new(3, 3, 12, &large)).is_err());
        assert!(buffer.write(FrameView::new(2, 2, 8, &large[..12])).is_err());
        assert!(FrameBuffer::create(&path, 0, 2).is_err());
        std::fs::write(folder.path().join("other"), [0; 100]).unwrap();
        assert!(FrameBuffer::open(&folder.path().join("other")).is_err());
    }

    #[test]
    fn a_reader_never_sees_half_a_picture() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("frames");
        let writer = FrameBuffer::create(&path, 64, 64).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for value in 1..=2000u32 {
                    let pixels = solid(64, 64, value as u8);
                    writer.write(FrameView::new(64, 64, 256, &pixels)).unwrap();
                }
            });
            let reader = FrameBuffer::open(&path).unwrap();
            while reader.sequence() < 2000 {
                if let Some(frame) = reader.read() {
                    let first = frame.pixels[0];
                    assert!(
                        frame.pixels.iter().all(|value| *value == first),
                        "torn picture {}",
                        frame.sequence
                    );
                }
            }
        });
    }
}
