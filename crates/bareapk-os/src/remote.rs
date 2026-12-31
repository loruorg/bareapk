//! Files whose contents another part of the program gives, as a file system in user space does it.

use std::any::Any;
use std::sync::Arc;

use crate::Os;
use crate::abi::*;
use crate::errno::{Errno, Result};
use crate::fd::Fd;
use crate::file::{FileObject, MapSource, OpenFile, Stat, next_inode};

/// Who gives the contents of a file. The calls come from each thread that uses the file, and can take long.
pub trait Remote: Send + Sync {
    fn size(&self) -> Result<u64>;

    /// Fewer bytes than asked for mean that the file ends there.
    fn read(&self, buf: &mut [u8], at: u64) -> Result<usize>;

    fn write(&self, buf: &[u8], at: u64) -> Result<usize>;

    /// Returns when everything written is safe.
    fn sync(&self) -> Result<()>;

    /// Nobody has the file open any more.
    fn close(&self);
}

struct RemoteFile {
    remote: Box<dyn Remote>,
    ino: u64,
}

impl FileObject for RemoteFile {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn seekable(&self) -> bool {
        true
    }

    fn read_at(&self, buf: &mut [u8], at: u64) -> Result<usize> {
        self.remote.read(buf, at)
    }

    fn write_at(&self, buf: &[u8], at: u64, append: bool) -> Result<(usize, u64)> {
        let at = if append { self.remote.size()? } else { at };
        let written = self.remote.write(buf, at)?;
        Ok((written, at + written as u64))
    }

    fn stat(&self) -> Result<Stat> {
        let size = i64::try_from(self.remote.size()?).map_err(|_| Errno::EOVERFLOW)?;
        let blocks = size.saturating_add(511) / 512;
        let mode = S_IFREG | 0o600;
        Ok(Stat { ino: self.ino, mode, nlink: 1, size, blksize: 4096, blocks, ..Stat::default() })
    }

    fn sync(&self, _data_only: bool) -> Result<()> {
        self.remote.sync()
    }

    fn map_source(&self, _os: &Os, shared: bool) -> Result<MapSource<'_>> {
        if shared {
            return Err(Errno::ENODEV);
        }
        let size = usize::try_from(self.remote.size()?).map_err(|_| Errno::EOVERFLOW)?;
        let mut all = vec![0; size];
        let length = self.remote.read(&mut all, 0)?;
        all.truncate(length);
        Ok(MapSource::Bytes(Arc::new(all)))
    }
}

impl Drop for RemoteFile {
    fn drop(&mut self) {
        self.remote.close();
    }
}

impl Os {
    /// Opens a file that `remote` gives. `flags` has the access mode.
    pub fn open_remote(&self, remote: Box<dyn Remote>, flags: i32) -> Result<Fd> {
        let ino = next_inode();
        let file = RemoteFile { remote, ino };
        let file = OpenFile::new(self, Box::new(file), flags, format!("/mnt/appfuse/{ino}"));
        self.install(file, flags & O_CLOEXEC != 0)
    }
}
