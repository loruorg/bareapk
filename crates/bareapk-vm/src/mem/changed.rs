//! Which pages of a privately mapped file this process has written to. Each written page is a copy, and the system knows
//! which ones it has made.
//!
//! The collector uses it for the start image: a page without a change has only references to the image itself.

use std::ops::Range;

/// The changed parts of `p..p + len` as distances from `p`, in their order. None if the system does not say it. The part
/// starts at a page, and all of it is one or more private mappings of files.
pub fn changed(p: *const u8, len: usize) -> Option<Vec<Range<usize>>> {
    if len == 0 {
        return Some(Vec::new());
    }
    system::changed(p, len)
}

/// Joins pages that follow each other.
#[cfg_attr(any(windows, target_os = "wasi"), allow(dead_code))]
fn join(page: usize, len: usize, is_changed: impl Fn(usize) -> bool) -> Vec<Range<usize>> {
    let mut parts: Vec<Range<usize>> = Vec::new();
    for i in (0..len.div_ceil(page)).filter(|i| is_changed(*i)) {
        let (from, to) = (i * page, ((i + 1) * page).min(len));
        match parts.last_mut() {
            Some(last) if last.end == from => last.end = to,
            _ => parts.push(from..to),
        }
    }
    parts
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod system {
    use std::ops::Range;
    use std::os::unix::fs::FileExt;

    pub fn changed(p: *const u8, len: usize) -> Option<Vec<Range<usize>>> {
        const PRESENT: u64 = 1 << 63;
        const SWAPPED: u64 = 1 << 62;
        /// The page belongs to a file. A copy does not.
        const OF_FILE: u64 = 1 << 61;
        let page = super::super::sys::page_size();
        let mut entries = vec![0u8; len.div_ceil(page) * 8];
        let table = std::fs::File::open("/proc/self/pagemap").ok()?;
        table.read_exact_at(&mut entries, (p.addr() / page * 8) as u64).ok()?;
        let (entries, _) = entries.as_chunks::<8>();
        let is_changed = |i: usize| {
            let e = u64::from_ne_bytes(entries[i]);
            e & SWAPPED != 0 || e & (PRESENT | OF_FILE) == PRESENT
        };
        Some(super::join(page, len, is_changed))
    }
}

#[cfg(target_vendor = "apple")]
mod system {
    use std::ops::Range;

    unsafe extern "C" {
        fn mach_vm_page_range_query(
            task: libc::mach_port_t,
            address: u64,
            size: u64,
            dispositions: u64,
            count: *mut u64,
        ) -> libc::kern_return_t;
        static mach_task_self_: libc::mach_port_t;
    }

    pub fn changed(p: *const u8, len: usize) -> Option<Vec<Range<usize>>> {
        /// From `mach/vm_page_info.h`: in memory, packed or on the disk, and of a file. A copy is not of a file.
        const PRESENT: i32 = 0x1;
        const PAGED_OUT: i32 = 0x10;
        const EXTERNAL: i32 = 0x80;
        let page = super::super::sys::page_size();
        let pages = len.div_ceil(page);
        let mut found = vec![0i32; pages];
        let mut count = pages as u64;
        // SAFETY: the list has room for `count` answers, and the call only reads facts about this process.
        let result = unsafe {
            mach_vm_page_range_query(
                mach_task_self_,
                p.addr() as u64,
                (pages * page) as u64,
                found.as_mut_ptr().addr() as u64,
                &mut count,
            )
        };
        if result != 0 || count != pages as u64 {
            return None;
        }
        let is_changed = |i: usize| found[i] & (PRESENT | PAGED_OUT) != 0 && found[i] & EXTERNAL == 0;
        Some(super::join(page, len, is_changed))
    }
}

#[cfg(windows)]
mod system {
    use std::ops::Range;

    use windows_sys::Win32::System::Memory::{
        MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READWRITE, PAGE_READWRITE, VirtualQuery,
    };

    /// A page that waits for its first write has another protection than its copy.
    pub fn changed(p: *const u8, len: usize) -> Option<Vec<Range<usize>>> {
        let mut parts: Vec<Range<usize>> = Vec::new();
        let mut at = 0;
        while at < len {
            let mut info = MEMORY_BASIC_INFORMATION::default();
            let size = size_of::<MEMORY_BASIC_INFORMATION>();
            // SAFETY: the call writes a structure of this size, and only reads facts about the address.
            if unsafe { VirtualQuery(p.wrapping_add(at).cast(), &mut info, size) } == 0 {
                return None;
            }
            let end = (info.BaseAddress.addr() + info.RegionSize - p.addr()).min(len);
            if info.Protect & (PAGE_READWRITE | PAGE_EXECUTE_READWRITE) != 0 {
                match parts.last_mut() {
                    Some(last) if last.end == at => last.end = end,
                    _ => parts.push(at..end),
                }
            }
            at = end;
        }
        Some(parts)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple", windows)))]
mod system {
    pub fn changed(_: *const u8, _: usize) -> Option<Vec<std::ops::Range<usize>>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mem::sys::PAGE;

    /// The exact pages, also after a read of all others and after a second write.
    #[test]
    fn finds_the_pages_that_were_written() {
        let path = std::env::temp_dir().join(format!("bareapk-changed-{}", std::process::id()));
        let len = PAGE * 8;
        std::fs::write(&path, vec![5u8; len]).unwrap();
        let file = std::fs::File::open(&path).unwrap();
        // SAFETY: nobody changes the file.
        let mut map = unsafe { memmap2::MmapOptions::new().len(len).map_copy(&file).unwrap() };
        let start = map.as_ptr();
        let says_it = cfg!(any(target_os = "linux", target_vendor = "apple", windows));
        let Some(none) = changed(start, len) else {
            assert!(!says_it, "this system can tell");
            return;
        };
        assert_eq!(none, []);
        assert_eq!(map.iter().map(|b| u64::from(*b)).sum::<u64>(), len as u64 * 5);
        assert_eq!(changed(start, len).unwrap(), [], "a read changes nothing");
        map[PAGE] = 1;
        map[PAGE * 3 - 1] = 2;
        map[PAGE * 7 + 9] = 3;
        map[PAGE * 7 + 9] = 4;
        let page = crate::mem::sys::page_size();
        let around = |at: usize| at / page * page..(at / page + 1) * page;
        let want = [around(PAGE), around(PAGE * 3 - 1), around(PAGE * 7 + 9)];
        assert_eq!(changed(start, len).unwrap(), want);
        map[PAGE + page] = 1;
        assert_eq!(changed(start, PAGE * 3).unwrap()[0], PAGE..PAGE + page * 2, "neighbours are one part");
        drop((map, file));
        std::fs::remove_file(&path).unwrap();
    }
}
