//! Which pages of files a process has in its memory, and how it gets them before it needs them.

use std::io;
use std::path::PathBuf;

/// True if this system tells which pages are there.
pub const KNOWS: bool = cfg!(any(target_os = "linux", target_os = "android"));

/// The state of a page of a mapped file. None if the process does not have it, and else if it has written to it.
pub type Page = Option<bool>;

/// The file that this code is in: the program, or a library of another one.
pub struct Program {
    pub path: PathBuf,
    /// Start and length of its parts that nobody writes to, in their order.
    pub parts: Vec<(usize, usize)>,
}

/// The states of the pages from `start` on, which is the start of a page.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn pages(start: usize, len: usize) -> io::Result<Vec<Page>> {
    use std::io::{Read, Seek, SeekFrom};

    use super::sys;

    // A word for each page. These bits are for everybody, and the place in the memory of the computer is not.
    const PRESENT: u64 = 1 << 63;
    const OF_FILE: u64 = 1 << 61;
    let size = sys::page_size();
    let mut words = vec![0u64; len.div_ceil(size)];
    let mut file = std::fs::File::open("/proc/self/pagemap")?;
    file.seek(SeekFrom::Start((start / size * 8) as u64))?;
    file.read_exact(bytemuck::cast_slice_mut(&mut words))?;
    let state = |word: u64| (word & PRESENT != 0).then_some(word & OF_FILE == 0);
    Ok(words.into_iter().map(state).collect())
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub fn pages(_: usize, _: usize) -> io::Result<Vec<Page>> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Finds the program by the place of its code.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn program() -> Option<Program> {
    let here = pages as fn(usize, usize) -> io::Result<Vec<Page>> as usize;
    let maps = std::fs::read_to_string("/proc/self/maps").ok()?;
    // Start and end, rights, offset, device, number and path.
    let rows = || maps.lines().filter_map(row);
    let own = rows().find(|r| (r.0..r.1).contains(&here))?.3;
    let parts = rows().filter(|r| r.3 == own && r.2.starts_with("r-"));
    Some(Program { path: own.into(), parts: parts.map(|r| (r.0, r.1 - r.0)).collect() })
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn row(line: &str) -> Option<(usize, usize, &str, &str)> {
    let mut words = line.splitn(6, ' ');
    let (start, end) = words.next()?.split_once('-')?;
    let rights = words.next()?;
    let path = words.nth(3)?.trim_start();
    let number = |text| usize::from_str_radix(text, 16).ok();
    path.starts_with('/').then_some((number(start)?, number(end)?, rights, path))
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub fn program() -> Option<Program> {
    None
}

/// Brings a part of a mapped file into the memory of the process. It waits for the disk.
///
/// # Safety
/// `p..p + len` is mapped and can be read, and starts at a multiple of the size of a page.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub unsafe fn bring(p: *mut u8, len: usize) {
    // `madvise` does this for all pages at once, but it holds the lock of the whole address space meanwhile, and each thread
    // that maps something waits for it. A fault only holds that of its mapping, and brings the pages around along.
    for at in (0..len).step_by(super::sys::page_size()) {
        // SAFETY: the page can be read. The value does not matter, so a write of another thread does no harm.
        unsafe { p.add(at).read_volatile() };
    }
}

/// Brings a part of a mapped file into the memory of the process, in one go. It waits for the disk.
///
/// # Safety
/// `p..p + len` is mapped and can be read, and starts at a multiple of the size of a page.
#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub unsafe fn bring(p: *mut u8, len: usize) {
    // The files are in memory already.
    #[cfg(target_os = "wasi")]
    let _ = (p, len);
    #[cfg(unix)]
    // SAFETY: this advice changes no memory. An error means that the pages come one by one.
    unsafe {
        libc::madvise(p.cast(), len, libc::MADV_WILLNEED);
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Memory::{PrefetchVirtualMemory, WIN32_MEMORY_RANGE_ENTRY};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        let part = WIN32_MEMORY_RANGE_ENTRY { VirtualAddress: p.cast(), NumberOfBytes: len };
        // SAFETY: the entry lives until the end of the call, and the call changes no memory. An error means the same.
        unsafe { PrefetchVirtualMemory(GetCurrentProcess(), 1, &raw const part, 0) };
    }
}

/// Gives the process pages of its own in place of those of a file, as the first write to each would. Their contents stay, also
/// when other threads write to them meanwhile.
///
/// # Safety
/// As for [`bring`], and the memory can be written.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub unsafe fn bring_own(p: *mut u8, len: usize) {
    use std::hint::black_box;
    use std::sync::atomic::{AtomicU8, Ordering::Relaxed};

    for at in (0..len).step_by(super::sys::page_size()) {
        // SAFETY: the page can be written, and one step of the processor reads the byte and writes it back. The compiler must
        // not see that nothing changes, because it would leave the write out.
        unsafe { AtomicU8::from_ptr(p.add(at)) }.fetch_or(black_box(0), Relaxed);
    }
}

/// Other systems do not tell which pages were written, so no list asks for it there.
///
/// # Safety
/// As for [`bring`].
#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub unsafe fn bring_own(p: *mut u8, len: usize) {
    // SAFETY: passed on to the caller.
    unsafe { bring(p, len) }
}

#[cfg(all(test, any(target_os = "linux", target_os = "android")))]
mod tests {
    use super::*;
    use crate::mem::sys;

    #[test]
    fn rows_of_the_table_of_mappings() {
        let line = "7f10a000-7f10c000 r-xp 00001000 08:01 1234                       /a b/app";
        assert_eq!(row(line), Some((0x7f10_a000, 0x7f10_c000, "r-xp", "/a b/app")));
        assert_eq!(row("7f10a000-7f10c000 rw-p 00000000 00:00 0 "), None);
        let program = program().unwrap();
        assert_eq!(program.path.canonicalize().unwrap(), std::env::current_exe().unwrap());
        assert!(program.parts.iter().is_sorted());
    }

    #[test]
    fn pages_come_on_request() {
        use std::os::fd::AsRawFd;

        // More than one fault of the system brings along.
        const PAGES: usize = 64;
        let (size, file) = (sys::page_size(), std::fs::File::open("/proc/self/exe").unwrap());
        // An emulator of another processor shows the table of its own process, where our addresses mean nothing.
        let own = std::hint::black_box([1u8]);
        if pages(own.as_ptr() as usize & !(size - 1), size).unwrap() != [Some(true)] {
            eprintln!("skipped: the system does not tell which pages this program has");
            return;
        }
        // SAFETY: a new mapping touches no memory that is there.
        let p = unsafe {
            let access = libc::PROT_READ | libc::PROT_WRITE;
            libc::mmap(std::ptr::null_mut(), PAGES * size, access, libc::MAP_PRIVATE, file.as_raw_fd(), 0)
        };
        assert_ne!(p, libc::MAP_FAILED);
        let p = p.cast::<u8>();
        let state = || pages(p as usize, PAGES * size).unwrap();
        assert!(state().iter().all(Option::is_none));
        // SAFETY: the parts lie in the mapping, and this thread is its only user.
        unsafe {
            bring_own(p, size);
            bring(p.add(size), size);
            assert_eq!(state()[..2], [Some(true), Some(false)]);
            assert_eq!(std::slice::from_raw_parts(p, 4), b"\x7fELF");
            libc::munmap(p.cast(), PAGES * size);
        }
    }
}
