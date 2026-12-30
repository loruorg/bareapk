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
/// Kinds of memory that `mach/vm_statistics.h` numbers.
const STACK: u32 = 30;
const MALLOC: std::ops::RangeInclusive<u32> = 1..=11;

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
    fn proc_regionfilename(pid: c_int, address: u64, buffer: *mut c_void, size: u32) -> c_int;
}

pub fn mappings() -> Vec<Mapping> {
    let page = crate::pages::page_size() as u64;
    let (mut out, mut at, mut depth) = (Vec::new(), 0u64, 0u32);
    loop {
        let (mut size, mut info) = (0u64, Info::default());
        let mut count = (size_of::<Info>() / 4) as u32;
        // SAFETY: all pointers lead to local variables, and `count` is the size of `info` in words.
        let result = unsafe {
            mach_vm_region_recurse(mach_task_self_, &mut at, &mut size, &mut depth, &mut info, &mut count)
        };
        if result != 0 || size == 0 {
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
        let file = match (usize::try_from(length).unwrap_or(0), info.user_tag) {
            (0, STACK) => "stacks of threads".to_owned(),
            (0, tag) if MALLOC.contains(&tag) => "allocator of the system".to_owned(),
            (n, _) => String::from_utf8_lossy(&path[..n.min(path.len())]).into_owned(),
        };
        out.push(Mapping {
            start: at as usize,
            size: size as usize,
            file,
            code: info.protection & VM_PROT_EXECUTE != 0,
            resident: u64::from(info.pages_resident) * page,
            dirty: u64::from(info.pages_dirtied) * page,
            // The system has no such limit.
            promised: 0,
        });
        at += size;
    }
}

/// Start and length of the pages next to each other that a process has for itself.
pub fn changed_pages(start: usize, len: usize) -> Option<Vec<(usize, usize)>> {
    let page = crate::pages::page_size();
    let mut entries = vec![0i8; len / page];
    // SAFETY: the list has an entry for each page of the range.
    let done = unsafe { libc::mincore(start as *const _, len, entries.as_mut_ptr()) };
    // A page that was never touched has no marks. One that the system has packed has another mark than one in memory.
    (done == 0).then(|| super::runs(start, page, entries.iter().map(|entry| *entry != 0)))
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
