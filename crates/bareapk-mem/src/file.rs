//! Files that are only read. They are mapped, so all sessions share one copy of them in the cache of the system.

use std::fs::File;
use std::io;
use std::ops::Deref;
use std::path::Path;

/// The contents of a file. The file must not change while this lives.
#[derive(Debug)]
pub struct MappedFile(Contents);

#[cfg(not(target_family = "wasm"))]
type Contents = Option<memmap2::Mmap>;
#[cfg(target_family = "wasm")]
type Contents = Vec<u8>;

impl MappedFile {
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        Self::of(&File::open(path)?)
    }

    /// The contents of an open file, from its start to its present end.
    #[cfg(not(target_family = "wasm"))]
    pub fn of(file: &File) -> io::Result<Self> {
        if file.metadata()?.len() == 0 {
            // There is nothing to map.
            return Ok(Self(None));
        }
        // SAFETY: the map is read-only. As for every program that maps files, another process that cuts the file while it is
        // mapped makes reads fail. Files of the platform and of apps are written once and then only replaced as a whole.
        let map = unsafe { memmap2::Mmap::map(file)? };
        clean::add(map.as_ptr(), map.len());
        Ok(Self(Some(map)))
    }

    /// The contents of an open file, from its start to its present end.
    #[cfg(target_family = "wasm")]
    pub fn of(mut file: &File) -> io::Result<Self> {
        let mut contents = Vec::new();
        io::Read::read_to_end(&mut file, &mut contents)?;
        Ok(Self(contents))
    }
}

impl Deref for MappedFile {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        #[cfg(not(target_family = "wasm"))]
        return self.0.as_deref().unwrap_or_default();
        #[cfg(target_family = "wasm")]
        &self.0
    }
}

impl AsRef<[u8]> for MappedFile {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

#[cfg(not(target_family = "wasm"))]
impl Drop for MappedFile {
    fn drop(&mut self) {
        if let Some(map) = &self.0 {
            clean::remove(map.as_ptr(), map.len());
        }
    }
}

#[cfg(not(target_family = "wasm"))]
pub use clean::{
    add as note_file_pages, is_in_file, release_files, release_pages, remove as forget_file_pages,
};

#[cfg(not(target_family = "wasm"))]
mod clean {
    use std::sync::{Mutex, PoisonError};

    /// Start and length of each mapping.
    static ALL: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

    /// Notes a mapping of a file that somebody else has made. Nobody can write to its pages.
    pub fn add(start: *const u8, len: usize) {
        ALL.lock().unwrap_or_else(PoisonError::into_inner).push((start as usize, len));
    }

    /// Forgets a mapping, before it goes away.
    pub fn remove(start: *const u8, len: usize) {
        let mut all = ALL.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(i) = all.iter().position(|m| *m == (start as usize, len)) {
            all.swap_remove(i);
        }
    }

    /// Whether these bytes lie in a mapped file, so that they cost nothing to keep.
    pub fn is_in_file(bytes: &[u8]) -> bool {
        let (start, end) = (bytes.as_ptr() as usize, bytes.as_ptr() as usize + bytes.len());
        let all = ALL.lock().unwrap_or_else(PoisonError::into_inner);
        all.iter().any(|(at, len)| *at <= start && end <= at + len)
    }

    /// Takes the pages of all mapped files, and of the code of this program, out of the memory of this process. They stay in
    /// the cache of the system. A later use is a page fault without a read of the disk, as long as the system has room.
    pub fn release_files() {
        // macOS does not count clean pages of files as memory of a process.
        #[cfg(any(target_os = "linux", target_os = "android", windows))]
        {
            // A mapping leaves the list before it goes away, so all of them exist as long as the lock is held.
            let all = ALL.lock().unwrap_or_else(PoisonError::into_inner);
            for (start, len) in all.iter().chain(&program()) {
                #[cfg(not(windows))]
                // SAFETY: nobody can write to these pages, so the file has the same contents. Other threads that read them
                // at this moment get them again.
                unsafe {
                    libc::madvise(*start as *mut _, *len, libc::MADV_DONTNEED);
                }
                #[cfg(windows)]
                // SAFETY: the call takes pages that are not locked out of the working set, which is what it says about its
                // error. The contents stay.
                unsafe {
                    windows_sys::Win32::System::Memory::VirtualUnlock(*start as *const _, *len);
                }
            }
        }
    }

    /// The same for a process that has nothing to do. Windows takes all pages of it, and packs those that nobody asks for.
    pub fn release_pages() {
        #[cfg(not(windows))]
        release_files();
        #[cfg(windows)]
        // SAFETY: the call only moves pages from the working set to the lists of the system, which keep their contents.
        unsafe {
            use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
            use windows_sys::Win32::System::Threading::GetCurrentProcess;
            K32EmptyWorkingSet(GetCurrentProcess());
        }
    }

    /// The parts of this program that are never written.
    #[cfg(windows)]
    fn program() -> Vec<(usize, usize)> {
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::System::Memory::*;
        // SAFETY: without a name the call gives the start of the program.
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let (mut out, mut at) = (Vec::new(), base);
        loop {
            // SAFETY: zeros are valid for the structure, and the call fills it.
            let (found, info) = unsafe {
                let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
                (VirtualQuery(at as *const _, &mut info, size_of_val(&info)), info)
            };
            if found == 0 || info.AllocationBase as usize != base {
                return out;
            }
            if matches!(info.Protect, PAGE_READONLY | PAGE_EXECUTE | PAGE_EXECUTE_READ) {
                out.push((info.BaseAddress as usize, info.RegionSize));
            }
            at = info.BaseAddress as usize + info.RegionSize;
        }
    }

    /// The parts of this program that are never written: its code and its constants without addresses.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn program() -> Vec<(usize, usize)> {
        unsafe extern "C" fn visit(
            info: *mut libc::dl_phdr_info,
            _size: libc::size_t,
            out: *mut libc::c_void,
        ) -> libc::c_int {
            // SAFETY: the system gives a valid description, and `out` is the list below.
            unsafe {
                let (info, out) = (&*info, &mut *out.cast::<Vec<(usize, usize)>>());
                let parts = std::slice::from_raw_parts(info.dlpi_phdr, usize::from(info.dlpi_phnum));
                let page = crate::pages::page_size();
                for p in parts.iter().filter(|p| p.p_type == libc::PT_LOAD && p.p_flags & libc::PF_W == 0) {
                    let start = info.dlpi_addr as usize + p.p_vaddr as usize;
                    // Only whole pages, because a neighbour with other rights can begin on the last one.
                    let (low, high) =
                        (start.next_multiple_of(page), (start + p.p_filesz as usize) / page * page);
                    if low < high {
                        out.push((low, high - low));
                    }
                }
            }
            // The first description is that of the program. Other libraries stay as they are.
            1
        }
        let mut out: Vec<(usize, usize)> = Vec::new();
        // SAFETY: the function above has the right form, and the list lives during the call.
        unsafe { libc::dl_iterate_phdr(Some(visit), (&raw mut out).cast()) };
        out
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;

    #[test]
    fn files_leave_the_memory_and_come_back() {
        let path = std::env::temp_dir().join(format!("bareapk-mem-{}", std::process::id()));
        let contents: Vec<u8> = (0..4u32 << 20).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &contents).unwrap();
        let file = MappedFile::open(&path).unwrap();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let resident = || crate::parts().iter().find(|p| p.name == name).map_or(0, |p| p.resident);
        assert!(*file == contents[..]);
        let before = resident();
        release_files();
        if !cfg!(target_vendor = "apple") {
            assert!(before >= 4 << 20, "{before}");
            assert!(resident() < 1 << 20, "{} of {before} bytes stay", resident());
        }
        assert!(*file == contents[..]);
        assert!(is_in_file(&file[100..200]) && !is_in_file(&contents[..10]));
        drop(file);
        std::fs::write(&path, b"").unwrap();
        assert!(MappedFile::open(&path).unwrap().is_empty());
        std::fs::remove_file(&path).unwrap();
        assert!(MappedFile::open(&path).is_err());
    }
}
