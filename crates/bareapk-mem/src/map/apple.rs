use std::ffi::{c_int, c_void};

use super::Mapping;

/// `vm_region_submap_info_64` of `mach/vm_region.h`, which has an alignment of 4.
#[repr(C, packed(4))]
#[derive(Clone, Copy, Default)]
struct Info {
    protection: c_int,
    max_protection: c_int,
    inheritance: u32,
    offset: u64,
    user_tag: u32,
    pages_resident: u32,
    pages_shared_now_private: u32,
    pages_swapped_out: u32,
    pages_dirtied: u32,
    ref_count: u32,
    shadow_depth: u16,
    external_pager: u8,
    share_mode: u8,
    is_submap: c_int,
    behavior: c_int,
    object_id: u32,
    user_wired_count: u16,
    pages_reusable: u32,
    object_id_full: u64,
}

const VM_PROT_EXECUTE: c_int = 4;

/// What `mach/vm_statistics.h` numbers, for memory without a file.
fn kind(tag: u32) -> Option<&'static str> {
    Some(match tag {
        1..=13 => "allocator of the system",
        30 => "stacks of threads",
        33..=35 | 60 | 61 | 73 | 74 | 82 | 83 => "libraries of the system, data",
        88 => "pictures for the screen",
        GRAPHICS => "graphics card",
        _ => return None,
    })
}

/// Buffers and pictures of the graphics card that have addresses here.
const GRAPHICS: u32 = 100;

/// `TASK_VM_INFO` of `mach/task_info.h` as numbers of 64 bits. The system fills the counters by purpose only together, and these are all
/// of them.
const VM_INFO: u32 = 22;
const VM_INFO_LEN: usize = 42;
/// What the process has of graphics, and how much of that the system has packed.
const OF_GRAPHICS: [usize; 2] = [34, 35];

unsafe extern "C" {
    static mach_task_self_: u32;
    fn mach_vm_region_recurse(
        task: u32,
        address: *mut u64,
        size: *mut u64,
        depth: *mut u32,
        info: *mut Info,
        count: *mut u32,
    ) -> c_int;
    fn task_info(task: u32, flavor: u32, info: *mut u32, count: *mut u32) -> c_int;
    fn proc_regionfilename(pid: c_int, address: u64, buffer: *mut c_void, size: u32) -> c_int;
}

pub fn mappings() -> Vec<Mapping> {
    let page = crate::pages::page_size() as u64;
    let (mut out, mut at, mut depth, mut graphics) = (Vec::new(), 0u64, 0u32, 0);
    loop {
        let (mut size, mut info) = (0u64, Info::default());
        let mut count = (size_of::<Info>() / 4) as u32;
        // SAFETY: all pointers lead to local variables, and `count` is the size of `info` in words.
        let result = unsafe {
            mach_vm_region_recurse(mach_task_self_, &mut at, &mut size, &mut depth, &mut info, &mut count)
        };
        if result != 0 || size == 0 {
            out.extend(without_addresses(graphics));
            return out;
        }
        if info.is_submap != 0 {
            depth += 1;
            continue;
        }
        let mut path = [0u8; 1024];
        // SAFETY: the buffer has the size that the call gets.
        let length = unsafe {
            proc_regionfilename(std::process::id() as c_int, at, path.as_mut_ptr().cast(), path.len() as u32)
        };
        let file = match (usize::try_from(length).unwrap_or(0), kind(info.user_tag)) {
            (0, Some(kind)) => kind.to_owned(),
            (n, _) => String::from_utf8_lossy(&path[..n.min(path.len())]).into_owned(),
        };
        // The system packs pages that nobody uses. They still belong to the process.
        let dirty = (u64::from(info.pages_dirtied) + u64::from(info.pages_swapped_out)) * page;
        if info.user_tag == GRAPHICS {
            graphics += dirty;
        }
        out.push(Mapping {
            start: at as usize,
            size: size as usize,
            file,
            code: info.protection & VM_PROT_EXECUTE != 0,
            resident: u64::from(info.pages_resident) * page,
            dirty,
            // The system has no such limit.
            promised: 0,
        });
        at += size;
    }
}

/// Memory of the graphics card that belongs to this process and that only the card sees: private pictures, and what the driver keeps
/// for itself. `mapped` is the part of the graphics that has addresses.
fn without_addresses(mapped: u64) -> Option<Mapping> {
    let mut words = [0u32; VM_INFO_LEN * 2];
    let mut count = words.len() as u32;
    // SAFETY: `count` is the length of the list, and the system writes no more than that.
    let result = unsafe { task_info(mach_task_self_, VM_INFO, words.as_mut_ptr(), &mut count) };
    let number = |at: usize| u64::from(words[at * 2]) | u64::from(words[at * 2 + 1]) << 32;
    let all: u64 = OF_GRAPHICS.into_iter().map(number).sum();
    let rest = all.checked_sub(mapped).filter(|rest| result == 0 && *rest > 0)?;
    let file = "graphics card, without addresses".to_owned();
    Some(Mapping { file, resident: rest, dirty: rest, ..Mapping::default() })
}

/// Start and length of the pages next to each other that a process has for itself.
pub fn changed_pages(start: usize, len: usize) -> Option<Vec<(usize, usize)>> {
    /// `MINCORE_INCORE`, and `MINCORE_PAGED_OUT` for a page that the system has packed.
    const THERE: i8 = 0x1 | 0x20;
    let page = crate::pages::page_size();
    let mut entries = vec![0i8; len / page];
    // SAFETY: the list has an entry for each page of the range.
    let done = unsafe { libc::mincore(start as *const _, len, entries.as_mut_ptr()) };
    // `MINCORE_ANONYMOUS` is the sign. Each page without a file has it, also one that nobody has touched, and so has the own copy of a
    // page of a file. A page of a file that nobody has changed is there without it.
    let is_own = |entry: &i8| *entry < 0 && entry & THERE != 0;
    (done == 0).then(|| super::runs(start, page, entries.iter().map(is_own)))
}

/// Start and length of the private memory in a range that can be read and written, without code.
pub fn writable_parts(start: usize, len: usize) -> Vec<(usize, usize)> {
    const READ_AND_WRITE: c_int = 3;
    /// `SM_SHARED`, `SM_TRUESHARED` and `SM_SHARED_ALIASED`.
    const SHARED: [u8; 3] = [4, 5, 7];
    let mut out = Vec::new();
    let mut at = start;
    while let Some((low, size, info)) = region(at as u64) {
        let (low, high) = ((low as usize).max(start), (low as usize).saturating_add(size as usize));
        if low >= start + len {
            break;
        }
        if info.protection == READ_AND_WRITE && !SHARED.contains(&info.share_mode) {
            out.push((low, high.min(start + len) - low));
        }
        at = high;
    }
    out
}

/// The first mapping at an address or behind it: start, size and what the system knows about it.
fn region(address: u64) -> Option<(u64, u64, Info)> {
    let (mut at, mut depth) = (address, 0u32);
    loop {
        let (mut size, mut info) = (0u64, Info::default());
        let mut count = (size_of::<Info>() / 4) as u32;
        // SAFETY: all pointers lead to local variables, and `count` is the size of `info` in words.
        let result = unsafe {
            mach_vm_region_recurse(mach_task_self_, &mut at, &mut size, &mut depth, &mut info, &mut count)
        };
        if result != 0 || size == 0 {
            return None;
        }
        if info.is_submap == 0 {
            return Some((at, size, info));
        }
        depth += 1;
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::os::fd::AsRawFd;

    use super::*;

    /// Maps memory for the time of the test program.
    fn map(len: usize, flags: c_int, file: c_int) -> *mut u8 {
        // SAFETY: new memory at a place that the system chooses.
        let at = unsafe { libc::mmap(std::ptr::null_mut(), len, 3, libc::MAP_PRIVATE | flags, file, 0) };
        assert_ne!(at, libc::MAP_FAILED);
        at.cast()
    }

    #[test]
    fn only_pages_of_the_process_itself_count() {
        let page = crate::pages::page_size();
        let at = map(8 * page, libc::MAP_ANON, -1);
        assert_eq!(changed_pages(at as usize, 8 * page), Some(vec![]));
        // SAFETY: the memory is that of this test.
        unsafe { at.add(2 * page).write_bytes(7, 3 * page) };
        assert_eq!(changed_pages(at as usize, 8 * page), Some(vec![(at as usize + 2 * page, 3 * page)]));

        let path = std::env::temp_dir().join(format!("bareapk-own-pages-{}", std::process::id()));
        let mut file = std::fs::File::create_new(&path).unwrap();
        file.write_all(&vec![5; 4 * page]).unwrap();
        let file = std::fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let at = map(4 * page, 0, file.as_raw_fd());
        // SAFETY: as above, and the file has these pages.
        unsafe {
            (0..4).for_each(|i| assert_eq!(at.add(i * page).read_volatile(), 5));
            at.add(page).write_volatile(6);
        }
        assert_eq!(changed_pages(at as usize, 4 * page), Some(vec![(at as usize + page, page)]));
    }
}
