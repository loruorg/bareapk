//! Memory and stacks in a browser. All memory of a program can be used from the start, and contains zeros.

use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::hint::black_box;
use std::io;

/// Granularity of [`commit`] and [`discard`].
pub const PAGE: usize = 0x1_0000;

/// Bytes of the stack for bytecode. All of it counts from the start here, so it is smaller than elsewhere.
pub const JAVA_STACK: usize = 256 << 10;
pub const MAIN_JAVA_STACK: usize = 1 << 20;

/// A browser begins with simple code, and makes better code of a function that is used much. A call that runs already stays in
/// the simple code, which is up to three times slower.
pub const CODE_GETS_BETTER: bool = true;

fn layout(len: usize) -> io::Result<Layout> {
    Layout::from_size_align(len, PAGE).map_err(io::Error::other)
}

/// Memory that starts at a multiple of [`PAGE`].
pub fn reserve(len: usize) -> io::Result<*mut u8> {
    if len == 0 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // SAFETY: the size is not zero.
    let p = unsafe { alloc_zeroed(layout(len)?) };
    if p.is_null() { Err(io::ErrorKind::OutOfMemory.into()) } else { Ok(p) }
}

/// Makes reserved pages usable, which they are already.
///
/// # Safety
/// `p..p + len` lies in one reservation and starts at a multiple of [`PAGE`].
pub unsafe fn commit(_p: *mut u8, _len: usize) -> io::Result<()> {
    Ok(())
}

/// Like [`commit`].
///
/// # Safety
/// As for [`commit`].
pub unsafe fn commit_late(_p: *mut u8, _len: usize) -> io::Result<()> {
    Ok(())
}

/// Like [`commit`]. Nobody runs what lies there.
///
/// # Safety
/// As for [`commit`].
pub unsafe fn commit_code(_p: *mut u8, _len: usize) -> io::Result<()> {
    Ok(())
}

pub fn open_code(path: &std::path::Path) -> io::Result<std::fs::File> {
    std::fs::File::open(path)
}

/// There is no machine code in a browser.
///
/// # Safety
/// As for [`commit`].
pub unsafe fn map_code(
    _p: *mut u8,
    _len: usize,
    _file: &std::fs::File,
    _signature: usize,
    _copies: bool,
) -> io::Result<bool> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Fills pages with zeros. The memory stays with the program, because a browser never takes any back.
///
/// # Safety
/// `p..p + len` lies in one reservation, starts and ends at a multiple of [`PAGE`], and nobody uses it.
pub unsafe fn discard(p: *mut u8, len: usize) {
    // SAFETY: the caller owns the range.
    unsafe { std::ptr::write_bytes(p, 0, len) };
}

/// The size of the pages of this system.
pub fn page_size() -> usize {
    PAGE
}

/// Does nothing. False says that the pages can contain anything.
///
/// # Safety
/// `p..p + len` is committed memory that consists of whole pages, and nobody uses it.
pub unsafe fn forget(_p: *mut u8, _len: usize) -> bool {
    false
}

/// Ends a reservation.
///
/// # Safety
/// `p` and `len` are those of one [`reserve`], and nobody uses the memory any more.
pub unsafe fn release(p: *mut u8, len: usize) {
    if let Ok(layout) = layout(len) {
        // SAFETY: `reserve` made it with this layout.
        unsafe { dealloc(p, layout) };
    }
}

pub use bareapk_mem::stack_bounds;

/// Calls `f` with the lowest address of the part of the stack that can hold references of the callers. What they keep in
/// locals of WebAssembly is not on the stack by itself. A step after the build puts it there, in each function that can reach
/// this one.
#[inline(never)]
pub fn with_registers(f: &mut dyn FnMut(usize)) {
    let mut here = 0usize;
    f(black_box(&raw mut here) as usize);
    black_box(&mut here);
}

/// Nothing to do: what calls leave below the stack pointer is written again before anybody reads it as a local of the stack,
/// and the collector begins above.
#[inline(always)]
pub fn clear_dead_stack() {}

#[inline(always)]
pub fn clear_for_code() {}

/// The end of the frame of the function that calls this, with the places that the step after the build has added to it. A local
/// variable of that function lies above those. So this has a frame of its own, which begins there and has 16 bytes.
#[inline(never)]
pub fn stack_pointer() -> usize {
    let mut here = 0usize;
    (black_box(&raw mut here) as usize + 1).next_multiple_of(16)
}

/// The stack of WebAssembly itself is not in the memory of the program, and has a fixed size in a worker. So this counts how
/// often host code and the loop of the interpreter have called each other. Behind the end, the browser stops the program.
#[inline(always)]
pub fn is_too_deep(depth: impl FnOnce() -> u32) -> bool {
    const MOST: u32 = 200;
    depth() >= MOST
}

/// A browser never takes memory back.
pub fn give_back() {}
