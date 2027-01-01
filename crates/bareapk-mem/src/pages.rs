//! Memory pages of the host.

use std::hash::{DefaultHasher, Hash, Hasher};
#[cfg(any(target_os = "linux", target_os = "android"))]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// The page size of the host, at least that of the processor.
pub fn page_size() -> usize {
    static SIZE: AtomicUsize = AtomicUsize::new(0);
    let known = SIZE.load(Relaxed);
    if known != 0 {
        return known;
    }
    #[cfg(unix)]
    // SAFETY: the call only reads a number.
    let size = usize::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).unwrap_or(4096);
    #[cfg(windows)]
    // SAFETY: the call fills the structure.
    let size = unsafe {
        let mut info = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetSystemInfo(&mut info);
        info.dwPageSize as usize
    };
    SIZE.store(size, Relaxed);
    size
}

/// Reserves addresses that nobody can read or write yet.
pub fn reserve(len: usize) -> Option<*mut u8> {
    #[cfg(unix)]
    {
        let flags = libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_NORESERVE;
        // SAFETY: a new mapping at an address that the system chooses touches no existing memory.
        let p = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_NONE, flags, -1, 0) };
        if p == libc::MAP_FAILED {
            return None;
        }
        // The first objects come before `main`, so this cannot wait for `prepare_process`. A page of 2 MB for a few of them would
        // stay for the whole life of the process.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        // SAFETY: the range is new. A kernel without such pages refuses the call, which is harmless.
        unsafe {
            libc::madvise(p, len, libc::MADV_NOHUGEPAGE);
        }
        Some(p.cast())
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Memory::{MEM_RESERVE, PAGE_NOACCESS, VirtualAlloc};
        // SAFETY: a new reservation at an address that the system chooses touches no existing memory.
        let p = unsafe { VirtualAlloc(std::ptr::null(), len, MEM_RESERVE, PAGE_NOACCESS) };
        (!p.is_null()).then_some(p.cast())
    }
}

/// Makes reserved pages usable. They contain zeros, and cost nothing until they are touched.
///
/// # Safety
/// `p..p + len` are whole pages of one reservation of the caller.
#[must_use]
pub unsafe fn commit(p: *mut u8, len: usize) -> bool {
    #[cfg(unix)]
    // SAFETY: the caller owns the range.
    return unsafe { libc::mprotect(p.cast(), len, libc::PROT_READ | libc::PROT_WRITE) } == 0;
    #[cfg(windows)]
    // SAFETY: the caller owns the range.
    unsafe {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, PAGE_READWRITE, VirtualAlloc};
        !VirtualAlloc(p.cast(), len, MEM_COMMIT, PAGE_READWRITE).is_null()
    }
}

/// Gives usable pages their memory at once, which takes less time than a fault for each. Their contents stay. False when the
/// system cannot do it, and then each page comes with its first use.
pub fn populate(start: usize, len: usize) -> bool {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        const MADV_POPULATE_WRITE: i32 = 23;
        // Linux has it since 5.14.
        static IS_MISSING: AtomicBool = AtomicBool::new(false);
        if IS_MISSING.load(Relaxed) {
            return false;
        }
        // SAFETY: the call does not change the contents of the pages.
        let done = unsafe { libc::madvise(start as *mut _, len, MADV_POPULATE_WRITE) } == 0;
        if !done {
            IS_MISSING.store(true, Relaxed);
        }
        done
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        let _ = (start, len);
        false
    }
}

/// Gives memory of which nobody has written anything yet its pages at once, for somebody who writes to all of it. That takes less
/// time than a fault for each page. Nothing happens when its beginning is in use, or when the same place came here lately.
pub fn populate_new(bytes: &mut [u8]) {
    let (start, page) = (bytes.as_ptr() as usize, page_size());
    let from = (start.next_multiple_of(page) - start).min(bytes.len());
    let len = (bytes.len() - from) / page * page;
    if len > page && bytes[from..from + 16] == [0; 16] && is_other_place(start + from) {
        populate(start + from, len);
    }
}

/// False if one of the last questions was about the same place. A picture can begin with zeros in each frame, and threads that
/// ask for pages that are there wait for each other. When new memory has the place of old memory, its pages come with their
/// first use.
fn is_other_place(start: usize) -> bool {
    const SLOTS: usize = 128;
    static LAST: [[AtomicUsize; 4]; SLOTS] = [const { [const { AtomicUsize::new(0) }; 4] }; SLOTS];
    let mut hasher = DefaultHasher::new();
    start.hash(&mut hasher);
    let slot = &LAST[hasher.finish() as usize % SLOTS];
    if slot.iter().any(|s| s.load(Relaxed) == start) {
        return false;
    }
    // The first is the newest. When two threads do this at once, a place gets lost and somebody asks once more for it.
    let mut moved = start;
    for place in slot {
        moved = place.swap(moved, Relaxed);
    }
    true
}

/// New private memory that can be used, for [`move_to`]. None when the system has none, or cannot move it.
pub fn new_usable(len: usize) -> Option<usize> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let (access, flags) = (
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
        );
        // SAFETY: the system chooses a free place.
        let p = unsafe { libc::mmap(std::ptr::null_mut(), len, access, flags, -1, 0) };
        (p != libc::MAP_FAILED).then_some(p as usize)
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        let _ = len;
        None
    }
}

/// Moves memory from [`new_usable`] to another place in one step. Other threads see all of it there or a closed page.
///
/// # Safety
/// `len` is that of the new memory. The other place has as many whole private pages, and nobody needs their contents.
pub unsafe fn move_to(new: usize, len: usize, place: usize) {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    // SAFETY: passed on to the caller.
    unsafe {
        let flags = libc::MREMAP_MAYMOVE | libc::MREMAP_FIXED;
        if libc::mremap(new as *mut _, len, len, flags, place as *mut libc::c_void) != libc::MAP_FAILED {
            return;
        }
        // Too many mappings. A copy has a moment in which others can see zeros, but without it the memory is lost.
        if libc::mprotect(place as *mut _, len, libc::PROT_READ | libc::PROT_WRITE) != 0 {
            std::process::abort();
        }
        std::ptr::copy_nonoverlapping(new as *const u8, place as *mut u8, len);
        libc::munmap(new as *mut _, len);
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let _ = (new, len, place);
}

/// Whether [`discard`] ends the use of pages, and [`commit`] has to come before the next one. Windows has a limit for the
/// memory that all processes together may have, and counts pages that nobody has touched.
pub const COMMIT_ON_USE: bool = cfg!(windows);

/// Gives the contents of usable private pages back to the system. They contain zeros afterwards.
///
/// # Safety
/// `p..p + len` are whole pages of the host in one reservation, and nobody uses them.
pub unsafe fn discard(p: *mut u8, len: usize) {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    // SAFETY: the caller owns the range. Private anonymous memory reads as zero afterwards.
    let ok = unsafe { libc::madvise(p.cast(), len, libc::MADV_DONTNEED) } == 0;
    #[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
    // SAFETY: the caller owns the range, and a new mapping in its place contains zeros.
    let ok = unsafe {
        let flags = libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_FIXED | libc::MAP_NORESERVE;
        libc::mmap(p.cast(), len, libc::PROT_READ | libc::PROT_WRITE, flags, -1, 0) != libc::MAP_FAILED
    };
    #[cfg(windows)]
    // SAFETY: the caller owns the range. Pages that are committed again contain zeros.
    let ok = unsafe {
        use windows_sys::Win32::System::Memory::{MEM_DECOMMIT, VirtualFree};
        VirtualFree(p.cast(), len, MEM_DECOMMIT) != 0 && (COMMIT_ON_USE || commit(p, len))
    };
    if !ok {
        // SAFETY: the pages are still usable, because the call above changed nothing.
        unsafe { std::ptr::write_bytes(p, 0, len) };
    }
}

/// Makes bytes zero that belong to the caller. Whole pages between them take no memory until somebody writes to them.
pub fn empty(bytes: &mut [u8]) {
    let (start, page) = (bytes.as_ptr() as usize, page_size());
    let from = (start.next_multiple_of(page) - start).min(bytes.len());
    let len = (bytes.len() - from) / page * page;
    bytes[..from].fill(0);
    bytes[from + len..].fill(0);
    let pages = &mut bytes[from..from + len];
    #[cfg(any(target_os = "linux", target_os = "android"))]
    // SAFETY: the pages are whole and borrowed, and an allocator has its memory from private mappings.
    unsafe {
        discard(pages.as_mut_ptr(), len);
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    pages.fill(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn nothing_reserved_gets_large_pages() {
        const LEN: usize = 8 << 20;
        let p = reserve(LEN).unwrap();
        // SAFETY: the range is new. A part of it that can be used is a mapping of its own.
        assert!(unsafe { commit(p.add(LEN / 2), LEN / 4) });
        let all = std::fs::read_to_string("/proc/self/smaps").unwrap();
        let of = |address: usize| {
            let from = all.find(&format!("{address:x}-")).expect("the mapping is in the list");
            all[from..].lines().find_map(|line| line.strip_prefix("VmFlags:")).expect("it has flags")
        };
        // `nh` is the advice. Kernels without large pages do not know it.
        if std::path::Path::new("/sys/kernel/mm/transparent_hugepage").exists() {
            let flags = of(p as usize + LEN / 2);
            assert!(flags.split(' ').any(|flag| flag == "nh"), "{flags}");
        }
        // SAFETY: nobody else knows the range.
        unsafe { libc::munmap(p.cast(), LEN) };
    }

    #[test]
    fn a_place_is_new_once() {
        // Three pictures of 40 parts, as a game with a surface of three buffers has them.
        for (start, size) in [(0x1000_0000, 0x2_8000), (0x2000_0000, 0x4_0000), (0x3000_0000, 0x1_a000)] {
            let places = || (0..120).map(|n| start + n * size);
            let asked = || places().filter(|p| is_other_place(*p)).count();
            assert_eq!(asked(), 120);
            // A slot that is full forgets its oldest place.
            assert!(asked() < 12);
        }
    }

    #[test]
    fn contents_stay_or_become_zero() {
        let mut bytes = vec![0u8; 100_000];
        populate_new(&mut bytes);
        assert!(bytes.iter().all(|b| *b == 0));
        bytes.fill(7);
        populate_new(&mut bytes);
        assert!(bytes.iter().all(|b| *b == 7));
        bytes[..20_000].fill(0);
        populate_new(&mut bytes);
        assert_eq!(bytes.iter().filter(|b| **b == 7).count(), 80_000);
        empty(&mut bytes[10..90_000]);
        assert!(bytes[..90_000].iter().all(|b| *b == 0) && bytes[90_000..].iter().all(|b| *b == 7));
        for short in [&mut bytes[..0], &mut [1u8; 3]] {
            populate_new(short);
            empty(short);
            assert!(short.iter().all(|b| *b == 0));
        }
    }
}
