//! Who can use which pages, and which of them are in memory.

use std::fs::File;
use std::sync::Arc;

use crate::map;
use crate::pages::page_size;

/// The parts of a list, in order, that lie in a range.
pub(super) fn within(list: &[(usize, usize)], (start, len): (usize, usize)) -> &[(usize, usize)] {
    let first = list.partition_point(|(at, _)| *at < start);
    let end = list.partition_point(|(at, _)| *at < start + len);
    &list[first..end.max(first)]
}

/// The places between pages that lie in a part, in order. All are start and length.
pub(super) fn gaps((start, len): (usize, usize), pages: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut from = start;
    let mut out = Vec::with_capacity(pages.len() + 1);
    for &(at, size) in pages.iter().chain(&[(start + len, 0)]) {
        if at > from {
            out.push((from, at - from));
        }
        from = at + size;
    }
    out
}

/// Takes pages that are as in their file out of the memory of this process. A later use brings them back.
///
/// # Safety
/// Each part has whole pages of private memory, and nobody writes to them until this returns, also not the system.
pub unsafe fn release_unchanged(parts: &[(usize, usize)]) {
    // No other system drops a page here, and Windows would read all of them to tell which ones have changed. Some parts have
    // no right for that.
    if !cfg!(any(target_os = "linux", target_os = "android")) {
        return;
    }
    let mut own: Vec<(usize, usize)> = Vec::new();
    let mut last = 0;
    let is_listed = map::own_pages(parts, |part, at| {
        let is_same = std::mem::replace(&mut last, part) == part;
        match own.last_mut() {
            // A part can start where another one ends.
            Some((start, len)) if is_same && *start + *len == at => *len += page_size(),
            _ => own.push((at, page_size())),
        }
    });
    if is_listed.is_none() {
        return;
    }
    own.sort_unstable();
    for part in parts {
        for (start, len) in gaps(*part, within(&own, *part)) {
            forget_pages(start, len, true);
        }
    }
}

/// Whether a changed page of a file becomes that of the file again with a word to the system. Elsewhere the file has to be mapped
/// anew.
pub(super) const DROPS_CHANGES: bool = cfg!(any(target_os = "linux", target_os = "android"));

/// Drops pages that are as in their file, or that have only zeros if they have none.
pub(super) fn forget_pages(start: usize, len: usize, is_mapped: bool) {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let _ = is_mapped;
        // SAFETY: the system brings the pages back in the same way.
        unsafe { libc::madvise(start as *mut _, len, libc::MADV_DONTNEED) };
    }
    // Pages of a file that nobody has changed do not count for this process here.
    #[cfg(target_vendor = "apple")]
    if !is_mapped {
        let flags = libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_FIXED | libc::MAP_NORESERVE;
        // SAFETY: the pages have only zeros, and so has the new mapping. When the system refuses, they stay.
        unsafe { libc::mmap(start as *mut _, len, libc::PROT_READ, flags, -1, 0) };
    }
    #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
    let _ = (start, len, is_mapped);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Access {
    Nothing,
    Read,
    Write,
}

/// Opens closed pages. When the system refuses that, the memory of the program is lost, and it cannot go on.
pub(super) fn make_usable(start: usize, len: usize) {
    if !protect(start, len, Access::Write) {
        std::process::abort();
    }
}

pub(super) fn protect(start: usize, len: usize, access: Access) -> bool {
    #[cfg(unix)]
    {
        let how = match access {
            Access::Nothing => libc::PROT_NONE,
            Access::Read => libc::PROT_READ,
            Access::Write => libc::PROT_READ | libc::PROT_WRITE,
        };
        // SAFETY: the range belongs to a part, whose owner has given it to `Cold::close`.
        unsafe { libc::mprotect(start as *mut _, len, how) == 0 }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
        // A part can go over several reservations, and no call may do that.
        let (mut at, end) = (start, start + len);
        while at < end {
            // SAFETY: zeros are valid for the structure, and the call fills it.
            let (found, info) = unsafe {
                let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
                (VirtualQuery(at as *const _, &mut info, size_of_val(&info)), info)
            };
            let to = (info.BaseAddress as usize + info.RegionSize).min(end);
            // SAFETY: as above.
            if found == 0 || to <= at || !unsafe { protect_region(at, to - at, access) } {
                return false;
            }
            at = to;
        }
        true
    }
}

/// The same for pages of one reservation. Those that are committed again contain zeros.
///
/// # Safety
/// As for [`Cold::close`](super::Cold::close).
#[cfg(windows)]
unsafe fn protect_region(start: usize, len: usize, access: Access) -> bool {
    use windows_sys::Win32::System::Memory::*;
    let (p, mut old) = (start as *mut std::ffi::c_void, 0);
    // SAFETY: passed on to the caller.
    unsafe {
        match access {
            Access::Nothing => VirtualFree(p, len, MEM_DECOMMIT) != 0,
            Access::Read => VirtualProtect(p, len, PAGE_READONLY, &mut old) != 0,
            Access::Write => {
                !VirtualAlloc(p, len, MEM_COMMIT, PAGE_READWRITE).is_null()
                    && VirtualProtect(p, len, PAGE_READWRITE, &mut old) != 0
            }
        }
    }
}

/// Drops the pages of a piece, or of some without a file that lie next to each other, and lets nobody use them. `source` is the
/// file of the piece and the place in it.
///
/// # Safety
/// These are whole private pages whose contents nobody needs.
pub(super) unsafe fn shut(start: usize, len: usize, is_mapped: bool, source: Option<&(Arc<File>, u64)>) {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let flags = libc::MAP_PRIVATE | libc::MAP_FIXED | libc::MAP_NORESERVE;
        let from = match source {
            // A new mapping joins its neighbours. Otherwise each piece that came back once would stay a mapping of its own.
            None if !is_mapped => Some((flags | libc::MAP_ANON, -1, 0)),
            Some((file, offset)) if !DROPS_CHANGES => {
                libc::off_t::try_from(*offset).ok().map(|offset| (flags, file.as_raw_fd(), offset))
            }
            _ => None,
        };
        let is_new = from.is_some_and(|(flags, file, offset)| {
            // SAFETY: the caller gives the range away.
            let p = unsafe { libc::mmap(start as *mut _, len, libc::PROT_NONE, flags, file, offset) };
            p != libc::MAP_FAILED
        });
        if is_new {
            return;
        }
    }
    let _ = (is_mapped, source);
    // If the system refuses, the pages can still be read, and wrong reads are not noticed. Nobody makes them.
    protect(start, len, Access::Nothing);
    forget_pages(start, len, true);
}

#[cfg(all(test, not(any(target_os = "linux", target_os = "android"))))]
mod tests {
    use super::*;

    #[test]
    fn pages_that_stay_are_not_read() {
        // SAFETY: nobody can write to the first pages of a process, or read them.
        unsafe { release_unchanged(&[(page_size(), page_size())]) };
    }
}
