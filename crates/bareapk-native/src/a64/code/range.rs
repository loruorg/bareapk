//! One range of addresses for all code of a session, so that every jump in it reaches every place in it: pieces of code
//! memory first, and then code from files.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::{ARENA, release};

/// How many pieces of code memory it has. More of them lie where the system wants.
const ARENAS: usize = 8;
/// Room for code from files.
const FILES: usize = 1 << 30;
const SIZE: usize = ARENAS * ARENA + FILES;
/// Files begin at multiples of this, which is what every system needs.
const UNIT: usize = 1 << 16;

pub struct CodeRange {
    base: *mut u8,
    arenas: AtomicUsize,
    /// Bytes of the part for files that are taken.
    files: AtomicUsize,
}

// SAFETY: the pointer names addresses, and each part of them is given away once.
unsafe impl Send for CodeRange {}
// SAFETY: as above.
unsafe impl Sync for CodeRange {}

impl CodeRange {
    /// Reserves addresses. No memory is used before a part is opened.
    pub fn new() -> Option<CodeRange> {
        Some(CodeRange { base: reserve()?, arenas: AtomicUsize::new(0), files: AtomicUsize::new(0) })
    }

    /// One more piece of code memory, open.
    pub fn arena(&self) -> Option<*mut u8> {
        let k = self.arenas.fetch_add(1, Ordering::Relaxed);
        if k >= ARENAS {
            return None;
        }
        let p = self.base.wrapping_add(k * ARENA);
        open(p, ARENA).then_some(p)
    }

    /// True for the start of one of its pieces.
    pub fn contains(&self, p: *mut u8) -> bool {
        p.addr().wrapping_sub(self.base.addr()) < SIZE
    }

    /// Addresses for `len` bytes of a file, which are not open yet.
    pub fn file(&self, len: usize) -> Option<*mut u8> {
        let len = len.next_multiple_of(UNIT);
        let start = self.files.fetch_add(len, Ordering::Relaxed);
        (start + len <= FILES).then(|| self.base.wrapping_add(ARENAS * ARENA + start))
    }
}

#[cfg(target_os = "linux")]
impl CodeRange {
    /// Takes all files out of the range, so that others can have their addresses. False when the system refuses that. Nobody
    /// may use the code of a file any more.
    pub fn empty_files(&self) -> bool {
        let used = self.files.load(Ordering::Relaxed).min(FILES);
        let (protection, extra) = START;
        let how = libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_FIXED | extra;
        let start = self.base.wrapping_add(ARENAS * ARENA);
        // SAFETY: the addresses belong to the range, and nobody uses what is there.
        let p = unsafe { libc::mmap(start.cast(), used.max(UNIT), protection, how, -1, 0) };
        let is_empty = p != libc::MAP_FAILED;
        if is_empty {
            self.files.store(0, Ordering::Relaxed);
        }
        is_empty
    }
}

impl Drop for CodeRange {
    fn drop(&mut self) {
        // SAFETY: the range is one mapping, and the code that it belongs to is gone. Files in it were mapped over it.
        unsafe { release(self.base, SIZE) };
    }
}

/// Lets code be written to a part of the range, and run there.
pub fn open(p: *mut u8, len: usize) -> bool {
    let is_open = open_pages(p, len);
    if is_open {
        bareapk_mem::name_range(p.cast(), len, "machine code of app libraries");
    }
    is_open
}

/// macOS opens only memory that was made for code from the start.
#[cfg(target_vendor = "apple")]
const START: (i32, i32) = (libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC, libc::MAP_JIT);
#[cfg(all(unix, not(target_vendor = "apple")))]
const START: (i32, i32) = (libc::PROT_NONE, libc::MAP_NORESERVE);

#[cfg(unix)]
fn reserve() -> Option<*mut u8> {
    let (protection, extra) = START;
    let how = libc::MAP_PRIVATE | libc::MAP_ANON | extra;
    // SAFETY: a new mapping changes nothing that exists.
    let p = unsafe { libc::mmap(std::ptr::null_mut(), SIZE, protection, how, -1, 0) };
    (p != libc::MAP_FAILED).then_some(p.cast())
}

#[cfg(unix)]
fn open_pages(p: *mut u8, len: usize) -> bool {
    let all = libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC;
    // SAFETY: the part belongs to the range, and nobody uses it yet.
    cfg!(target_vendor = "apple") || unsafe { libc::mprotect(p.cast(), len, all) } == 0
}

#[cfg(windows)]
fn reserve() -> Option<*mut u8> {
    use windows_sys::Win32::System::Memory::{MEM_RESERVE, PAGE_NOACCESS, VirtualAlloc};
    // SAFETY: a reservation changes nothing that exists.
    let p = unsafe { VirtualAlloc(std::ptr::null(), SIZE, MEM_RESERVE, PAGE_NOACCESS) };
    (!p.is_null()).then_some(p.cast())
}

#[cfg(windows)]
fn open_pages(p: *mut u8, len: usize) -> bool {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, PAGE_EXECUTE_READWRITE, VirtualAlloc};
    // SAFETY: the part belongs to the range, and nobody uses it yet.
    !unsafe { VirtualAlloc(p.cast(), len, MEM_COMMIT, PAGE_EXECUTE_READWRITE) }.is_null()
}
