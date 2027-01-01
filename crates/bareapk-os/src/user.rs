//! Memory of the app as system calls see it: every address may be wrong, and a wrong one is `EFAULT`.

use crate::abi::{PROT_READ, PROT_WRITE};
use crate::mem::strict::check;
use crate::{Errno, Result, fault, window};

/// Plain data without padding that matters: any bytes are a valid value.
///
/// # Safety
/// The type must have no invalid values and no pointers of the host.
pub unsafe trait Plain: Copy {}

// SAFETY: every bit pattern is a number.
unsafe impl Plain for u8 {}
// SAFETY: as above.
unsafe impl Plain for u16 {}
// SAFETY: as above.
unsafe impl Plain for i32 {}
// SAFETY: as above.
unsafe impl Plain for u32 {}
// SAFETY: as above.
unsafe impl Plain for i64 {}
// SAFETY: as above.
unsafe impl Plain for u64 {}
// SAFETY: as above.
unsafe impl Plain for u128 {}
// SAFETY: an array has no padding between its elements.
unsafe impl<T: Plain, const N: usize> Plain for [T; N] {}

/// Faults at the address zero, as an instruction of a program does.
#[cold]
#[inline(never)]
fn fault_at_zero() {
    // A page has no such instruction, and it runs no machine code of apps.
    #[cfg(not(target_family = "wasm"))]
    // SAFETY: the instruction only reads a byte. The caller guards against the fault.
    unsafe {
        #[cfg(target_arch = "x86_64")]
        std::arch::asm!("mov {}, byte ptr [{}]", out(reg_byte) _, in(reg) 0usize, options(nostack, readonly));
        #[cfg(target_arch = "aarch64")]
        std::arch::asm!("ldrb {:w}, [{}]", out(reg) _, in(reg) 0usize, options(nostack, readonly));
        #[cfg(target_arch = "riscv64")]
        std::arch::asm!("lb {}, 0({})", out(reg) _, in(reg) 0usize, options(nostack, readonly));
        #[cfg(target_arch = "loongarch64")]
        std::arch::asm!("ld.b {}, {}, 0", out(reg) _, in(reg) 0usize, options(nostack, readonly));
    }
}

/// An address that guest code reads or writes, for functions of Rust on pointers. These refuse the address zero, and with the checks
/// of a debug build they end the program. The guest must get a fault there, as at every other address without memory.
#[inline(always)]
pub fn place(at: usize) -> usize {
    if at == 0 {
        fault_at_zero();
    }
    at
}

/// The place of a guest address in this program. A guest with 32 bits has its addresses in a window of the address space, and
/// nothing else of a program with 64 bits lies below 4 GB.
#[inline]
pub fn host(at: u64) -> u64 {
    if at >> 32 == 0 { at | window::base() } else { at }
}

pub fn read<T: Plain>(at: u64) -> Result<T> {
    let mut v = std::mem::MaybeUninit::<T>::zeroed();
    // SAFETY: the slice covers exactly the value, and zeros are initialized bytes.
    let bytes = unsafe { std::slice::from_raw_parts_mut(v.as_mut_ptr().cast::<u8>(), size_of::<T>()) };
    let at = host(at) as usize;
    check(at, bytes.len(), PROT_READ)?;
    fault::copy_from(at, bytes)?;
    // SAFETY: `Plain` allows any bytes.
    Ok(unsafe { v.assume_init() })
}

pub fn write<T: Plain>(at: u64, v: T) -> Result<()> {
    // SAFETY: the slice covers exactly the value, whose bytes are all initialized.
    let bytes = unsafe { std::slice::from_raw_parts((&raw const v).cast::<u8>(), size_of::<T>()) };
    write_bytes(at, bytes)
}

pub fn write_bytes(at: u64, b: &[u8]) -> Result<()> {
    let at = host(at) as usize;
    check(at, b.len(), PROT_WRITE)?;
    fault::copy_to(at, b)
}

pub fn read_bytes(at: u64, len: usize) -> Result<Vec<u8>> {
    let at = host(at);
    // A wrong length must not make us ask the host for all of its memory.
    fault::probe(at as usize, len, false)?;
    check(at as usize, len, PROT_READ)?;
    let mut b = vec![0; len];
    fault::copy_from(at as usize, &mut b)?;
    Ok(b)
}

/// A path or another text that ends in zero.
pub fn text(at: u64) -> Result<Vec<u8>> {
    let at = host(at) as usize;
    let text = fault::copy_text(at, 4096)?;
    check(at, text.len() + 1, PROT_READ)?;
    Ok(text)
}

/// A buffer that a system call fills. It was checked page by page.
pub fn buffer<'a>(at: u64, len: u64) -> Result<&'a mut [u8]> {
    let len = usize::try_from(len).map_err(|_| Errno::EFAULT)?.min(0x7fff_f000);
    if len == 0 {
        return Ok(&mut []);
    }
    let at = host(at);
    check(at as usize, len, PROT_WRITE)?;
    fault::probe(at as usize, len, true)?;
    // SAFETY: all pages were there a moment ago. A guest that unmaps them in another thread during the call breaks itself,
    // as it does with the real kernel.
    Ok(unsafe { std::slice::from_raw_parts_mut(at as usize as *mut u8, len) })
}

/// A buffer that a system call reads.
pub fn input<'a>(at: u64, len: u64) -> Result<&'a [u8]> {
    let len = usize::try_from(len).map_err(|_| Errno::EFAULT)?.min(0x7fff_f000);
    if len == 0 {
        return Ok(&[]);
    }
    let at = host(at);
    check(at as usize, len, PROT_READ)?;
    fault::probe(at as usize, len, false)?;
    // SAFETY: as in `buffer`.
    Ok(unsafe { std::slice::from_raw_parts(at as usize as *const u8, len) })
}
