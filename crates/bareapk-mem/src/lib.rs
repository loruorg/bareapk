//! The memory of a session: an allocator that gives pages back, names for what is in use, files that all sessions share, and
//! work for the time when nothing happens.
//!
//! In a browser (`target_os = "wasi"`) there is one memory that only grows, so most of this has a body of its own in `web`.
//! A program for no system at all (`wasm32-unknown-unknown`) has only the files, which are read into memory there.

mod attempt;
#[cfg(not(target_os = "unknown"))]
#[cfg_attr(target_os = "wasi", path = "web/code.rs")]
mod code;
#[cfg(not(target_os = "unknown"))]
#[cfg_attr(target_os = "wasi", path = "web/cold.rs")]
mod cold;
pub mod exit;
#[cfg_attr(target_os = "wasi", path = "web/file.rs")]
mod file;
#[cfg(not(target_os = "unknown"))]
#[cfg_attr(target_os = "wasi", path = "web/heap.rs")]
mod heap;
#[cfg(not(target_os = "unknown"))]
#[cfg_attr(target_os = "wasi", path = "web/late.rs")]
mod late;
#[cfg(not(target_os = "unknown"))]
mod map;
#[cfg(not(target_os = "unknown"))]
mod names;
mod pack;
#[cfg(not(target_os = "unknown"))]
#[cfg_attr(target_os = "wasi", path = "web/pages.rs")]
mod pages;
mod processors;
#[cfg(not(target_os = "unknown"))]
mod rest;
#[cfg(not(target_os = "unknown"))]
mod stack;
mod store;
#[cfg(target_os = "wasi")]
mod web;
// Nothing sleeps in a browser, so nobody packs more tightly there.
#[cfg_attr(target_family = "wasm", allow(dead_code))]
mod words;
#[cfg(not(target_os = "unknown"))]
mod worked;

pub use attempt::attempt;
#[cfg(not(target_os = "unknown"))]
pub use code::{Code, publish_code, writable};
#[cfg(not(target_os = "unknown"))]
pub use cold::{
    COMES_ALONE, Cold, Contents, Mapped, Touch, bring_back, bytes_back, changed_places, on_fault,
    release_unchanged,
};
pub use file::MappedFile;
#[cfg(not(target_os = "unknown"))]
pub use file::{forget_file_pages, is_in_file, note_file_pages, release_files, release_pages};
#[cfg(not(target_os = "unknown"))]
pub use heap::{Allocator, HeapUse, empty_thread_cache, heap_use, trim};
#[cfg(target_os = "wasi")]
pub use heap::{memory_end, reserve};
#[cfg(not(target_os = "unknown"))]
pub use late::{commit_late, forget_late, is_late};
#[cfg(not(target_os = "unknown"))]
pub use map::{Part, forget_range, joined, name_range, own_bytes, parts, without, writable_parts};
#[cfg(not(target_os = "unknown"))]
pub use names::{Site, sites, trace_allocations};
pub use pack::{pack, unpack};
#[cfg(not(target_os = "unknown"))]
pub use pages::{page_size, populate, populate_new};

/// Nothing to do: such a program has all of its memory from the start.
#[cfg(target_os = "unknown")]
pub fn populate_new(_: &mut [u8]) {}

pub use processors::processors;
#[cfg(not(target_os = "unknown"))]
pub use rest::Rest;
#[cfg(not(target_os = "unknown"))]
pub use stack::{STACK, spawn, stack_bounds, trim_stack, with_named_stack};
pub use store::{Unpacked, keep_unpacked_files_in, unpacked};
pub use words::{pack_words, unpack_words};
#[cfg(not(target_os = "unknown"))]
pub use worked::Worked;

/// The number of this process. A program in a browser has none, and there it is always the same.
#[cfg(not(target_family = "wasm"))]
pub use std::process::id as process_id;
#[cfg(target_family = "wasm")]
pub fn process_id() -> u32 {
    1
}

/// Ends the process at once, also while other threads work. A usual end lets the libraries of the system put away first what
/// those threads still use. Printed text without a line end gets lost.
#[cfg(any(unix, windows))]
pub fn end_process(code: u8) -> ! {
    #[cfg(unix)]
    // SAFETY: the call does not come back, and no other code of the process runs after it.
    unsafe {
        libc::_exit(i32::from(code))
    }
    #[cfg(windows)]
    loop {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        // SAFETY: as above. The process may always end itself.
        unsafe { TerminateProcess(GetCurrentProcess(), u32::from(code)) };
    }
}

/// Prepares a process with the [`Allocator`]. Call it first, before there are other threads.
///
/// From then on free memory goes back to the system after 100 ms. Linux can give out memory in pages of 2 MB. A session has many small areas, so most of each such page stays unused:
/// a small app gets twice as large.
#[cfg(not(target_os = "unknown"))]
pub fn prepare_process() {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    // SAFETY: the call changes a setting of this process and touches no memory. Old kernels refuse it, which is harmless.
    unsafe {
        let _ = libc::prctl(libc::PR_SET_THP_DISABLE, 1, 0, 0, 0);
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: the call changes a setting of the C library, and nobody uses its memory yet.
    unsafe {
        // Otherwise it reserves 64 MB for each thread, for a few bytes. Here only the libraries of the system use it.
        libc::mallopt(libc::M_ARENA_MAX, 1);
    }
    rest::start();
}
