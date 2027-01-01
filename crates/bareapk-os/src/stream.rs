//! Descriptors whose other end is code of the host: standard input and output, or a test that collects what it sees.

use std::any::Any;
use std::io::{Read, Write};

use parking_lot::Mutex;

use crate::abi::*;
use crate::errno::{Errno, Result};
use crate::file::{FileObject, Io, OpenFile, Stat};
use crate::{Fd, Os};

struct Stream {
    from: Option<Mutex<Box<dyn Read + Send>>>,
    to: Option<Mutex<Box<dyn Write + Send>>>,
}

/// The largest piece that goes to the host at once.
const MOST: usize = 64 << 10;

impl FileObject for Stream {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn read(&self, io: &Io<'_>, buf: &mut [u8]) -> Result<usize> {
        let from = self.from.as_ref().ok_or(Errno::EBADF)?;
        // The wait can be long, and the memory of the caller must not go to the host for so long. See `mem::Use`.
        let mut own = vec![0; buf.len().min(MOST)];
        let n = io.os.task().away(|| from.lock().read(&mut own))?;
        buf[..n].copy_from_slice(&own[..n]);
        Ok(n)
    }

    fn write(&self, io: &Io<'_>, buf: &[u8]) -> Result<usize> {
        let to = self.to.as_ref().ok_or(Errno::EBADF)?;
        let task = io.os.task();
        for part in buf.chunks(MOST) {
            let own = part.to_vec();
            task.away(|| {
                let mut to = to.lock();
                to.write_all(&own).and_then(|()| to.flush())
            })?;
        }
        Ok(buf.len())
    }

    fn stat(&self) -> Result<Stat> {
        Ok(Stat { mode: S_IFCHR | 0o620, nlink: 1, blksize: 1024, ..Stat::default() })
    }
}

impl Os {
    /// Opens a descriptor that reads from one stream and writes to another. It gets the lowest free number. Each write is
    /// flushed. Reads wait in the calling thread, and [`Os::interrupt_fd`] does not end them.
    pub fn open_stream(
        &self,
        from: Option<Box<dyn Read + Send>>,
        to: Option<Box<dyn Write + Send>>,
        name: &str,
    ) -> Result<Fd> {
        let flags = match (&from, &to) {
            (Some(_), Some(_)) => O_RDWR,
            (None, Some(_)) => O_WRONLY,
            _ => O_RDONLY,
        };
        let stream = Stream { from: from.map(Mutex::new), to: to.map(Mutex::new) };
        self.install(OpenFile::new(self, Box::new(stream), flags, name.to_owned()), false)
    }

    /// Gives a new session `/dev/null` as descriptors 0, 1 and 2, as Android does it for apps. Else the first files that it
    /// opens would get these numbers, and code that prints something would write into them.
    pub fn use_null_streams(&self) -> Result<()> {
        (0..3).try_for_each(|_| self.open("/dev/null", O_RDWR, 0).map(drop))
    }

    /// Connects descriptors 0, 1 and 2 of a new session with those of this process.
    pub fn use_host_streams(&self) -> Result<()> {
        self.open_stream(Some(Box::new(std::io::stdin())), None, "/dev/stdin")?;
        self.open_stream(None, Some(Box::new(std::io::stdout())), "/dev/stdout")?;
        self.open_stream(None, Some(Box::new(std::io::stderr())), "/dev/stderr")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::OsConfig;

    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_new_session_has_streams_that_lead_nowhere() {
        let os = Os::new(OsConfig::default()).unwrap();
        os.use_null_streams().unwrap();
        assert_eq!((os.write(1, b"text"), os.read(0, &mut [0; 4])), (Ok(4), Ok(0)));
        assert_eq!(os.open("/dev/null", O_RDONLY, 0), Ok(3));
    }

    #[test]
    fn code_of_the_host_is_the_other_end() {
        let os = Os::new(OsConfig::default()).unwrap();
        let seen = Shared::default();
        let fd = os.open_stream(Some(Box::new(&b"abc"[..])), Some(Box::new(seen.clone())), "test").unwrap();
        assert_eq!(os.write(fd, b"hello"), Ok(5));
        assert_eq!(*seen.0.lock(), b"hello");
        let mut buf = [0; 8];
        assert_eq!(os.read(fd, &mut buf), Ok(3));
        assert_eq!(&buf[..3], b"abc");
        assert_eq!(os.read(fd, &mut buf), Ok(0));
        assert!(os.lseek(fd, 0, SEEK_SET).is_err());
    }
}
