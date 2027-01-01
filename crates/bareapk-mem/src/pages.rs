//! Memory pages of the host.

use std::fs::File;
use std::hash::{DefaultHasher, Hash, Hasher};
#[cfg(any(target_os = "linux", target_os = "android"))]
use std::sync::atomic::{AtomicBool, AtomicU64};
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

/// Gives usable pages their memory at once, which takes less time than a fault for each. Their contents stay. Returns how many
/// bytes from the start have it now. The other pages come with their first use: all of them when the system cannot do this, and
/// the rest when it has to look for free memory.
pub fn populate(start: usize, len: usize) -> usize {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        const MADV_POPULATE_WRITE: i32 = 23;
        // Linux has it since 5.14.
        static IS_MISSING: AtomicBool = AtomicBool::new(false);
        if IS_MISSING.load(Relaxed) {
            return 0;
        }
        in_steps(len, &AFTER, now, |at, size| {
            // SAFETY: the call does not change the contents of the pages.
            let done = unsafe { libc::madvise((start + at) as *mut _, size, MADV_POPULATE_WRITE) } == 0;
            IS_MISSING.fetch_or(!done, Relaxed);
            done
        })
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        let _ = (start, len);
        0
    }
}

/// The time in nanoseconds until which no page comes ahead of its use.
#[cfg(any(target_os = "linux", target_os = "android"))]
static AFTER: AtomicU64 = AtomicU64::new(0);

/// A clock that a handler of faults can read.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn now() -> u64 {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: the call fills the structure.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) };
    time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64
}

/// Calls `fill` with the place and the size of one step after the other, until one fails or is slow. Returns the bytes that are
/// done.
///
/// During a step the system holds the lock that each new mapping of the process needs. When memory is short, each page waits
/// for the disk, and so would all threads. A fault does not hold the lock, so after a slow step the pages come one by one.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn in_steps(
    len: usize,
    after: &AtomicU64,
    now: impl Fn() -> u64,
    mut fill: impl FnMut(usize, usize) -> bool,
) -> usize {
    const STEP: usize = 64 << 10;
    /// The first one is small, because it can meet a system without free memory.
    const FIRST: usize = 16 << 10;
    /// A step takes some microseconds. A thread that has to let others run in the middle of it can come here too, which only
    /// costs it the faults.
    const SLOW: u64 = 5_000_000;
    const PAUSE: u64 = 1_000_000_000;
    let (mut at, mut begin) = (0, now());
    if begin < after.load(Relaxed) {
        return 0;
    }
    while at < len {
        let size = if at == 0 { FIRST } else { STEP }.min(len - at);
        if !fill(at, size) {
            break;
        }
        at += size;
        let end = now();
        if end - begin > SLOW {
            after.store(end + PAUSE, Relaxed);
            break;
        }
        begin = end;
    }
    at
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
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    {
        let (access, flags) = (
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
        );
        // SAFETY: the system chooses a free place.
        let p = unsafe { libc::mmap(std::ptr::null_mut(), len, access, flags, -1, 0) };
        (p != libc::MAP_FAILED).then_some(p as usize)
    }
    #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
    {
        let _ = len;
        None
    }
}

/// The same with the pages of a file. Changes stay in the memory.
pub fn new_from_file(file: &File, offset: u64, len: usize) -> Option<usize> {
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    {
        use std::os::fd::AsRawFd;
        let (access, flags) = (libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_NORESERVE);
        let offset = libc::off_t::try_from(offset).ok()?;
        // SAFETY: the system chooses a free place.
        let p = unsafe { libc::mmap(std::ptr::null_mut(), len, access, flags, file.as_raw_fd(), offset) };
        (p != libc::MAP_FAILED).then_some(p as usize)
    }
    #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
    {
        let _ = (file, offset, len);
        None
    }
}

/// Moves memory from [`new_usable`] or [`new_from_file`] to another place in one step. Other threads see all of it there or a closed page.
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
    #[cfg(target_vendor = "apple")]
    // SAFETY: passed on to the caller.
    unsafe {
        unsafe extern "C" {
            static mach_task_self_: u32;
            fn mach_vm_remap(
                task: u32,
                place: *mut u64,
                size: u64,
                mask: u64,
                flags: i32,
                from: u32,
                start: u64,
                copy: u32,
                now: *mut i32,
                most: *mut i32,
                inheritance: u32,
            ) -> i32;
        }
        /// From `mach/vm_statistics.h` and `mach/vm_inherit.h`.
        const INSTEAD_OF_WHAT_IS_THERE: i32 = 0x4000;
        const COPY_FOR_A_CHILD: u32 = 1;
        let (me, mut at, mut now, mut most) = (mach_task_self_, place as u64, 0, 0);
        let result = mach_vm_remap(
            me,
            &mut at,
            len as u64,
            0,
            INSTEAD_OF_WHAT_IS_THERE,
            me,
            new as u64,
            0,
            &mut now,
            &mut most,
            COPY_FOR_A_CHILD,
        );
        if result != 0 || at != place as u64 {
            std::process::abort();
        }
        libc::munmap(new as *mut _, len);
    }
    #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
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

    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn nobody_waits_long_for_pages() {
        use std::cell::{Cell, RefCell};

        const KB: usize = 1 << 10;
        let (clock, after, steps) = (Cell::new(7), AtomicU64::new(0), RefCell::new(Vec::new()));
        let run = |len, times: &[u64]| {
            steps.borrow_mut().clear();
            in_steps(
                len,
                &after,
                || clock.get(),
                |at, size| {
                    let n = steps.borrow().len();
                    steps.borrow_mut().push((at, size));
                    clock.set(clock.get() + times[n] * 1_000_000);
                    times[n] < 1000
                },
            )
        };
        assert_eq!(run(100 * KB, &[0, 1, 1]), 100 * KB);
        assert_eq!(*steps.borrow(), [(0, 16 * KB), (16 * KB, 64 * KB), (80 * KB, 20 * KB)]);
        // The disk answers after 20 ms. The rest of the pages come with their use, and so do others for a second.
        assert_eq!(run(10_000 * KB, &[0, 20]), 80 * KB);
        assert_eq!(run(4 * KB, &[]), 0);
        clock.set(clock.get() + 1_100_000_000);
        assert_eq!(run(4 * KB, &[0]), 4 * KB);
        // What the system refuses is not done.
        assert_eq!(run(300 * KB, &[0, 1000]), 16 * KB);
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
