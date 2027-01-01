//! Memory with a descriptor: `memfd_create` and `/dev/ashmem`.

use std::fs::File;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use parking_lot::Mutex;

use crate::Os;
use crate::abi::*;
use crate::errno::{Errno, Result};
use crate::fd::Fd;
use crate::file::{FileObject, Io, MapSource, OpenFile, Stat, anon_stat, next_inode};
use crate::fs::native;

pub(crate) struct SharedMemory {
    file: Arc<File>,
    ino: u64,
    seals: AtomicI32,
    ashmem: Option<Mutex<Ashmem>>,
    /// Owned by root and closed to writers: the property area.
    system: bool,
}

struct Ashmem {
    name: String,
    size: u64,
    prot: i32,
    /// What the path of the device says.
    device: Stat,
}

/// A file of the host that nobody can see and that is gone when the last handle is closed.
pub(crate) fn hidden_file(os: &Os) -> Result<File> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use std::os::fd::FromRawFd;
        // SAFETY: the name is a C string.
        let fd = unsafe { libc::memfd_create(c"bareapk".as_ptr(), libc::MFD_CLOEXEC) };
        if fd >= 0 {
            // SAFETY: the descriptor is new and has no other owner.
            return Ok(unsafe { File::from_raw_fd(fd) });
        }
    }
    let path = os.temp_dir.join(format!("bareapk-{}-{}", bareapk_mem::process_id(), next_inode()));
    let mut options = File::options();
    options.read(true).write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_TEMPORARY, FILE_FLAG_DELETE_ON_CLOSE};
        options.attributes(FILE_ATTRIBUTE_TEMPORARY).custom_flags(FILE_FLAG_DELETE_ON_CLOSE);
    }
    let file = options.open(&path)?;
    #[cfg(not(windows))]
    std::fs::remove_file(&path)?;
    Ok(file)
}

impl SharedMemory {
    pub fn ashmem(os: &Os, device: Stat) -> Result<SharedMemory> {
        let prot = PROT_READ | PROT_WRITE | PROT_EXEC;
        let info = Ashmem { name: "dev/ashmem".to_owned(), size: 0, prot, device };
        Ok(SharedMemory {
            file: Arc::new(hidden_file(os)?),
            ino: next_inode(),
            seals: AtomicI32::new(F_SEAL_SEAL),
            ashmem: Some(Mutex::new(info)),
            system: false,
        })
    }

    /// The same memory for guests that may only read it.
    pub fn read_only_copy(&self) -> Result<SharedMemory> {
        let seals = AtomicI32::new(F_SEAL_SEAL | F_SEAL_WRITE | F_SEAL_GROW | F_SEAL_SHRINK);
        Ok(SharedMemory { file: self.file.clone(), ino: self.ino, seals, ashmem: None, system: true })
    }

    /// Tells this memory from all other.
    pub fn number(&self) -> u64 {
        self.ino
    }

    pub fn seals(&self) -> i32 {
        self.seals.load(Ordering::SeqCst)
    }

    pub fn add_seals(&self, new: i32) -> Result<()> {
        if new & !0x1f != 0 {
            return Err(Errno::EINVAL);
        }
        if self.seals() & F_SEAL_SEAL != 0 {
            return Err(Errno::EPERM);
        }
        self.seals.fetch_or(new, Ordering::SeqCst);
        Ok(())
    }

    /// Checks what the seals and the ashmem mask allow.
    pub fn check_map(&self, len: usize, prot: i32, shared: bool) -> Result<()> {
        if shared && prot & PROT_WRITE != 0 && self.seals() & (F_SEAL_WRITE | F_SEAL_FUTURE_WRITE) != 0 {
            return Err(Errno::EPERM);
        }
        if let Some(a) = &self.ashmem {
            let a = a.lock();
            if a.size == 0 || len as u64 > a.size.next_multiple_of(GUEST_PAGE as u64) {
                return Err(Errno::EINVAL);
            }
            if prot & !a.prot != 0 {
                return Err(Errno::EPERM);
            }
        }
        Ok(())
    }
}

impl FileObject for SharedMemory {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn seekable(&self) -> bool {
        true
    }

    fn read_at(&self, buf: &mut [u8], at: u64) -> Result<usize> {
        native::read_at(&self.file, buf, at)
    }

    fn write_at(&self, buf: &[u8], at: u64, append: bool) -> Result<(usize, u64)> {
        if self.ashmem.is_some() {
            return Err(Errno::EINVAL);
        }
        let size = self.file.metadata()?.len();
        let at = if append { size } else { at };
        let seals = self.seals();
        if seals & (F_SEAL_WRITE | F_SEAL_FUTURE_WRITE) != 0
            || seals & F_SEAL_GROW != 0 && at + buf.len() as u64 > size
        {
            return Err(Errno::EPERM);
        }
        let n = native::write_at(&self.file, buf, at)?;
        Ok((n, at + n as u64))
    }

    fn stat(&self) -> Result<Stat> {
        if let Some(info) = &self.ashmem {
            return Ok(info.lock().device);
        }
        let size = self.file.metadata()?.len() as i64;
        let kind = S_IFREG | if self.system { 0o444 } else { 0o777 };
        Ok(Stat { mode: kind, size, blocks: (size + 511) / 512, ..anon_stat(0, self.ino) })
    }

    fn set_len(&self, len: u64) -> Result<()> {
        if self.ashmem.is_some() {
            return Err(Errno::EINVAL);
        }
        let size = self.file.metadata()?.len();
        let seals = self.seals();
        if seals & F_SEAL_SHRINK != 0 && len < size || seals & F_SEAL_GROW != 0 && len > size {
            return Err(Errno::EPERM);
        }
        Ok(self.file.set_len(len)?)
    }

    fn sync(&self, _data_only: bool) -> Result<()> {
        Ok(())
    }

    fn map_source(&self, _os: &Os, _shared: bool) -> Result<MapSource<'_>> {
        Ok(MapSource::Host(&self.file))
    }

    fn ioctl(&self, _io: &Io<'_>, request: u32, value: usize, data: &mut [u8]) -> Result<i32> {
        let Some(info) = &self.ashmem else { return Err(Errno::ENOTTY) };
        let mut info = info.lock();
        match request {
            ASHMEM_SET_NAME => {
                let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
                info.name = format!("dev/ashmem/{}", String::from_utf8_lossy(&data[..end]));
            }
            ASHMEM_GET_NAME => {
                let name = info.name.strip_prefix("dev/ashmem/").unwrap_or(&info.name);
                let n = name.len().min(data.len().saturating_sub(1));
                data[..n].copy_from_slice(&name.as_bytes()[..n]);
                if let Some(end) = data.get_mut(n) {
                    *end = 0;
                }
            }
            ASHMEM_SET_SIZE => {
                self.file.set_len(value as u64)?;
                info.size = value as u64;
            }
            ASHMEM_GET_SIZE => return Ok(info.size.min(i32::MAX as u64) as i32),
            ASHMEM_SET_PROT_MASK => {
                if value as i32 & !info.prot != 0 {
                    return Err(Errno::EINVAL);
                }
                info.prot = value as i32;
            }
            ASHMEM_GET_PROT_MASK => return Ok(info.prot),
            // Nothing is ever purged, so pinned memory always was there.
            ASHMEM_PIN | ASHMEM_UNPIN | ASHMEM_PURGE_ALL_CACHES => {}
            ASHMEM_GET_PIN_STATUS => return Ok(1),
            _ => return Err(Errno::ENOTTY),
        }
        Ok(0)
    }
}

impl Os {
    /// Memory like that of `/dev/ashmem` with contents that nobody can change.
    pub fn ashmem_with(&self, name: &str, contents: &[u8]) -> Result<Fd> {
        let object = SharedMemory::ashmem(self, self.stat("/dev/ashmem")?)?;
        object.file.set_len(contents.len() as u64)?;
        native::write_at(&object.file, contents, 0)?;
        if let Some(info) = &object.ashmem {
            let mut info = info.lock();
            info.name = format!("dev/ashmem/{name}");
            (info.size, info.prot) = (contents.len() as u64, PROT_READ);
        }
        self.install(OpenFile::new(self, Box::new(object), O_RDWR, "/dev/ashmem".into()), true)
    }

    /// `memfd_create`.
    pub fn memfd_create(&self, name: &str, flags: i32) -> Result<Fd> {
        if flags & !(MFD_CLOEXEC | MFD_ALLOW_SEALING) != 0 || name.len() > 249 {
            return Err(Errno::EINVAL);
        }
        let sealed = if flags & MFD_ALLOW_SEALING != 0 { 0 } else { F_SEAL_SEAL };
        let object = SharedMemory {
            file: Arc::new(hidden_file(self)?),
            ino: next_inode(),
            seals: AtomicI32::new(sealed),
            ashmem: None,
            system: false,
        };
        let file = OpenFile::new(self, Box::new(object), O_RDWR, format!("/memfd:{name} (deleted)"));
        self.install(file, flags & MFD_CLOEXEC != 0)
    }
}
