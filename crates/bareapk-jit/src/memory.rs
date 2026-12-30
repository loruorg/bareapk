//! Memory for machine code. Code is only added, and all of it goes away with the runtime.

use std::io;

/// One piece of code memory. A method never needs more.
const PIECE: usize = 16 << 20;
/// Code starts at multiples of this.
const ALIGN: usize = 32;

struct Piece {
    start: *mut u8,
    used: usize,
}

#[derive(Default)]
pub struct CodeMemory {
    pieces: Vec<Piece>,
}

// SAFETY: the pointers lead to mappings that this value owns.
unsafe impl Send for CodeMemory {}

#[cfg(unix)]
fn map() -> io::Result<*mut u8> {
    #[cfg(target_vendor = "apple")]
    let extra = libc::MAP_JIT;
    #[cfg(not(target_vendor = "apple"))]
    let extra = libc::MAP_NORESERVE;
    let all = libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC;
    let flags = libc::MAP_PRIVATE | libc::MAP_ANON | extra;
    // SAFETY: a new mapping at an address that the system chooses touches no existing memory.
    let p = unsafe { libc::mmap(std::ptr::null_mut(), PIECE, all, flags, -1, 0) };
    if p == libc::MAP_FAILED { Err(io::Error::last_os_error()) } else { Ok(p.cast()) }
}

#[cfg(windows)]
fn map() -> io::Result<*mut u8> {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};
    // SAFETY: a new mapping at an address that the system chooses touches no existing memory.
    let p = unsafe { VirtualAlloc(std::ptr::null(), PIECE, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) };
    if p.is_null() { Err(io::Error::last_os_error()) } else { Ok(p.cast()) }
}

impl Drop for CodeMemory {
    fn drop(&mut self) {
        for p in &self.pieces {
            #[cfg(unix)]
            // SAFETY: the mapping was made by `map`, and the runtime whose code it has is going away.
            unsafe {
                libc::munmap(p.start.cast(), PIECE);
            }
            #[cfg(windows)]
            // SAFETY: as above.
            unsafe {
                use windows_sys::Win32::System::Memory::{MEM_RELEASE, VirtualFree};
                VirtualFree(p.start.cast(), 0, MEM_RELEASE);
            }
        }
    }
}

impl CodeMemory {
    /// Copies code to its place and lets all processors see it. Other threads can run other code meanwhile.
    pub fn add(&mut self, code: &[u8]) -> io::Result<usize> {
        if code.len() > PIECE {
            return Err(io::Error::other("the code of one method is too large"));
        }
        let size = code.len().next_multiple_of(ALIGN);
        if self.pieces.last().is_none_or(|p| PIECE - p.used < size) {
            self.pieces.push(Piece { start: map()?, used: 0 });
        }
        let piece = self.pieces.last_mut().ok_or_else(|| io::Error::other("no code memory"))?;
        // SAFETY: the piece has room for the code.
        let to = unsafe { piece.start.add(piece.used) };
        piece.used += size;
        // SAFETY: the place is new, so nobody reads or runs it yet.
        writable(|| unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), to, code.len()) });
        publish(to, code.len());
        Ok(to as usize)
    }
}

/// Runs `f` while this thread may write to code memory. Other threads can still run code.
fn writable(f: impl FnOnce()) {
    #[cfg(all(target_vendor = "apple", target_arch = "aarch64"))]
    // SAFETY: between the calls this thread runs no code from that memory.
    unsafe {
        libc::pthread_jit_write_protect_np(0);
        f();
        libc::pthread_jit_write_protect_np(1);
    }
    #[cfg(not(all(target_vendor = "apple", target_arch = "aarch64")))]
    f();
}

/// Makes the processors forget what they had for these addresses. Only some kinds of processors remember.
fn publish(at: *const u8, len: usize) {
    #[cfg(target_vendor = "apple")]
    {
        unsafe extern "C" {
            fn sys_icache_invalidate(start: *const std::ffi::c_void, len: usize);
        }
        // SAFETY: the range is code memory.
        unsafe { sys_icache_invalidate(at.cast(), len) };
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        // SAFETY: the range is code memory of this process.
        unsafe { FlushInstructionCache(GetCurrentProcess(), at.cast(), len) };
    }
    #[cfg(all(unix, not(target_vendor = "apple"), target_arch = "aarch64"))]
    // SAFETY: programs may use these instructions on memory that they can read.
    unsafe {
        use std::arch::asm;
        let kinds: u64;
        asm!("mrs {}, ctr_el0", out(reg) kinds);
        let (data, code) = (4usize << (kinds >> 16 & 15), 4usize << (kinds & 15));
        let (start, end) = (at as usize, at as usize + len);
        for line in (start & !(data - 1)..end).step_by(data) {
            asm!("dc cvau, {}", in(reg) line);
        }
        asm!("dsb ish");
        for line in (start & !(code - 1)..end).step_by(code) {
            asm!("ic ivau, {}", in(reg) line);
        }
        asm!("dsb ish", "isb");
    }
    #[cfg(all(unix, not(target_vendor = "apple"), target_arch = "riscv64"))]
    // SAFETY: the system call only makes the harts of this process forget old instructions.
    unsafe {
        const FLUSH_ICACHE: libc::c_long = 259;
        libc::syscall(FLUSH_ICACHE, at, at.add(len), 0);
    }
    #[cfg(not(any(windows, target_vendor = "apple", target_arch = "aarch64", target_arch = "riscv64")))]
    let _ = (at, len);
}
