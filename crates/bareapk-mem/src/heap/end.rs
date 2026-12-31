//! The end of the process.
//!
//! Windows first stops all other threads wherever they are, also when they hold a lock of the heap, and then lets the last one
//! free its thread-local data. So that thread leaves the common heap alone: what it frees stays until the process is gone, and
//! what it still needs comes from the system.

use std::ptr::null_mut;

use crate::pages;

/// If the process ends and the calling thread is the only one left.
#[cfg(windows)]
pub fn ending() -> bool {
    #[link(name = "ntdll", kind = "raw-dylib")]
    unsafe extern "system" {
        safe fn RtlDllShutdownInProgress() -> u8;
    }
    RtlDllShutdownInProgress() != 0
}

/// Other systems let all threads run until the last one is ready.
#[cfg(not(windows))]
pub const fn ending() -> bool {
    false
}

/// Memory with zeros that nobody gives back. Null when the system has none.
#[cold]
pub fn last_memory(size: usize, align: usize) -> *mut u8 {
    let Some(len) = size.max(1).checked_add(align) else { return null_mut() };
    let len = len.next_multiple_of(pages::page_size());
    let Some(p) = pages::reserve(len) else { return null_mut() };
    // SAFETY: the pages are new and belong to nobody else.
    if !unsafe { pages::commit(p, len) } {
        return null_mut();
    }
    // SAFETY: there is room for the alignment in front of the object.
    unsafe { p.add(p.align_offset(align)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_memory_is_empty_and_aligned() {
        assert!(!ending());
        for (size, align) in [(0, 1), (24, 8), (4096, 4096), (100_000, 1 << 18)] {
            let p = last_memory(size, align);
            assert!(!p.is_null() && (p as usize).is_multiple_of(align), "{size} {align}");
            // SAFETY: the bytes belong to this test.
            unsafe {
                assert!((0..size).all(|i| *p.add(i) == 0), "{size} {align}");
                p.write_bytes(1, size);
            }
        }
        assert!(last_memory(usize::MAX, 8).is_null());
    }
}
