//! Screens in a memory-mapped file. One process writes, any number of processes read.
//!
//! The file has a header and two pictures. The writer fills the picture that is not current, then makes it current. A
//! reader copies the current picture and looks again: when the writer has started on the same picture in the meantime,
//! the copy is thrown away. So nobody waits for anybody.

use std::{
    fs::{File, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, AtomicU64, Ordering, fence},
};

use memmap2::MmapMut;

use crate::Bounds;

const MAGIC: u32 = u32::from_le_bytes(*b"BAF1");
const HEADER: usize = 64;
const PIXEL: usize = 4;

/// Offsets of the header fields. `COUNTER` counts pictures: picture `n` is in slot `n % 2`. `WRITING` is the number of the
/// picture that the writer works on.
const AT_MAGIC: usize = 0;
const AT_WIDTH: usize = 4;
const AT_HEIGHT: usize = 8;
const AT_COUNTER: usize = 16;
const AT_WRITING: usize = 24;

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
    path: PathBuf,
    capacity: usize,
}

impl FrameBuffer {
    /// Makes the file, large enough for pictures of `width * height` pixels in any shape.
    pub fn create(path: &Path, width: u32, height: u32) -> io::Result<Self> {
        let capacity = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(PIXEL))
            .filter(|bytes| *bytes > 0 && *bytes <= 1 << 30)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the screen is empty or too large"))?;
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(true).open(path)?;
        file.set_len((HEADER + 2 * capacity) as u64)?;
        let buffer = Self::map(&file, path, capacity)?;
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
        let buffer = Self::map(&file, path, (length - HEADER) / 2)?;
        if buffer.word(AT_MAGIC).load(Ordering::Acquire) != MAGIC {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "not a frame file"));
        }
        Ok(buffer)
    }

    fn map(file: &File, path: &Path, capacity: usize) -> io::Result<Self> {
        // SAFETY: the file belongs to this pair of processes. Other access to its bytes goes through atomics or through
        // copies whose result is dropped when the counters show a conflict.
        let map = unsafe { MmapMut::map_mut(file)? };
        Ok(Self { map, path: path.to_owned(), capacity })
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

    /// Shows a new picture. Only one thread of one process may call this.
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
        self.long(AT_COUNTER).store(next, Ordering::SeqCst);
        Ok(next)
    }

    /// Number of the current picture. It is 0 before the first one.
    pub fn sequence(&self) -> u64 {
        self.long(AT_COUNTER).load(Ordering::Acquire)
    }

    /// Copies the current picture. `None` means that there is no picture yet.
    pub fn read(&self) -> Option<Frame> {
        loop {
            let sequence = self.long(AT_COUNTER).load(Ordering::SeqCst);
            if sequence == 0 {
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
                return Some(Frame { width, height, sequence, pixels });
            }
        }
    }

    fn slot(&self, sequence: u64) -> *mut u8 {
        let offset = HEADER + (sequence as usize % 2) * self.capacity;
        // SAFETY: the map has a header and two slots.
        unsafe { self.map.as_ptr().cast_mut().add(offset) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(width: u32, height: u32, value: u8) -> Vec<u8> {
        vec![value; (width * height) as usize * PIXEL]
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
