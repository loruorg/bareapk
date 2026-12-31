//! Operands of operations that run as plain functions. Memory of the guest is memory of this program, so a bad address
//! faults, and the operation begins again later. No function in here owns anything meanwhile.

use std::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering};

use super::decode::{Inst, Mem, Rm, Segment};
use crate::cpu::Cpu;
use crate::user::place;

/// Where an operand is.
#[derive(Clone, Copy, Debug)]
pub enum Place {
    Reg(u8),
    /// The second byte of a register.
    High(u8),
    Memory(u64),
}

/// The bits of a size.
pub fn mask(size: u8) -> u64 {
    u64::MAX >> (64 - (8 << size))
}

pub fn address(c: &Cpu, i: &Inst, m: Mem) -> u64 {
    let base = m.base.map_or(0, |b| c.x[b as usize]);
    let index = m.index.map_or(0, |(x, s)| c.x[x as usize] << s);
    let sum = base.wrapping_add(index).wrapping_add(m.disp as u64);
    let sum = if i.short { sum as u32 as u64 } else { sum };
    if i.segment == Segment::Fs { sum.wrapping_add(c.tpidr) } else { sum }
}

/// A register with a size. The numbers 4 to 7 mean something else for bytes without a `REX`.
pub fn register(i: &Inst, size: u8, r: u8) -> Place {
    if size == 0 && !i.rex && (4..8).contains(&r) { Place::High(r - 4) } else { Place::Reg(r) }
}

pub fn operand(c: &Cpu, i: &Inst, size: u8) -> Place {
    match i.rm {
        Rm::Reg(r) => register(i, size, r),
        Rm::Mem(m) => Place::Memory(address(c, i, m)),
    }
}

/// Reads up to 8 bytes.
///
/// # Safety
/// The caller guards against a fault.
pub unsafe fn load(at: u64, size: u8) -> u64 {
    let at = place(at as usize);
    // SAFETY: as the caller promises.
    unsafe {
        match size {
            0 => (at as *const u8).read_volatile() as u64,
            1 => (at as *const u16).read_unaligned() as u64,
            2 => (at as *const u32).read_unaligned() as u64,
            _ => (at as *const u64).read_unaligned(),
        }
    }
}

/// # Safety
/// As for [`load`].
pub unsafe fn store(at: u64, size: u8, v: u64) {
    let at = place(at as usize);
    // SAFETY: as the caller promises.
    unsafe {
        match size {
            0 => (at as *mut u8).write_volatile(v as u8),
            1 => (at as *mut u16).write_unaligned(v as u16),
            2 => (at as *mut u32).write_unaligned(v as u32),
            _ => (at as *mut u64).write_unaligned(v),
        }
    }
}

/// The 16 bytes of an operand of the vector unit.
pub fn vector(c: &Cpu, i: &Inst) -> u128 {
    match i.rm {
        Rm::Reg(r) => c.v[r as usize],
        // SAFETY: a fault is one of the guest, and whoever runs guest code guards against it.
        Rm::Mem(m) => unsafe { (place(address(c, i, m) as usize) as *const u128).read_unaligned() },
    }
}

pub fn read(c: &Cpu, p: Place, size: u8) -> u64 {
    match p {
        Place::Reg(r) => c.x[r as usize] & mask(size),
        Place::High(r) => c.x[r as usize] >> 8 & 0xff,
        // SAFETY: as in `vector`.
        Place::Memory(at) => unsafe { load(at, size) },
    }
}

pub fn write(c: &mut Cpu, p: Place, size: u8, v: u64) {
    match p {
        // A result of 32 bits clears the upper half.
        Place::Reg(r) if size >= 2 => c.x[r as usize] = v & mask(size),
        Place::Reg(r) => {
            let x = &mut c.x[r as usize];
            *x = *x & !mask(size) | v & mask(size);
        }
        Place::High(r) => {
            let x = &mut c.x[r as usize];
            *x = *x & !0xff00 | (v & 0xff) << 8;
        }
        // SAFETY: as in `vector`.
        Place::Memory(at) => unsafe { store(at, size, v) },
    }
}

/// Runs `f`, which reads and writes `len` bytes at `at`, as one step for all threads that come here. The host has no single
/// step for such an address.
pub fn alone<T>(at: u64, len: usize, f: impl FnOnce() -> T) -> T {
    static ONE: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    // Nobody leaves `f` with the lock: without it, the first access of `f` faults.
    let _one = bareapk_os::fault::probe(at as usize, len, true).ok().map(|()| ONE.lock());
    f()
}

/// Changes an operand and returns what was there. With `lock`, other threads see one step.
pub fn change(c: &mut Cpu, p: Place, size: u8, lock: bool, f: impl Fn(u64) -> u64) -> u64 {
    let at = match p {
        Place::Memory(at) if lock && at % (1 << size) == 0 => place(at as usize),
        Place::Memory(at) if lock => {
            return alone(at, 1 << size, || {
                // SAFETY: a fault is one of the guest, and whoever runs guest code guards against it.
                unsafe {
                    let old = load(at, size);
                    store(at, size, f(old));
                    old
                }
            });
        }
        _ => {
            let old = read(c, p, size);
            write(c, p, size, f(old));
            return old;
        }
    };
    macro_rules! exchange {
        ($atomic:ident, $int:ident) => {{
            // SAFETY: the address is a multiple of the size, and a fault is one of the guest.
            let cell = unsafe { $atomic::from_ptr(at as *mut $int) };
            let mut old = cell.load(Ordering::Relaxed);
            loop {
                let new = f(old as u64) as $int;
                match cell.compare_exchange(old, new, Ordering::SeqCst, Ordering::Relaxed) {
                    Ok(_) => break old as u64,
                    Err(now) => old = now,
                }
            }
        }};
    }
    match size {
        0 => exchange!(AtomicU8, u8),
        1 => exchange!(AtomicU16, u16),
        2 => exchange!(AtomicU32, u32),
        _ => exchange!(AtomicU64, u64),
    }
}
