use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_FREE, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE, PAGE_EXECUTE_READ,
    PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_READWRITE, PAGE_WRITECOPY, VirtualQuery,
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

/// Bytes of a range that are in memory and that no other process has.
pub fn own_bytes(start: usize, len: usize) -> u64 {
    let (mut own, mut at) = (0, start);
    while at < start + len {
        // SAFETY: zeros are valid for the structure, and the call fills it.
        let (found, info) = unsafe {
            let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            (VirtualQuery(at as *const _, &mut info, size_of_val(&info)), info)
        };
        if found == 0 {
            break;
        }
        let end = (info.BaseAddress as usize + info.RegionSize).min(start + len);
        if info.State == MEM_COMMIT {
            own += count(at, end - at).1;
        }
        at = end;
    }
    own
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

/// Start and length of the pages next to each other with other bytes than zero. The system does not say which pages a process
/// has changed.
pub fn changed_pages(start: usize, len: usize) -> Option<Vec<(usize, usize)>> {
    let page = crate::pages::page_size();
    let is_used = |at: usize| {
        // SAFETY: the caller passes usable pages of its own. Others can write to them meanwhile, which only makes this answer
        // old, as it is on each system.
        let words = unsafe { std::slice::from_raw_parts(at as *const u128, page / 16) };
        words.iter().any(|word| *word != 0)
    };
    Some(super::runs(start, page, (start..start + len).step_by(page).map(is_used)))
}

/// Start and length of the private memory in a range that can be read and written, without code.
pub fn writable_parts(start: usize, len: usize) -> Vec<(usize, usize)> {
    let (mut out, mut at) = (Vec::new(), start);
    while at < start + len {
        // SAFETY: zeros are valid for the structure, and the call fills it.
        let (found, info) = unsafe {
            let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            (VirtualQuery(at as *const _, &mut info, size_of_val(&info)), info)
        };
        if found == 0 {
            break;
        }
        let end = (info.BaseAddress as usize + info.RegionSize).min(start + len);
        if info.State == MEM_COMMIT && info.Type == MEM_PRIVATE && info.Protect == PAGE_READWRITE {
            out.push((at, end - at));
        }
        at = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::Memory::{
        MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE, VirtualAlloc, VirtualFree, VirtualProtect,
    };

    use super::*;

    #[test]
    fn counting_touches_no_page() {
        let page = crate::pages::page_size();
        let len = 64 * page;
        // SAFETY: new memory, and only its first pages are used.
        unsafe {
            let start = VirtualAlloc(std::ptr::null(), len, MEM_RESERVE, PAGE_READWRITE);
            assert!(!start.is_null());
            assert!(!VirtualAlloc(start, 4 * page, MEM_COMMIT, PAGE_READWRITE).is_null());
            start.cast::<u8>().write_bytes(7, 2 * page);
            // The second page cannot be read, and the third was never used. Behind the fourth there is nothing yet.
            let mut old = 0;
            assert_ne!(VirtualProtect(start.wrapping_byte_add(page), page, PAGE_NOACCESS, &mut old), 0);
            let own = crate::own_bytes(&[(start as usize, len)]);
            assert!((page as u64..=2 * page as u64).contains(&own), "{own}");
            let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            VirtualQuery(start.wrapping_byte_add(4 * page), &mut info, size_of_val(&info));
            assert_eq!((info.State, info.RegionSize), (MEM_RESERVE, len - 4 * page));
            VirtualFree(start, 0, MEM_RELEASE);
        }
    }
}
