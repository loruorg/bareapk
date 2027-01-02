//! Files for fences of the graphics card, as `sync_file` of Linux has them: a program waits with `poll` until the work is done.
//!
//! The card of a session does all work in the order of the calls, also that of other processes. So whoever gets such a file never
//! has to wait, and every fence is over from its start.

use crate::Os;
use crate::abi::{O_RDWR, SYNC_IOC_FILE_INFO, SYNC_IOC_MERGE};
use crate::errno::{Errno, Result};
use crate::fd::Fd;
use crate::file::{FileObject, Io, OpenFile, Stat, anon_stat, next_inode};
use crate::user;

struct Fence {
    /// When it was made, in nanoseconds of the monotonic clock.
    time: i64,
    ino: u64,
}

/// `status` of a fence that is over.
const DONE: i32 = 1;
const NAME: &[u8] = b"bareapk";
const NAME_LEN: usize = 32;
/// The size of `sync_fence_info`: two names, the status, flags and the time.
const PART: usize = 80;

impl FileObject for Fence {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn stat(&self) -> Result<Stat> {
        Ok(anon_stat(0, self.ino))
    }

    fn ioctl(&self, io: &Io<'_>, request: u32, _value: usize, data: &mut [u8]) -> Result<i32> {
        let word = |data: &[u8], at: usize| {
            data.get(at..at + 4).and_then(|b| b.try_into().ok()).map(i32::from_le_bytes).ok_or(Errno::EINVAL)
        };
        match request {
            // `sync_merge_data`: a name, the other file, and the new one.
            SYNC_IOC_MERGE => {
                let other = io.os.file(word(data, NAME_LEN)?)?;
                let time = self.time.max(other.downcast::<Fence>().ok_or(Errno::EINVAL)?.time);
                let new = io.os.open_fence_of(time)?;
                data[NAME_LEN + 4..NAME_LEN + 8].copy_from_slice(&new.to_le_bytes());
            }
            // `sync_file_info`: a name, the status, flags, how many parts there is room for, and the address of the parts.
            SYNC_IOC_FILE_INFO => {
                let room = word(data, NAME_LEN + 8)?;
                data[..NAME.len()].copy_from_slice(NAME);
                data[NAME_LEN..NAME_LEN + 4].copy_from_slice(&DONE.to_le_bytes());
                data[NAME_LEN + 8..NAME_LEN + 12].copy_from_slice(&1u32.to_le_bytes());
                let at = data.get(NAME_LEN + 16..NAME_LEN + 24).and_then(|b| b.try_into().ok());
                let at = at.map(u64::from_le_bytes).ok_or(Errno::EINVAL)?;
                if room > 0 {
                    let mut part = [0; PART];
                    part[..NAME.len()].copy_from_slice(NAME);
                    part[NAME_LEN..NAME_LEN + NAME.len()].copy_from_slice(NAME);
                    part[2 * NAME_LEN..2 * NAME_LEN + 4].copy_from_slice(&DONE.to_le_bytes());
                    part[2 * NAME_LEN + 8..].copy_from_slice(&self.time.to_le_bytes());
                    user::write_bytes(at, &part)?;
                }
            }
            _ => return Err(Errno::ENOTTY),
        }
        Ok(0)
    }
}

impl Os {
    /// Opens the file of a fence that is over.
    pub fn open_fence(&self) -> Result<Fd> {
        self.open_fence_of(self.monotonic_nanos())
    }

    fn open_fence_of(&self, time: i64) -> Result<Fd> {
        let object = Fence { time, ino: next_inode() };
        self.install(OpenFile::new(self, Box::new(object), O_RDWR, "anon_inode:sync_file".into()), true)
    }
}
