//! Machine code that this process makes.

use std::io;

use crate::pages::page_size;

/// Pages with machine code. It can run, and nothing changes it.
#[derive(Debug)]
pub struct Code {
    at: *mut u8,
    size: usize,
}

// SAFETY: nobody writes to the pages after `new`.
unsafe impl Send for Code {}
// SAFETY: as above.
unsafe impl Sync for Code {}

impl Code {
    pub fn new(bytes: &[u8]) -> io::Result<Code> {
        let size = bytes.len().max(1).next_multiple_of(page_size());
        let code = Code { at: map(size)?, size };
        writable(|| {
            // SAFETY: the pages are new, writable, and at least as long as the bytes.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), code.at, bytes.len()) };
        });
        lock(code.at, size)?;
        // SAFETY: the pages hold the new code.
        unsafe { publish_code(code.at, bytes.len()) };
        crate::name_range(code.at, size, "machine code");
        Ok(code)
    }

    /// The address of a byte.
    pub fn address(&self, offset: usize) -> *const u8 {
        assert!(offset < self.size, "the address lies outside of the code");
        // SAFETY: the byte lies in the pages, as checked above.
        unsafe { self.at.add(offset) }
    }
}

impl Drop for Code {
    fn drop(&mut self) {
        crate::forget_range(self.at, self.size);
        #[cfg(unix)]
        // SAFETY: the pages belong to this value, and who has it no longer runs the code.
        unsafe {
            libc::munmap(self.at.cast(), self.size);
        }
        #[cfg(windows)]
        // SAFETY: as above.
        unsafe {
            use windows_sys::Win32::System::Memory::{MEM_RELEASE, VirtualFree};
            VirtualFree(self.at.cast(), 0, MEM_RELEASE);
        }
    }
}

#[cfg(unix)]
fn map(size: usize) -> io::Result<*mut u8> {
    // A signed program on macOS gets pages for code only with this flag, and they are writable and runnable from the start.
    #[cfg(target_vendor = "apple")]
    let (access, extra) = (libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC, libc::MAP_JIT);
    #[cfg(not(target_vendor = "apple"))]
    let (access, extra) = (libc::PROT_READ | libc::PROT_WRITE, 0);
    let flags = libc::MAP_PRIVATE | libc::MAP_ANON | extra;
    // SAFETY: a new mapping at an address that the system chooses touches no existing memory.
    let at = unsafe { libc::mmap(std::ptr::null_mut(), size, access, flags, -1, 0) };
    if at == libc::MAP_FAILED { Err(io::Error::last_os_error()) } else { Ok(at.cast()) }
}

#[cfg(windows)]
fn map(size: usize) -> io::Result<*mut u8> {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
    // SAFETY: a new mapping at an address that the system chooses touches no existing memory.
    let at = unsafe { VirtualAlloc(std::ptr::null(), size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) };
    if at.is_null() { Err(io::Error::last_os_error()) } else { Ok(at.cast()) }
}

/// Makes pages runnable that were writable.
#[cfg(all(unix, not(target_vendor = "apple")))]
fn lock(at: *mut u8, size: usize) -> io::Result<()> {
    // SAFETY: the pages belong to the caller.
    let done = unsafe { libc::mprotect(at.cast(), size, libc::PROT_READ | libc::PROT_EXEC) };
    if done == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

#[cfg(target_vendor = "apple")]
fn lock(_: *mut u8, _: usize) -> io::Result<()> {
    Ok(())
}

#[cfg(windows)]
fn lock(at: *mut u8, size: usize) -> io::Result<()> {
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READ, VirtualProtect};
    let mut old = 0;
    // SAFETY: the pages belong to the caller.
    let done = unsafe { VirtualProtect(at.cast(), size, PAGE_EXECUTE_READ, &mut old) };
    if done != 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Runs `f` while this thread may write to code memory. Other threads can still run code.
pub fn writable(f: impl FnOnce()) {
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
///
/// # Safety
/// The range is memory for code of this process.
pub unsafe fn publish_code(at: *const u8, len: usize) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_runs() {
        #[cfg(target_arch = "x86_64")]
        let bytes = [0xb8, 0x2a, 0, 0, 0, 0xc3]; // mov eax, 42; ret
        #[cfg(target_arch = "aarch64")]
        let bytes = [0x40, 0x05, 0x80, 0x52, 0xc0, 0x03, 0x5f, 0xd6]; // mov w0, #42; ret
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        {
            let code = Code::new(&bytes).unwrap();
            // SAFETY: the bytes are a whole function without arguments.
            let f: extern "C" fn() -> i32 = unsafe { std::mem::transmute(code.address(0)) };
            assert_eq!(f(), 42);
        }
    }
}
