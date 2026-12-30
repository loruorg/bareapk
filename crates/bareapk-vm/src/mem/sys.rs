//! Memory pages, stack bounds and processor registers of the host.

use std::io;

/// Granularity of [`commit`] and [`discard`]. Larger than each page size in use.
pub const PAGE: usize = 0x1_0000;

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
pub fn reserve_aligned(len: usize, align: usize) -> io::Result<*mut u8> {
    #[cfg(unix)]
    {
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
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Memory::{MEM_RESERVE, PAGE_NOACCESS, VirtualAlloc};
        // A reservation cannot be cut. So look for a place, give it back, and ask for the aligned part of it. Another thread
        // can take it in between, and then the next try finds another place.
        for _ in 0..16 {
            let p = reserve(len.checked_add(align).ok_or(io::ErrorKind::InvalidInput)?)?;
            let wanted = p.map_addr(|a| a.next_multiple_of(align));
            // SAFETY: the reservation was made above, and nobody has used it. The new one touches no existing memory.
            let made = unsafe {
                release(p, len + align);
                VirtualAlloc(wanted.cast(), len, MEM_RESERVE, PAGE_NOACCESS)
            };
            if !made.is_null() {
                return Ok(made.cast());
            }
        }
        Err(io::Error::last_os_error())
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
        VirtualFree(p.cast(), len, MEM_DECOMMIT) != 0 && commit(p, len).is_ok()
    };
    if !ok {
        // SAFETY: the pages are still committed, because the call above changed nothing.
        unsafe { std::ptr::write_bytes(p, 0, len) };
    }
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
        let _ = len;
        use windows_sys::Win32::System::Memory::{MEM_RELEASE, VirtualFree};
        VirtualFree(p.cast(), 0, MEM_RELEASE);
    }
}

/// The lowest and highest address of the stack of this thread.
pub fn stack_bounds() -> (usize, usize) {
    #[cfg(target_vendor = "apple")]
    // SAFETY: both calls only read facts about the calling thread.
    unsafe {
        let me = libc::pthread_self();
        let high = libc::pthread_get_stackaddr_np(me) as usize;
        (high - libc::pthread_get_stacksize_np(me), high)
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    // SAFETY: `attr` is filled by the first call before the others read it, and destroyed once.
    unsafe {
        let mut attr = std::mem::MaybeUninit::<libc::pthread_attr_t>::uninit();
        if libc::pthread_getattr_np(libc::pthread_self(), attr.as_mut_ptr()) != 0 {
            let here = std::ptr::from_ref(&attr) as usize;
            return (here.saturating_sub(0x4_0000), here + 0x1000);
        }
        let (mut low, mut size) = (std::ptr::null_mut(), 0);
        libc::pthread_attr_getstack(attr.as_ptr(), &mut low, &mut size);
        libc::pthread_attr_destroy(attr.as_mut_ptr());
        (low as usize, low as usize + size)
    }
    #[cfg(windows)]
    {
        let (mut low, mut high) = (0, 0);
        // SAFETY: the call writes two integers.
        unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadStackLimits(&mut low, &mut high) };
        (low, high)
    }
}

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
