//! Files that stand for something of the program itself.
//!
//! On a device such a file belongs to a driver: memory of the graphics card, or a fence. What matters is that it goes to another
//! process through a socket, as each file does.

use std::any::Any;
use std::sync::Arc;

use crate::Os;
use crate::abi::O_RDWR;
use crate::errno::{Errno, Result};
use crate::fd::Fd;
use crate::file::{FileObject, OpenFile, Stat, anon_stat, next_inode};

/// Something of the program.
pub type Thing = Arc<dyn Any + Send + Sync>;

struct ThingFile {
    thing: Thing,
    ino: u64,
}

impl FileObject for ThingFile {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn stat(&self) -> Result<Stat> {
        Ok(anon_stat(0, self.ino))
    }
}

impl Os {
    /// Opens a file that holds `thing` as long as somebody has the file. `name` is what `/proc/self/fd` says about it.
    pub fn open_thing(&self, name: &str, thing: Thing) -> Result<Fd> {
        let object = ThingFile { thing, ino: next_inode() };
        self.install(OpenFile::new(self, Box::new(object), O_RDWR, name.into()), true)
    }

    /// What such a file holds. Another file is `EINVAL`.
    pub fn thing_of(&self, fd: Fd) -> Result<Thing> {
        Ok(self.file(fd)?.downcast::<ThingFile>().ok_or(Errno::EINVAL)?.thing.clone())
    }
}
