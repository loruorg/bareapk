//! Memory for `Unsafe.allocateMemory`, which is freed without its size.

use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::sync::Mutex;

use crate::hash::Map;

#[derive(Default)]
pub(crate) struct HostMemory(Mutex<Map<usize, usize>>);

const ALIGN: usize = 16;

impl HostMemory {
    /// Zeroed memory, or 0 if there is none.
    pub fn alloc(&self, size: usize) -> usize {
        let Ok(layout) = Layout::from_size_align(size.max(1), ALIGN) else { return 0 };
        // SAFETY: the size is not zero.
        let p = unsafe { alloc_zeroed(layout) } as usize;
        if p != 0 {
            self.0.lock().unwrap_or_else(|e| e.into_inner()).insert(p, layout.size());
        }
        p
    }

    /// Frees memory of [`alloc`](Self::alloc). Other addresses are left alone.
    pub fn free(&self, p: usize) {
        let size = self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(&p);
        if let Some(layout) = size.and_then(|s| Layout::from_size_align(s, ALIGN).ok()) {
            // SAFETY: the table had the address, so it came from `alloc` with this layout and was not freed.
            unsafe { dealloc(p as *mut u8, layout) };
        }
    }
}

impl Drop for HostMemory {
    fn drop(&mut self) {
        let all: Vec<usize> = self.0.get_mut().unwrap_or_else(|e| e.into_inner()).keys().copied().collect();
        all.into_iter().for_each(|p| self.free(p));
    }
}
