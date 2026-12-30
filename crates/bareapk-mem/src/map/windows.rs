use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_FREE, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE, PAGE_EXECUTE_READ,
    PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_WRITECOPY, VirtualQuery,
};
use windows_sys::Win32::System::ProcessStatus::{
    K32GetMappedFileNameW, K32QueryWorkingSetEx, PSAPI_WORKING_SET_EX_INFORMATION,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use super::Mapping;

const VALID: usize = 1;
const SHARED: usize = 1 << 15;

pub fn mappings() -> Vec<Mapping> {
    let (mut out, mut at) = (Vec::new(), 0usize);
    loop {
        // SAFETY: zeros are valid for the structure, and the call fills it.
        let (found, info) = unsafe {
            let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            (VirtualQuery(at as *const _, &mut info, size_of_val(&info)), info)
        };
        if found == 0 {
            return out;
        }
        let start = info.BaseAddress as usize;
        if info.State != MEM_FREE {
            let code = PAGE_EXECUTE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY;
            let (resident, dirty) =
                if info.State == MEM_COMMIT { count(start, info.RegionSize) } else { (0, 0) };
            let file = if info.Type == MEM_PRIVATE { String::new() } else { file_at(start) };
            let code = info.Protect & code != 0;
            // A view that copies on write needs room for a copy of each page.
            let copies = info.Protect & (PAGE_WRITECOPY | PAGE_EXECUTE_WRITECOPY) != 0;
            let is_own = info.State == MEM_COMMIT && (info.Type == MEM_PRIVATE || copies);
            let promised = if is_own { info.RegionSize as u64 } else { 0 };
            out.push(Mapping { start, size: info.RegionSize, file, code, resident, dirty, promised });
        }
        let Some(next) = start.checked_add(info.RegionSize) else { return out };
        at = next;
    }
}

/// Bytes that are in memory, and those that no other process has.
fn count(start: usize, size: usize) -> (u64, u64) {
    const BATCH: usize = 1024;
    let page = crate::pages::page_size();
    let (mut resident, mut own) = (0, 0);
    let mut pages: Vec<PSAPI_WORKING_SET_EX_INFORMATION> = Vec::with_capacity(BATCH);
    for first in (start..start + size).step_by(BATCH * page) {
        pages.clear();
        for at in (first..(first + BATCH * page).min(start + size)).step_by(page) {
            // SAFETY: zeros are valid for the structure.
            let mut entry: PSAPI_WORKING_SET_EX_INFORMATION = unsafe { std::mem::zeroed() };
            entry.VirtualAddress = at as *mut _;
            pages.push(entry);
        }
        let bytes = size_of_val(&pages[..]) as u32;
        // SAFETY: the call fills `bytes` bytes of the list.
        if unsafe { K32QueryWorkingSetEx(GetCurrentProcess(), pages.as_mut_ptr().cast(), bytes) } == 0 {
            continue;
        }
        for entry in &pages {
            // SAFETY: each bit pattern is valid as a number.
            let flags = unsafe { entry.VirtualAttributes.Flags };
            if flags & VALID != 0 {
                resident += page as u64;
                own += if flags & SHARED == 0 { page as u64 } else { 0 };
            }
        }
    }
    (resident, own)
}

/// The file behind an address, as the system names it.
fn file_at(address: usize) -> String {
    let mut path = [0u16; 1024];
    // SAFETY: the buffer has the length that the call gets.
    let length = unsafe {
        K32GetMappedFileNameW(GetCurrentProcess(), address as *const _, path.as_mut_ptr(), path.len() as u32)
    };
    if length == 0 { "shared memory".to_owned() } else { String::from_utf16_lossy(&path[..length as usize]) }
}

/// The system does not say it for pages that it has taken out of the working set.
pub fn changed_pages(_: usize, _: usize) -> Option<Vec<(usize, usize)>> {
    None
}

/// Nobody asks for it here, because [`changed_pages`] has no answer.
pub fn writable_parts(_: usize, _: usize) -> Vec<(usize, usize)> {
    Vec::new()
}
