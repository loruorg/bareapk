//! The memory of a session: an allocator that gives pages back, and names for what is in use.

mod heap;
mod map;
mod names;
mod pack;
mod pages;
mod rest;
mod stack;

pub use heap::{Allocator, HeapUse, empty_thread_cache, heap_use, trim};
pub use map::{Part, forget_range, name_range, parts};
pub use names::{Site, sites, trace_allocations};
pub use pack::{pack, unpack};
pub use rest::Rest;
pub use stack::{STACK, spawn, stack_bounds, with_named_stack};

/// Prepares the process of a session. Call it first, before there are threads.
///
/// Linux can give out memory in pages of 2 MB. A session has many small areas, so most of each such page stays unused:
/// a small app gets twice as large.
pub fn prepare_process() {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    // SAFETY: the call changes a setting of this process and touches no memory. Old kernels refuse it, which is harmless.
    unsafe {
        let _ = libc::prctl(libc::PR_SET_THP_DISABLE, 1, 0, 0, 0);
    }
}
