//! The files of the device as the database sees them.

use std::io;
use std::sync::{Arc, Weak};

use bareapk_os::abi::{F_OK, O_CLOEXEC, O_CREAT, O_RDONLY, O_RDWR};
use bareapk_os::{Errno, Fd, Os};
use bareapk_sql::{File, OpenMode, Vfs};
use bareapk_vm::Vm;

/// The mode of new files. The Java side changes it when the app wants to share them.
const MODE: u32 = 0o600;

pub(super) struct DeviceFiles {
    pub os: Arc<Os>,
    pub vm: Weak<Vm>,
}

struct DeviceFile {
    os: Arc<Os>,
    fd: Fd,
}

fn error(errno: Errno) -> io::Error {
    let kind = match errno {
        Errno::ENOENT => io::ErrorKind::NotFound,
        Errno::EACCES | Errno::EPERM | Errno::EROFS => io::ErrorKind::PermissionDenied,
        Errno::ENOSPC => io::ErrorKind::StorageFull,
        _ => io::ErrorKind::Other,
    };
    io::Error::new(kind, errno.message())
}

impl Vfs for DeviceFiles {
    fn open(&self, path: &str, mode: OpenMode) -> io::Result<Arc<dyn File>> {
        let flags = match mode {
            OpenMode::Read => O_RDONLY,
            OpenMode::Write => O_RDWR,
            OpenMode::Create => O_RDWR | O_CREAT,
        };
        let fd = self.os.open(path, flags | O_CLOEXEC, MODE).map_err(error)?;
        let file = DeviceFile { os: self.os.clone(), fd };
        // Each process has its databases open in the first one, which can go on without the app.
        self.os.keep_file(fd).map_err(error)?;
        if self.os.fstat(fd).map_err(error)?.is_dir() {
            return Err(io::ErrorKind::IsADirectory.into());
        }
        Ok(Arc::new(file))
    }

    fn delete(&self, path: &str) -> io::Result<()> {
        match self.os.unlink(path) {
            Err(Errno::ENOENT) => Ok(()),
            other => other.map_err(error),
        }
    }

    fn exists(&self, path: &str) -> bool {
        self.os.access(path, F_OK).is_ok()
    }

    fn full_path(&self, path: &str) -> String {
        // The file itself can be missing until it is made, but its folder is there.
        let (folder, name) = path.rsplit_once('/').unwrap_or((".", path));
        let folder = if folder.is_empty() { "/" } else { folder };
        match self.os.realpath(folder) {
            Ok(folder) => format!("{}/{name}", String::from_utf8_lossy(&folder).trim_end_matches('/')),
            Err(_) => path.to_owned(),
        }
    }

    fn identity(&self) -> usize {
        Arc::as_ptr(&self.os) as usize
    }

    fn now(&self) -> i64 {
        self.os.wall_millis()
    }

    fn local_offset(&self, seconds: i64) -> i32 {
        let Some(vm) = self.vm.upgrade() else { return 0 };
        let Some(env) = vm.current() else { return 0 };
        env.managed(|| {
            let zone = env.call_static::<bareapk_vm::Ref>(
                "java/util/TimeZone",
                "getDefault",
                "()Ljava/util/TimeZone;",
                (),
            );
            let offset = zone.and_then(|z| env.call::<i32>(z, "getOffset", "(J)I", (seconds * 1000,)));
            env.ignore(offset).unwrap_or(0) / 60_000
        })
    }
}

impl File for DeviceFile {
    fn read(&self, at: u64, buffer: &mut [u8]) -> io::Result<usize> {
        let mut done = 0;
        while done < buffer.len() {
            match self.os.pread(self.fd, &mut buffer[done..], (at + done as u64) as i64) {
                Ok(0) => break,
                Ok(len) => done += len,
                Err(Errno::EINTR) => {}
                Err(e) => return Err(error(e)),
            }
        }
        Ok(done)
    }

    fn write(&self, at: u64, bytes: &[u8]) -> io::Result<()> {
        let mut done = 0;
        while done < bytes.len() {
            match self.os.pwrite(self.fd, &bytes[done..], (at + done as u64) as i64) {
                Ok(len) => done += len,
                Err(Errno::EINTR) => {}
                Err(e) => return Err(error(e)),
            }
        }
        Ok(())
    }

    fn set_len(&self, len: u64) -> io::Result<()> {
        self.os.ftruncate(self.fd, len as i64).map_err(error)
    }

    fn len(&self) -> io::Result<u64> {
        self.os.fstat(self.fd).map(|s| s.size as u64).map_err(error)
    }

    fn sync(&self) -> io::Result<()> {
        self.os.fsync(self.fd, true).map_err(error)
    }

    fn identity(&self) -> u64 {
        self.os.fstat(self.fd).map_or(0, |s| s.ino)
    }
}

impl Drop for DeviceFile {
    fn drop(&mut self) {
        let _ = self.os.close(self.fd);
    }
}
