//! Memory pages, stack bounds and processor registers of the host.

use std::io;

/// Granularity of [`commit`] and [`discard`]. Larger than each page size in use.
pub const PAGE: usize = 0x1_0000;

/// Bytes of the stack for bytecode. The first thread has more, as on a phone.
pub const JAVA_STACK: usize = 1 << 20;
pub const MAIN_JAVA_STACK: usize = 4 << 20;

/// The host can make better code of a function while it runs, and only the next call gets it.
pub const CODE_GETS_BETTER: bool = false;

/// Reserves addresses that nobody can read or write yet.
pub fn reserve(len: usize) -> io::Result<*mut u8> {
    #[cfg(unix)]
    {
        let flags = libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_NORESERVE;
        // SAFETY: a new mapping at an address that the system chooses touches no existing memory.
        let p = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_NONE, flags, -1, 0) };
        if p == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        // Tables here are large and have few entries. A huge page would cost 2 MB for the first byte that is written. A
        // kernel without huge pages answers with an error, and then there is nothing to turn off.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        // SAFETY: the advice is about the mapping that was made above, and changes no contents.
        unsafe {
            libc::madvise(p, len, libc::MADV_NOHUGEPAGE);
        }
        Ok(p.cast())
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Memory::{MEM_RESERVE, PAGE_NOACCESS, VirtualAlloc};
        // SAFETY: a new reservation at an address that the system chooses touches no existing memory.
        let p = unsafe { VirtualAlloc(std::ptr::null(), len, MEM_RESERVE, PAGE_NOACCESS) };
        if p.is_null() { Err(io::Error::last_os_error()) } else { Ok(p.cast()) }
    }
}

/// Like [`reserve`], at a multiple of `align`, which is a power of two and not smaller than [`PAGE`].
#[cfg(unix)]
pub fn reserve_aligned(len: usize, align: usize) -> io::Result<*mut u8> {
    let all = len.checked_add(align).ok_or(io::ErrorKind::InvalidInput)?;
    let p = reserve(all)?;
    let skip = p.addr().next_multiple_of(align) - p.addr();
    // SAFETY: both parts lie in the reservation that was made above, in front of and behind the range that stays.
    unsafe {
        if skip > 0 {
            release(p, skip);
        }
        release(p.add(skip + len), align - skip);
        Ok(p.add(skip))
    }
}

/// Makes reserved pages usable. They contain zeros, and cost nothing until they are touched.
///
/// # Safety
/// `p..p + len` lies in one reservation and starts at a multiple of [`PAGE`].
pub unsafe fn commit(p: *mut u8, len: usize) -> io::Result<()> {
    #[cfg(unix)]
    // SAFETY: the caller owns the range.
    let ok = unsafe { libc::mprotect(p.cast(), len, libc::PROT_READ | libc::PROT_WRITE) } == 0;
    #[cfg(windows)]
    // SAFETY: the caller owns the range.
    let ok = unsafe {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, PAGE_READWRITE, VirtualAlloc};
        !VirtualAlloc(p.cast(), len, MEM_COMMIT, PAGE_READWRITE).is_null()
    };
    if ok { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Like [`commit`], for a table of which most pages stay unused. Windows counts them only after their first use.
///
/// # Safety
/// As for [`commit`]. Calls of the system do not use the pages before the program did, and [`release`] ends the use.
pub unsafe fn commit_late(p: *mut u8, len: usize) -> io::Result<()> {
    #[cfg(windows)]
    bareapk_os::fault::watch_packed_memory();
    // SAFETY: the caller owns the range.
    if unsafe { bareapk_mem::commit_late(p, len) } { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Makes reserved pages usable for code that this process writes.
///
/// # Safety
/// As for [`commit`]. On systems of Apple the pages come from [`replace_with_code`].
pub unsafe fn commit_code(p: *mut u8, len: usize) -> io::Result<()> {
    #[cfg(target_vendor = "apple")]
    let ok = !p.is_null() && len != 0;
    #[cfg(all(unix, not(target_vendor = "apple")))]
    // SAFETY: the caller owns the range.
    let ok =
        unsafe { libc::mprotect(p.cast(), len, libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC) } == 0;
    #[cfg(windows)]
    // SAFETY: the caller owns the range.
    let ok = unsafe {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, PAGE_EXECUTE_READWRITE, VirtualAlloc};
        !VirtualAlloc(p.cast(), len, MEM_COMMIT, PAGE_EXECUTE_READWRITE).is_null()
    };
    if ok { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Opens a file with machine code that is going to be mapped.
pub fn open_code(path: &std::path::Path) -> io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Foundation::{GENERIC_EXECUTE, GENERIC_READ};
        options.access_mode(GENERIC_READ | GENERIC_EXECUTE);
    }
    options.open(path)
}

/// Puts the first `len` bytes of a file with code in the place of a part of a reservation. `signature` bytes behind them tell
/// macOS that the code may run. With `copies`, other systems read the file into memory of the process. True if the pages are
/// those of the file, false if they are a copy.
///
/// # Safety
/// `p..p + len` consists of whole pages of one reservation, nobody uses it, and nobody changes the file.
pub unsafe fn map_code(
    p: *mut u8,
    len: usize,
    file: &std::fs::File,
    signature: usize,
    copies: bool,
) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        #[cfg(target_vendor = "apple")]
        {
            /// Where the code starts, and where the signature lies in the file.
            #[repr(C)]
            struct Place {
                start: libc::off_t,
                signature: usize,
                signature_len: usize,
            }
            /// From `sys/fcntl.h`.
            const F_ADDFILESIGS_RETURN: libc::c_int = 97;
            let place = Place { start: 0, signature: len, signature_len: signature };
            // SAFETY: the call reads the structure and nothing else.
            if unsafe { libc::fcntl(file.as_raw_fd(), F_ADDFILESIGS_RETURN, &raw const place) } < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        #[cfg(not(target_vendor = "apple"))]
        let _ = signature;
        let maps = !copies || cfg!(target_vendor = "apple");
        let (all, flags) = (libc::PROT_READ | libc::PROT_EXEC, libc::MAP_PRIVATE | libc::MAP_FIXED);
        // SAFETY: the caller owns the range.
        if maps && unsafe { libc::mmap(p.cast(), len, all, flags, file.as_raw_fd(), 0) } != libc::MAP_FAILED {
            return Ok(true);
        }
        // Some file systems have no files that run. Then the process gets a copy.
        #[cfg(target_vendor = "apple")]
        return Err(io::Error::last_os_error());
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        use std::io::{Read, Seek, SeekFrom};
        let _ = (signature, copies);
        // SAFETY: the caller owns the range.
        unsafe { commit_code(p, len)? };
        let mut from = file;
        from.seek(SeekFrom::Start(0))?;
        // SAFETY: the pages were made usable in the line above, and nobody else uses them.
        from.read_exact(unsafe { std::slice::from_raw_parts_mut(p, len) })?;
        #[cfg(windows)]
        // SAFETY: the range is code memory of this process.
        unsafe {
            use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
            use windows_sys::Win32::System::Threading::GetCurrentProcess;
            FlushInstructionCache(GetCurrentProcess(), p.cast(), len);
        }
        Ok(false)
    }
}

/// Puts memory for code in the place of a part of a reservation. False if another thread took the place meanwhile.
///
/// # Safety
/// `p..p + len` consists of whole pages of one reservation, and nobody uses it.
#[cfg(target_vendor = "apple")]
pub unsafe fn replace_with_code(p: *mut u8, len: usize) -> bool {
    let all = libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC;
    let flags = libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_JIT;
    // SAFETY: the caller gives up the range. The new mapping goes to a free place, so it touches no existing memory.
    unsafe {
        libc::munmap(p.cast(), len);
        let got = libc::mmap(p.cast(), len, all, flags, -1, 0);
        if got != p.cast() && got != libc::MAP_FAILED {
            libc::munmap(got, len);
        }
        got == p.cast()
    }
}

/// Gives the contents of committed pages back to the system. They stay usable and contain zeros.
///
/// # Safety
/// `p..p + len` lies in one reservation, starts and ends at a multiple of [`PAGE`], and nobody uses it.
pub unsafe fn discard(p: *mut u8, len: usize) {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    // SAFETY: the caller owns the range. Private anonymous memory reads as zero afterwards.
    let ok = unsafe { libc::madvise(p.cast(), len, libc::MADV_DONTNEED) } == 0;
    #[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
    // SAFETY: the caller owns the range, and a new mapping in its place contains zeros.
    let ok = unsafe {
        let flags = libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_FIXED | libc::MAP_NORESERVE;
        libc::mmap(p.cast(), len, libc::PROT_READ | libc::PROT_WRITE, flags, -1, 0) != libc::MAP_FAILED
    };
    #[cfg(windows)]
    // SAFETY: the caller owns the range. Pages that are committed again contain zeros.
    let ok = unsafe {
        use windows_sys::Win32::System::Memory::{MEM_DECOMMIT, VirtualFree};
        VirtualFree(p.cast(), len, MEM_DECOMMIT) != 0
            && (bareapk_mem::is_late(p as usize) || commit(p, len).is_ok())
    };
    if !ok {
        // SAFETY: the pages are still committed, because the call above changed nothing.
        unsafe { std::ptr::write_bytes(p, 0, len) };
    }
}

/// The size of the pages of this system.
pub fn page_size() -> usize {
    static SIZE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *SIZE.get_or_init(|| {
        #[cfg(unix)]
        // SAFETY: the call reads a number.
        let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
        #[cfg(windows)]
        let size = 4096;
        size
    })
}

/// Tells the system that nobody needs the contents of these pages any more. They stay usable. True if they contain zeros
/// afterwards, else they can contain anything.
///
/// # Safety
/// `p..p + len` is committed memory that consists of whole pages, and nobody uses it.
pub unsafe fn forget(p: *mut u8, len: usize) -> bool {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    // SAFETY: the caller owns the range. Private anonymous memory reads as zero afterwards.
    let zeroed = unsafe { libc::madvise(p.cast(), len, libc::MADV_DONTNEED) } == 0;
    #[cfg(target_vendor = "apple")]
    // SAFETY: the caller owns the range. The pages no longer count as memory of the process.
    let zeroed = unsafe {
        libc::madvise(p.cast(), len, libc::MADV_FREE_REUSABLE);
        false
    };
    #[cfg(all(unix, not(any(target_os = "linux", target_os = "android", target_vendor = "apple"))))]
    // SAFETY: the caller owns the range.
    let zeroed = unsafe {
        libc::madvise(p.cast(), len, libc::MADV_FREE);
        false
    };
    #[cfg(windows)]
    // SAFETY: the caller owns the range.
    let zeroed = unsafe {
        windows_sys::Win32::System::Memory::DiscardVirtualMemory(p.cast(), len);
        false
    };
    zeroed
}

/// Ends a reservation.
///
/// # Safety
/// `p` and `len` are those of one [`reserve`], and nobody uses the memory any more.
pub unsafe fn release(p: *mut u8, len: usize) {
    #[cfg(unix)]
    // SAFETY: the caller gives up the range.
    unsafe {
        libc::munmap(p.cast(), len);
    }
    #[cfg(windows)]
    // SAFETY: the caller gives up the range.
    unsafe {
        bareapk_mem::forget_late(p, len);
        use windows_sys::Win32::System::Memory::{MEM_RELEASE, VirtualFree};
        VirtualFree(p.cast(), 0, MEM_RELEASE);
    }
}

pub use bareapk_mem::stack_bounds;

/// Number of words that hold the registers which a function must preserve.
const SAVED: usize = 24;

/// Writes the registers that a function must preserve to the stack and calls `f` with the lowest address of the part
/// of the stack that can hold references of the callers. Everything that the callers keep is at or above it.
#[inline(never)]
pub fn with_registers(f: &mut dyn FnMut(usize)) {
    let mut saved = [0usize; SAVED];
    let p = saved.as_mut_ptr();
    // SAFETY: each store is inside of `saved`, and no register changes.
    unsafe {
        #[cfg(target_arch = "aarch64")]
        std::arch::asm!(
            "stp x19, x20, [{p}]", "stp x21, x22, [{p}, #16]", "stp x23, x24, [{p}, #32]",
            "stp x25, x26, [{p}, #48]", "stp x27, x28, [{p}, #64]", "str x29, [{p}, #80]",
            "stp d8, d9, [{p}, #96]", "stp d10, d11, [{p}, #112]", "stp d12, d13, [{p}, #128]",
            "stp d14, d15, [{p}, #144]", p = in(reg) p, options(nostack, preserves_flags));
        #[cfg(target_arch = "x86_64")]
        std::arch::asm!(
            "mov [{p}], rbx", "mov [{p} + 8], rbp", "mov [{p} + 16], r12", "mov [{p} + 24], r13",
            "mov [{p} + 32], r14", "mov [{p} + 40], r15", "mov [{p} + 48], rdi", "mov [{p} + 56], rsi",
            p = in(reg) p, options(nostack, preserves_flags));
        #[cfg(target_arch = "riscv64")]
        std::arch::asm!(
            "sd s0, 0({p})", "sd s1, 8({p})", "sd s2, 16({p})", "sd s3, 24({p})", "sd s4, 32({p})", "sd s5, 40({p})",
            "sd s6, 48({p})", "sd s7, 56({p})", "sd s8, 64({p})", "sd s9, 72({p})", "sd s10, 80({p})",
            "sd s11, 88({p})", p = in(reg) p, options(nostack, preserves_flags));
        #[cfg(target_arch = "loongarch64")]
        std::arch::asm!(
            "st.d $s0, {p}, 0", "st.d $s1, {p}, 8", "st.d $s2, {p}, 16", "st.d $s3, {p}, 24", "st.d $s4, {p}, 32",
            "st.d $s5, {p}, 40", "st.d $s6, {p}, 48", "st.d $s7, {p}, 56", "st.d $s8, {p}, 64", "st.d $fp, {p}, 72",
            p = in(reg) p, options(nostack, preserves_flags));
    }
    #[cfg(not(any(
        target_arch = "aarch64",
        target_arch = "x86_64",
        target_arch = "riscv64",
        target_arch = "loongarch64"
    )))]
    compile_error!("the collector does not know the registers of this processor");
    f(p as usize);
    std::hint::black_box(&mut saved);
}

/// Writes zeros to the part of the stack below the function that this is inlined into. What earlier calls left there is dead,
/// but later calls can have it in places that they never write, and then the collector would take it for references.
#[inline(always)]
pub fn clear_dead_stack() {
    // Functions of the runtime rarely use more. The floor of the stack leaves much more room.
    clear_below::<8192>();
}

/// The same before a call of machine code with a loop. There are many, so it clears only what a few calls use.
#[inline(always)]
pub fn clear_for_code() {
    clear_below::<1024>();
}

#[inline(always)]
fn clear_below<const BYTES: usize>() {
    const { assert!(BYTES > 0 && BYTES.is_multiple_of(32)) };
    // SAFETY: the memory below the stack pointer belongs to this thread and nobody uses it. The writes go down, as systems want
    // that give a stack its pages one after the other. Without `nostack` the compiler keeps nothing there.
    unsafe {
        #[cfg(target_arch = "aarch64")]
        std::arch::asm!("mov {p}, sp", "2:", "stp xzr, xzr, [{p}, #-16]!", "stp xzr, xzr, [{p}, #-16]!", "subs {n}, {n}, #32",
            "b.ne 2b", p = out(reg) _, n = inout(reg) BYTES => _);
        #[cfg(target_arch = "x86_64")]
        std::arch::asm!("mov {p}, rsp", "xorps {z}, {z}", "2:", "movups [{p} - 16], {z}", "movups [{p} - 32], {z}", "sub {p}, 32",
            "sub {n}, 32", "jne 2b", p = out(reg) _, z = out(xmm_reg) _, n = inout(reg) BYTES => _);
        #[cfg(target_arch = "riscv64")]
        std::arch::asm!("mv {p}, sp", "2:", "addi {p}, {p}, -8", "sd zero, 0({p})", "addi {n}, {n}, -8", "bnez {n}, 2b",
            p = out(reg) _, n = inout(reg) BYTES => _);
        #[cfg(target_arch = "loongarch64")]
        std::arch::asm!("move {p}, $sp", "2:", "addi.d {p}, {p}, -8", "st.d $zero, {p}, 0", "addi.d {n}, {n}, -8",
            "bnez {n}, 2b", p = out(reg) _, n = inout(reg) BYTES => _);
    }
}

/// The stack pointer of the function that this is inlined into.
#[inline(always)]
pub fn stack_pointer() -> usize {
    let sp: usize;
    // SAFETY: the instruction only copies a register.
    unsafe {
        #[cfg(target_arch = "aarch64")]
        std::arch::asm!("mov {}, sp", out(reg) sp, options(nomem, nostack, preserves_flags));
        #[cfg(target_arch = "x86_64")]
        std::arch::asm!("mov {}, rsp", out(reg) sp, options(nomem, nostack, preserves_flags));
        #[cfg(target_arch = "riscv64")]
        std::arch::asm!("mv {}, sp", out(reg) sp, options(nomem, nostack, preserves_flags));
        #[cfg(target_arch = "loongarch64")]
        std::arch::asm!("move {}, $sp", out(reg) sp, options(nomem, nostack, preserves_flags));
    }
    sp
}

/// For systems whose stack nobody can see. Here the stack pointer says enough.
#[inline(always)]
pub fn is_too_deep(_depth: impl FnOnce() -> u32) -> bool {
    false
}

/// Gives memory that the program has freed back to the system. The allocators of some systems keep it for the next time.
pub fn give_back() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: the function only looks at memory that is free.
    unsafe {
        libc::malloc_trim(0);
    }
    #[cfg(target_vendor = "apple")]
    {
        unsafe extern "C" {
            fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
        }
        // SAFETY: as above. Null stands for all zones, and zero for as much as possible.
        unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_come_back_as_zeros() {
        let len = PAGE * 4;
        let p = reserve(len).unwrap();
        // SAFETY: the test owns the reservation and stays inside of it.
        unsafe {
            commit(p.add(PAGE), PAGE * 2).unwrap();
            *p.add(PAGE) = 7;
            *p.add(PAGE * 3 - 1) = 8;
            discard(p.add(PAGE), PAGE * 2);
            assert_eq!((*p.add(PAGE), *p.add(PAGE * 3 - 1)), (0, 0));
            *p.add(PAGE) = 9;
            release(p, len);
        }
    }

    #[cfg(unix)]
    #[test]
    fn aligned_ranges_belong_to_one_user() {
        let (len, align) = (PAGE * 3, 1 << 32);
        let all: Vec<*mut u8> = (0..4).map(|_| reserve_aligned(len, align).unwrap()).collect();
        for (i, p) in all.iter().enumerate() {
            assert_eq!(p.addr() % align, 0);
            // SAFETY: the test owns the range and stays inside of it.
            unsafe {
                commit(*p, len).unwrap();
                p.write(i as u8);
                p.add(len - 1).write(7);
            }
        }
        for (i, p) in all.iter().enumerate() {
            // SAFETY: as above, and each range is released once.
            unsafe {
                assert_eq!((p.read(), p.add(len - 1).read()), (i as u8, 7));
                release(*p, len);
            }
        }
    }

    #[test]
    fn stack_holds_what_callers_keep() {
        let (low, high) = stack_bounds();
        let mut seen = false;
        let marker = std::hint::black_box(0x5eed_1234_5678_9abcusize);
        with_registers(&mut |sp| {
            assert!(low < sp && sp < high, "{low:#x} {sp:#x} {high:#x}");
            // SAFETY: the range from `sp` to the end of the stack is mapped and aligned.
            seen = (sp..high).step_by(8).any(|a| unsafe { (a as *const usize).read_volatile() } == marker);
        });
        assert!(seen);
        std::hint::black_box(marker);
    }
}
