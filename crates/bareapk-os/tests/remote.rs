//! Files whose contents the program gives.

mod common;

use std::sync::{Arc, Mutex};

use bareapk_os::abi::*;
use bareapk_os::{Errno, Remote, Result};
use common::session;

#[derive(Default)]
struct Shared {
    data: Mutex<Vec<u8>>,
    closed: Mutex<u32>,
}

struct Memory(Arc<Shared>);

impl Remote for Memory {
    fn size(&self) -> Result<u64> {
        Ok(self.0.data.lock().unwrap().len() as u64)
    }

    fn read(&self, buf: &mut [u8], at: u64) -> Result<usize> {
        let data = self.0.data.lock().unwrap();
        let rest = data.get(at as usize..).unwrap_or_default();
        let length = rest.len().min(buf.len());
        buf[..length].copy_from_slice(&rest[..length]);
        Ok(length)
    }

    fn write(&self, buf: &[u8], at: u64) -> Result<usize> {
        let mut data = self.0.data.lock().unwrap();
        let end = at as usize + buf.len();
        if data.len() < end {
            data.resize(end, 0);
        }
        data[at as usize..end].copy_from_slice(buf);
        Ok(buf.len())
    }

    fn sync(&self) -> Result<()> {
        Ok(())
    }

    fn close(&self) {
        *self.0.closed.lock().unwrap() += 1;
    }
}

#[test]
fn a_remote_file_is_like_one_on_the_disk() {
    let session = session();
    let os = &session.os;
    let shared = Arc::new(Shared::default());
    let fd = os.open_remote(Box::new(Memory(shared.clone())), O_RDWR).unwrap();
    assert_eq!(os.write(fd, b"hello world").unwrap(), 11);
    assert_eq!(os.fstat(fd).unwrap().size, 11);
    let mut buf = [0; 5];
    assert_eq!(os.pread(fd, &mut buf, 6).unwrap(), 5);
    assert_eq!(&buf, b"world");
    let again = os.dup(fd).unwrap();
    os.close(fd).unwrap();
    assert_eq!((os.read(again, &mut buf).unwrap(), *shared.closed.lock().unwrap()), (0, 0));
    os.close(again).unwrap();
    assert_eq!(*shared.closed.lock().unwrap(), 1);
    let reads = os.open_remote(Box::new(Memory(shared)), O_RDONLY).unwrap();
    assert_eq!(os.write(reads, b"x").unwrap_err(), Errno::EBADF);
}
