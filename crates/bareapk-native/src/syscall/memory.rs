//! Mappings.

use bareapk_os::abi::*;
use bareapk_os::{Errno, Result};

use super::files::{here, not_here};
use super::{Answer, Args, ok};
use crate::abi::Abi;
use crate::thread::Thread;
use crate::user;

pub fn call(t: &mut Thread, number: u32, a: Args) -> Option<Result<Answer>> {
    let process = t.process().clone();
    let os = process.os();
    let (at, len) = (a[0] as usize, a[1] as usize);
    // A child that uses the memory of its parent. It must not notice that this stays, and the parent finds it as it was.
    let is_kept = t.keeps(at, len);
    let mut run = || -> Result<Answer> {
        // SAFETY: the guest names its own memory. When it takes away something that it still uses, it faults as on a phone.
        // Memory of the host is not in the table of areas, and only a mapping at a fixed address could hit it.
        unsafe {
            match number {
                // The heap at the end of the program does not exist. The C library uses `mmap`.
                214 => Ok(0u64.into()),
                222 => {
                    let (prot, mut flags) = (a[2] as i32, a[3] as i32);
                    // Only this processor has the flag. On others, the kernel does not look at the bit.
                    if process.abi() != Abi::X86_64 {
                        flags &= !MAP_32BIT;
                    }
                    let fixed = flags & MAP_FIXED != 0;
                    if fixed && !t.can_replace(at, len, flags) {
                        return Err(Errno::ENOMEM);
                    }
                    let had_code = fixed && process.code_in(a[0], a[1]);
                    let r = os.mmap(at, len, prot, flags, a[4] as i32, a[5] as i64)?;
                    process.mapped(r as u64, a[1], had_code);
                    if prot & PROT_EXEC != 0 && flags & MAP_ANONYMOUS == 0 {
                        process.loaded(a[4] as i32, a[5], r as u64..r as u64 + a[1])?;
                        t.cpu.tagging = process.tagging();
                    }
                    Ok(r.into())
                }
                215 if is_kept => Ok(0u64.into()),
                215 => {
                    let had_code = process.code_in(a[0], a[1]);
                    os.munmap(at, len)?;
                    process.mapped(a[0], a[1], had_code);
                    Ok(0u64.into())
                }
                216 if is_kept => Err(Errno::ENOMEM),
                216 => ok(os.mremap(at, len, a[2] as usize, a[3] as i32, a[4] as usize)),
                226 => {
                    let prot = a[2] as i32;
                    let had_code = process.code_in(a[0], a[1]);
                    os.mprotect(at, len, prot & (PROT_READ | PROT_WRITE | PROT_EXEC))?;
                    process.mapped(a[0], a[1], had_code);
                    Ok(0u64.into())
                }
                227 => ok(os.msync(at, len, a[2] as i32)),
                // Nothing is locked, and nothing is ever swapped out by us.
                228..=231 | 284 => Ok(0u64.into()),
                232 => {
                    let pages = len.div_ceil(GUEST_PAGE);
                    if !at.is_multiple_of(GUEST_PAGE) {
                        return Err(Errno::EINVAL);
                    }
                    let mut v = vec![0u8; pages];
                    for (i, b) in v.iter_mut().enumerate() {
                        *b = os.memory().area(at + i * GUEST_PAGE).is_some() as u8;
                    }
                    if v.contains(&0) {
                        return Err(Errno::ENOMEM);
                    }
                    ok(user::write_bytes(a[2], &v))
                }
                233 => ok(os.madvise(at, len, a[2] as i32)),
                _ => not_here(),
            }
        }
    };
    here(run())
}
