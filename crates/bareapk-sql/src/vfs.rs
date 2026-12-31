//! Where database files live. A program can bring its own files, for example those of a simulated device.

use std::fs::OpenOptions;
use std::io::{self, ErrorKind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// How a file is opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenMode {
    /// Only for reading.
    Read,
    /// For reading and writing. The file must exist.
    Write,
    /// For reading and writing. A missing file is made.
    Create,
}

/// An open file.
pub trait File: Send + Sync {
    /// Reads at a place. Gives fewer bytes than asked for only at the end of the file.
    fn read(&self, at: u64, buffer: &mut [u8]) -> io::Result<usize>;
    /// Writes at a place. The file grows if necessary.
    fn write(&self, at: u64, bytes: &[u8]) -> io::Result<()>;
    /// Cuts the file or makes it longer.
    fn set_len(&self, len: u64) -> io::Result<()>;
    /// The length in bytes.
    fn len(&self) -> io::Result<u64>;
    /// Returns when the bytes are on the disk.
    fn sync(&self) -> io::Result<()>;
    /// A number that another file with the same path does not have. 0 if there is none.
    fn identity(&self) -> u64 {
        0
    }
    /// Whether the file has no bytes.
    fn is_empty(&self) -> io::Result<bool> {
        self.len().map(|len| len == 0)
    }
}

/// A place for files.
pub trait Vfs: Send + Sync {
    /// Opens a file.
    fn open(&self, path: &str, mode: OpenMode) -> io::Result<Arc<dyn File>>;
    /// Deletes a file. A missing one is no error.
    fn delete(&self, path: &str) -> io::Result<()>;
    /// Whether a file exists.
    fn exists(&self, path: &str) -> bool;
    /// One name for each file, whatever way leads to it.
    fn full_path(&self, path: &str) -> String;
    /// Connections share the locks of a file if this number, the full path and the identity of the file are the same.
    fn identity(&self) -> usize {
        std::ptr::from_ref(self).cast::<()>() as usize
    }
    /// Milliseconds since 1970.
    fn now(&self) -> i64 {
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_millis() as i64)
    }
    /// Minutes that local time is ahead of UTC at a time in seconds since 1970.
    fn local_offset(&self, _seconds: i64) -> i32 {
        0
    }
}

static IS_RUNNING: OnceLock<fn() -> bool> = OnceLock::new();

/// Sets how to know that the calling thread must not wait for the disk, because others wait for it. The first one stays. Each use
/// of [`HostFiles`] on such a thread is an error in a debug build.
pub fn watch_waits(is_running: fn() -> bool) {
    let _ = IS_RUNNING.set(is_running);
}

fn can_wait() {
    debug_assert!(
        !IS_RUNNING.get().is_some_and(|is_running| is_running()),
        "this thread waits for a database file while others wait for it"
    );
}

/// The files of the computer.
#[derive(Clone, Copy, Debug, Default)]
pub struct HostFiles;

struct HostFile(std::fs::File);

impl Vfs for HostFiles {
    fn open(&self, path: &str, mode: OpenMode) -> io::Result<Arc<dyn File>> {
        can_wait();
        let mut options = OpenOptions::new();
        options.read(true).write(mode != OpenMode::Read).create(mode == OpenMode::Create);
        let file = options.open(path)?;
        if file.metadata()?.is_dir() {
            return Err(ErrorKind::IsADirectory.into());
        }
        Ok(Arc::new(HostFile(file)))
    }

    fn delete(&self, path: &str) -> io::Result<()> {
        can_wait();
        match std::fs::remove_file(path) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    fn exists(&self, path: &str) -> bool {
        std::path::Path::new(path).exists()
    }

    fn identity(&self) -> usize {
        0
    }

    fn full_path(&self, path: &str) -> String {
        let path = std::path::Path::new(path);
        let folder = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
        match (folder.canonicalize(), path.file_name()) {
            (Ok(folder), Some(name)) => folder.join(name).to_string_lossy().into_owned(),
            _ => path.to_string_lossy().into_owned(),
        }
    }
}

impl File for HostFile {
    fn read(&self, at: u64, buffer: &mut [u8]) -> io::Result<usize> {
        can_wait();
        let mut done = 0;
        while done < buffer.len() {
            match read_at(&self.0, at + done as u64, &mut buffer[done..]) {
                Ok(0) => break,
                Ok(n) => done += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(done)
    }

    fn write(&self, at: u64, bytes: &[u8]) -> io::Result<()> {
        can_wait();
        let mut done = 0;
        while done < bytes.len() {
            match write_at(&self.0, at + done as u64, &bytes[done..]) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(n) => done += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn set_len(&self, len: u64) -> io::Result<()> {
        can_wait();
        self.0.set_len(len)
    }

    fn len(&self) -> io::Result<u64> {
        self.0.metadata().map(|m| m.len())
    }

    fn sync(&self) -> io::Result<()> {
        can_wait();
        self.0.sync_data()
    }

    #[cfg(unix)]
    fn identity(&self) -> u64 {
        self.0.metadata().map_or(0, |m| std::os::unix::fs::MetadataExt::ino(&m))
    }
}

#[cfg(unix)]
fn read_at(file: &std::fs::File, at: u64, buffer: &mut [u8]) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buffer, at)
}

#[cfg(unix)]
fn write_at(file: &std::fs::File, at: u64, bytes: &[u8]) -> io::Result<usize> {
    std::os::unix::fs::FileExt::write_at(file, bytes, at)
}

#[cfg(windows)]
fn read_at(file: &std::fs::File, at: u64, buffer: &mut [u8]) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buffer, at)
}

#[cfg(windows)]
fn write_at(file: &std::fs::File, at: u64, bytes: &[u8]) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_write(file, bytes, at)
}

#[cfg(not(any(unix, windows)))]
use one_position::{read_at, write_at};

/// For systems that can only read where a file stands. All threads share that place, so they take turns.
#[cfg(any(test, not(any(unix, windows))))]
mod one_position {
    use std::fs::File;
    use std::io::{self, Read, Seek, SeekFrom, Write};

    use parking_lot::Mutex;

    static TURN: Mutex<()> = Mutex::new(());

    pub fn read_at(mut file: &File, at: u64, buffer: &mut [u8]) -> io::Result<usize> {
        let _turn = TURN.lock();
        file.seek(SeekFrom::Start(at))?;
        file.read(buffer)
    }

    pub fn write_at(mut file: &File, at: u64, bytes: &[u8]) -> io::Result<usize> {
        let _turn = TURN.lock();
        file.seek(SeekFrom::Start(at))?;
        file.write(bytes)
    }
}

/// Numbers without a pattern, for salts, `random()` and `randomblob`. They keep no secrets.
pub(crate) fn random() -> u64 {
    static STATE: AtomicU64 = AtomicU64::new(0);
    if STATE.load(Ordering::Relaxed) == 0 {
        let time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(1, |t| t.as_nanos() as u64);
        let place = std::ptr::from_ref(&STATE) as usize as u64;
        // Another thread may have been first, and its start is as good.
        let _ =
            STATE.compare_exchange(0, time ^ place.rotate_left(32) | 1, Ordering::Relaxed, Ordering::Relaxed);
    }
    let mut z = STATE.fetch_add(0x9e37_79b9_7f4a_7c15, Ordering::Relaxed);
    z = (z ^ z >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ z >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ z >> 31
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_position_reads_and_writes_the_same() {
        let name = format!("bareapk-sql-place-{}", std::process::id());
        let path = std::env::temp_dir().join(name);
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&path).unwrap();
        // The second one is behind the end, and zeros come between.
        assert_eq!(write_at(&file, 0, b"first").unwrap(), 5);
        assert_eq!(one_position::write_at(&file, 8, b"second").unwrap(), 6);
        assert_eq!(one_position::write_at(&file, 1, b"I").unwrap(), 1);
        for (at, len) in [(0, 14), (3, 6), (10, 100), (14, 4), (90, 4)] {
            let (mut own, mut other) = (vec![0xff; len], vec![0xff; len]);
            let count = read_at(&file, at, &mut own).unwrap();
            assert_eq!(one_position::read_at(&file, at, &mut other).unwrap(), count);
            assert_eq!(own, other);
        }
        assert_eq!(std::fs::read(&path).unwrap(), b"fIrst\0\0\0second");
        std::fs::remove_file(path).unwrap();
    }
}
