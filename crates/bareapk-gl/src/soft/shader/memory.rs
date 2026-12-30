//! Memory for the machine code of one shader.

use std::io;

/// Code that can run. It goes away with this value.
pub struct Executable {
    at: *mut u8,
    /// Bytes that were asked from the system.
    size: usize,
}

// SAFETY: nobody changes the memory after `new`.
unsafe impl Send for Executable {}
// SAFETY: as above.
unsafe impl Sync for Executable {}

impl Executable {
    pub fn new(code: &[u8]) -> io::Result<Self> {
        if code.is_empty() {
            return Err(io::Error::other("a shader has no code"));
        }
        let made = Self { at: system::allocate(code.len())?, size: code.len() };
        system::fill(made.at, code)?;
        publish(made.at, code.len());
        Ok(made)
    }

    pub fn address(&self) -> *const u8 {
        self.at
    }
}

impl Drop for Executable {
    fn drop(&mut self) {
        system::free(self.at, self.size);
    }
}

#[cfg(unix)]
mod system {
    use std::io;

    /// Systems of Apple let a program make code only in memory with this mark.
    #[cfg(target_vendor = "apple")]
    const MARK: i32 = libc::MAP_JIT;
    #[cfg(not(target_vendor = "apple"))]
    const MARK: i32 = 0;
    #[cfg(target_vendor = "apple")]
    const FIRST: i32 = libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC;
    #[cfg(not(target_vendor = "apple"))]
    const FIRST: i32 = libc::PROT_READ | libc::PROT_WRITE;

    pub fn allocate(len: usize) -> io::Result<*mut u8> {
        let flags = libc::MAP_PRIVATE | libc::MAP_ANON | MARK;
        // SAFETY: the system chooses a place that is free.
        let at = unsafe { libc::mmap(std::ptr::null_mut(), len, FIRST, flags, -1, 0) };
        if at == libc::MAP_FAILED { Err(io::Error::last_os_error()) } else { Ok(at.cast()) }
    }

    pub fn fill(at: *mut u8, code: &[u8]) -> io::Result<()> {
        // SAFETY: the memory is new and long enough. Between the two calls this thread runs no code from such memory.
        unsafe {
            #[cfg(all(target_vendor = "apple", target_arch = "aarch64"))]
            libc::pthread_jit_write_protect_np(0);
            std::ptr::copy_nonoverlapping(code.as_ptr(), at, code.len());
            #[cfg(all(target_vendor = "apple", target_arch = "aarch64"))]
            libc::pthread_jit_write_protect_np(1);
        }
        #[cfg(not(target_vendor = "apple"))]
        // SAFETY: the range is the one from `allocate`.
        if unsafe { libc::mprotect(at.cast(), code.len(), libc::PROT_READ | libc::PROT_EXEC) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn free(at: *mut u8, len: usize) {
        // SAFETY: the range is the one from `allocate`, and nobody runs the code any more.
        unsafe { libc::munmap(at.cast(), len) };
    }
}

#[cfg(windows)]
mod system {
    use std::io;

    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_READWRITE, VirtualAlloc, VirtualFree,
        VirtualProtect,
    };

    pub fn allocate(len: usize) -> io::Result<*mut u8> {
        // SAFETY: the system chooses a place that is free.
        let at = unsafe { VirtualAlloc(std::ptr::null(), len, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };
        if at.is_null() { Err(io::Error::last_os_error()) } else { Ok(at.cast()) }
    }

    pub fn fill(at: *mut u8, code: &[u8]) -> io::Result<()> {
        let mut before = 0;
        // SAFETY: the memory is new and long enough.
        let done = unsafe {
            std::ptr::copy_nonoverlapping(code.as_ptr(), at, code.len());
            VirtualProtect(at.cast(), code.len(), PAGE_EXECUTE_READ, &mut before)
        };
        if done == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }

    pub fn free(at: *mut u8, _: usize) {
        // SAFETY: the address is the one from `allocate`, and nobody runs the code any more.
        unsafe { VirtualFree(at.cast(), 0, MEM_RELEASE) };
    }
}

/// Makes the processors forget what they had for these addresses. Only some kinds of processors remember.
fn publish(at: *const u8, len: usize) {
    #[cfg(target_vendor = "apple")]
    {
        unsafe extern "C" {
            fn sys_icache_invalidate(start: *const std::ffi::c_void, len: usize);
        }
        // SAFETY: the range is memory of this program.
        unsafe { sys_icache_invalidate(at.cast(), len) };
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        // SAFETY: the range is memory of this program.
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
    #[cfg(not(any(windows, target_vendor = "apple", target_arch = "aarch64")))]
    let _ = (at, len);
}
