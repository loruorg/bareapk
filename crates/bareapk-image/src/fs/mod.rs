//! Read-only file systems over a [`Disk`].

mod erofs;
mod ext4;
mod lz4;

use std::sync::Arc;

use crate::disk::{Disk, Source};
use crate::{Error, Result, le};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    Symlink,
    /// Devices, pipes and sockets.
    Other,
}

impl Kind {
    fn of_mode(mode: u16) -> Self {
        match mode & 0o170000 {
            0o100000 => Self::File,
            0o040000 => Self::Dir,
            0o120000 => Self::Symlink,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Node {
    pub(crate) id: u64,
    pub kind: Kind,
    pub len: u64,
}

pub trait FileSystem: Send + Sync {
    fn root(&self) -> Result<Node>;
    fn node(&self, id: u64) -> Result<Node>;
    /// Names and node numbers of a folder, without `.` and `..`.
    fn list(&self, dir: &Node) -> Result<Vec<(String, u64)>>;
    /// The contents of a file, folder or link.
    fn open(&self, node: &Node) -> Result<Disk>;
    /// Where the contents start on the disk. Reading files in this order avoids jumps.
    fn position(&self, node: &Node) -> Result<u64>;
}

/// Finds out which file system a partition has.
pub fn mount(disk: Disk) -> Result<Arc<dyn FileSystem>> {
    if disk.len() < 2048 {
        return Err(Error::unsupported("file system", "the partition has less than 2048 bytes"));
    }
    let start = disk.read_vec(1024, 128)?;
    if le::u16(&start, 56) == ext4::MAGIC {
        return Ok(Arc::new(ext4::Ext4::new(disk)?));
    }
    if le::u32(&start, 0) == erofs::MAGIC {
        return Ok(Arc::new(erofs::Erofs::new(disk)?));
    }
    Err(Error::unsupported("file system", "the partition is neither ext4 nor EROFS"))
}

/// Largest file that is read into memory at once.
const MEMORY_LIMIT: u64 = 1 << 30;

pub(crate) fn read_all(source: &dyn Source) -> Result<Vec<u8>> {
    if source.len() > MEMORY_LIMIT {
        return Err(Error::unsupported(
            "file",
            format!("{} bytes are too many to read at once", source.len()),
        ));
    }
    source.read_vec(0, source.len() as usize)
}

#[cfg(test)]
mod tests;
