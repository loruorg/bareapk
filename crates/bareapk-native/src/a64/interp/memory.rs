//! Loads, stores and atomic operations.
//!
//! Guest threads race with each other as their programs want it, so every access goes through a pointer and never through a
//! Rust reference. Where the guest asks for order or atomicity, host atomics give it.

// `with_atomic` runs the same text for every size, and for one of them a conversion does nothing.
#![allow(clippy::unnecessary_cast)]

use std::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering, fence};

use super::super::cpu::{Cpu, Stop};
use super::super::inst::*;
use super::Flow;
use super::integer::extend;
use crate::user::place;

/// The processor ignores the highest byte of an address, and some programs keep a tag there.
#[inline(always)]
fn plain(addr: u64) -> usize {
    (addr & 0x00ff_ffff_ffff_ffff) as usize
}

/// Some processors have no instruction for a load that is not aligned, and the compiler takes one for each byte. That is no
/// atomic access, and a fault names the wrong byte. So the common case has its own path on these.
const STRICT: bool = !cfg!(any(target_arch = "x86_64", target_arch = "aarch64"));

/// # Safety
/// A fault at the address must have somebody who handles it.
#[inline(always)]
unsafe fn read<T: Copy>(at: usize) -> T {
    let p = place(at) as *const T;
    // SAFETY: guest memory is host memory. A bad address faults, and the fault goes to the guest.
    unsafe { if STRICT && p.is_aligned() { p.read_volatile() } else { p.read_unaligned() } }
}

/// # Safety
/// As for `read`.
#[inline(always)]
unsafe fn write<T: Copy>(at: usize, v: T) {
    let p = place(at) as *mut T;
    // SAFETY: as in `read`.
    unsafe { if STRICT && p.is_aligned() { p.write_volatile(v) } else { p.write_unaligned(v) } }
}

/// Reads at an address of the guest.
///
/// # Safety
/// As for [`read`].
#[inline(always)]
pub(super) unsafe fn read_at<T: Copy>(addr: u64) -> T {
    // SAFETY: as the caller promises.
    unsafe { read(plain(addr)) }
}

/// # Safety
/// As for [`read`].
#[inline(always)]
pub(super) unsafe fn write_at<T: Copy>(addr: u64, v: T) {
    // SAFETY: as the caller promises.
    unsafe { write(plain(addr), v) }
}

#[inline(always)]
fn load(addr: u64, size: u8) -> u64 {
    let at = plain(addr);
    // SAFETY: a fault goes to the guest.
    unsafe {
        match size {
            0 => read::<u8>(at) as u64,
            1 => read::<u16>(at) as u64,
            2 => read::<u32>(at) as u64,
            _ => read(at),
        }
    }
}

#[inline(always)]
fn store(addr: u64, size: u8, value: u64) {
    let at = plain(addr);
    // SAFETY: as in `load`.
    unsafe {
        match size {
            0 => write(at, value as u8),
            1 => write(at, value as u16),
            2 => write(at, value as u32),
            _ => write(at, value),
        }
    }
}

#[inline(always)]
fn load_vector(addr: u64, size: u8) -> u128 {
    if size < 4 {
        return load(addr, size) as u128;
    }
    // SAFETY: as in `load`.
    unsafe { read(plain(addr)) }
}

#[inline(always)]
fn store_vector(addr: u64, size: u8, value: u128) {
    if size < 4 {
        return store(addr, size, value as u64);
    }
    // SAFETY: as in `load`.
    unsafe { write(plain(addr), value) }
}

#[inline(always)]
fn widen(value: u64, size: u8, op: Access) -> u64 {
    let long = match size {
        0 => value as u8 as i8 as i64 as u64,
        1 => value as u16 as i16 as i64 as u64,
        2 => value as u32 as i32 as i64 as u64,
        _ => value,
    };
    match op {
        Access::LoadS64 => long,
        Access::LoadS32 => long as u32 as u64,
        _ => value,
    }
}

/// The address of an access, and the new base for `Pre` and `Post`.
#[inline(always)]
fn address(cpu: &Cpu, rn: u8, imm: i64, index: Index) -> (u64, Option<u64>) {
    let base = cpu.get_sp(rn);
    let moved = base.wrapping_add(imm as u64);
    match index {
        Index::Offset => (moved, None),
        Index::Pre => (moved, Some(moved)),
        Index::Post => (base, Some(moved)),
    }
}

/// Runs `$do` with an atomic of the guest's size.
macro_rules! with_atomic {
    ($addr:expr, $size:expr, |$a:ident, $ty:ident| $do:expr) => {{
        let at = place(plain($addr));
        // SAFETY: as in `load`. The address is aligned, which the caller has checked.
        unsafe {
            match $size {
                0 => {
                    type $ty = u8;
                    let $a = AtomicU8::from_ptr(at as *mut u8);
                    $do
                }
                1 => {
                    type $ty = u16;
                    let $a = AtomicU16::from_ptr(at as *mut u16);
                    $do
                }
                2 => {
                    type $ty = u32;
                    let $a = AtomicU32::from_ptr(at as *mut u32);
                    $do
                }
                _ => {
                    type $ty = u64;
                    let $a = AtomicU64::from_ptr(at as *mut u64);
                    $do
                }
            }
        }
    }};
}

fn aligned(addr: u64, size: u8) -> bool {
    addr & ((1 << size) - 1) == 0
}

/// Compares and swaps. Returns the old value.
fn compare_swap(addr: u64, size: u8, expected: u64, new: u64) -> u64 {
    with_atomic!(addr, size, |a, T| {
        match a.compare_exchange(expected as T, new as T, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(v) | Err(v) => v as u64,
        }
    })
}

/// 16 bytes at once. The result is the old value.
fn compare_swap_wide(addr: u64, expected: [u64; 2], new: [u64; 2]) -> [u64; 2] {
    #[cfg(target_arch = "x86_64")]
    {
        let (mut lo, mut hi) = (expected[0], expected[1]);
        // SAFETY: as in `load`. Every x86-64 processor that runs a supported system has this instruction. RBX is saved,
        // because the compiler keeps it for itself. Each operand has a register by name: a free choice can be RBX, which has the
        // new value while the instruction runs.
        unsafe {
            std::arch::asm!(
                "xchg rsi, rbx",
                "lock cmpxchg16b [rdi]",
                "mov rbx, rsi",
                inout("rsi") new[0] => _,
                in("rdi") plain(addr),
                inout("rax") lo,
                inout("rdx") hi,
                in("rcx") new[1],
            );
        }
        [lo, hi]
    }
    #[cfg(target_arch = "aarch64")]
    {
        let (mut lo, mut hi): (u64, u64);
        // SAFETY: as in `load`. The loop holds the reservation for a few instructions only.
        unsafe {
            std::arch::asm!(
                "2: ldaxp {lo}, {hi}, [{at}]",
                "cmp {lo}, {e0}",
                "ccmp {hi}, {e1}, #0, eq",
                "csel {t0}, {n0}, {lo}, eq",
                "csel {t1}, {n1}, {hi}, eq",
                "stlxp {s:w}, {t0}, {t1}, [{at}]",
                "cbnz {s:w}, 2b",
                "dmb ish",
                lo = out(reg) lo, hi = out(reg) hi, at = in(reg) plain(addr),
                e0 = in(reg) expected[0], e1 = in(reg) expected[1],
                n0 = in(reg) new[0], n1 = in(reg) new[1],
                t0 = out(reg) _, t1 = out(reg) _, s = out(reg) _,
            );
        }
        [lo, hi]
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        // No instruction for 16 bytes. All guest accesses of this kind take one lock, so they are atomic among themselves.
        static LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
        let _guard = LOCK.lock();
        let old = [load(addr, 3), load(addr + 8, 3)];
        if old == expected {
            store(addr, 3, new[0]);
            store(addr + 8, 3, new[1]);
        }
        fence(Ordering::SeqCst);
        old
    }
}

fn read_modify_write(addr: u64, size: u8, op: Atomic, value: u64) -> u64 {
    const O: Ordering = Ordering::SeqCst;
    macro_rules! signed {
        ($a:ident, $T:ident, $f:ident) => {{
            let shift = 64 - (8 << size);
            let long = |v: $T| ((v as u64) << shift) as i64 >> shift;
            let mut old = $a.load(Ordering::Relaxed);
            loop {
                let new = long(old).$f(long(value as $T)) as $T;
                match $a.compare_exchange_weak(old, new, O, Ordering::Relaxed) {
                    Ok(v) => break v as u64,
                    Err(v) => old = v,
                }
            }
        }};
    }
    with_atomic!(addr, size, |a, T| match op {
        Atomic::Add => a.fetch_add(value as T, O) as u64,
        Atomic::Clr => a.fetch_and(!(value as T), O) as u64,
        Atomic::Eor => a.fetch_xor(value as T, O) as u64,
        Atomic::Set => a.fetch_or(value as T, O) as u64,
        Atomic::Umax => a.fetch_max(value as T, O) as u64,
        Atomic::Umin => a.fetch_min(value as T, O) as u64,
        Atomic::Swp => a.swap(value as T, O) as u64,
        Atomic::Smax => signed!(a, T, max),
        Atomic::Smin => signed!(a, T, min),
    })
}

/// A load that nothing after it overtakes. Processors since Armv8.4 also allow unaligned addresses inside of 16 bytes.
fn load_acquire(addr: u64, size: u8) -> u64 {
    if aligned(addr, size) {
        return with_atomic!(addr, size, |a, _T| a.load(Ordering::SeqCst) as u64);
    }
    let v = load(addr, size);
    fence(Ordering::SeqCst);
    v
}

fn store_release(addr: u64, size: u8, value: u64) {
    if aligned(addr, size) {
        return with_atomic!(addr, size, |a, T| a.store(value as T, Ordering::SeqCst));
    }
    fence(Ordering::SeqCst);
    store(addr, size, value);
    fence(Ordering::SeqCst);
}

/// A misaligned atomic is an alignment fault, which Linux reports as `SIGBUS`.
const MISALIGNED: Flow = Flow::Stop(Stop::Break(MISALIGNED_ATOMIC));
/// The number of the `Break` that stands for a misaligned atomic access.
pub const MISALIGNED_ATOMIC: u16 = 0xfffe;

pub fn execute(cpu: &mut Cpu, inst: &Inst) -> Flow {
    match *inst {
        Inst::LoadImm { size, op, rt, rn, imm, index } => {
            let (at, base) = address(cpu, rn, imm as i64, index);
            if op == Access::Store {
                store(at, size, cpu.get(rt));
            } else {
                let v = load(at, size);
                cpu.set(rt, widen(v, size, op));
            }
            if let Some(b) = base {
                cpu.set_sp(rn, b);
            }
        }
        Inst::LoadReg { size, op, rt, rn, rm, ext, amount } => {
            let at = cpu.get_sp(rn).wrapping_add(extend(cpu.get(rm), ext) << amount);
            if op == Access::Store {
                store(at, size, cpu.get(rt));
            } else {
                let v = load(at, size);
                cpu.set(rt, widen(v, size, op));
            }
        }
        Inst::LoadLit { size, signed, rt, offset } => {
            let v = load(cpu.pc.wrapping_add(offset as i64 as u64), size);
            cpu.set(rt, widen(v, size, if signed { Access::LoadS64 } else { Access::Load }));
        }
        Inst::Pair { size, load: loads, signed, rt, rt2, rn, imm, index } => {
            let (at, base) = address(cpu, rn, imm as i64, index);
            let second = at.wrapping_add(1 << size);
            if loads {
                let (a, b) = (load(at, size), load(second, size));
                let op = if signed { Access::LoadS64 } else { Access::Load };
                cpu.set(rt, widen(a, size, op));
                cpu.set(rt2, widen(b, size, op));
            } else {
                store(at, size, cpu.get(rt));
                store(second, size, cpu.get(rt2));
            }
            if let Some(b) = base {
                cpu.set_sp(rn, b);
            }
        }
        Inst::FLoadImm { size, load: loads, rt, rn, imm, index } => {
            let (at, base) = address(cpu, rn, imm as i64, index);
            if loads {
                cpu.v[rt as usize] = load_vector(at, size)
            } else {
                store_vector(at, size, cpu.v[rt as usize])
            }
            if let Some(b) = base {
                cpu.set_sp(rn, b);
            }
        }
        Inst::FLoadReg { size, load: loads, rt, rn, rm, ext, amount } => {
            let at = cpu.get_sp(rn).wrapping_add(extend(cpu.get(rm), ext) << amount);
            if loads {
                cpu.v[rt as usize] = load_vector(at, size)
            } else {
                store_vector(at, size, cpu.v[rt as usize])
            }
        }
        Inst::FLoadLit { size, rt, offset } => {
            cpu.v[rt as usize] = load_vector(cpu.pc.wrapping_add(offset as i64 as u64), size);
        }
        Inst::FPair { size, load: loads, rt, rt2, rn, imm, index } => {
            let (at, base) = address(cpu, rn, imm as i64, index);
            let second = at.wrapping_add(1 << size);
            if loads {
                let (a, b) = (load_vector(at, size), load_vector(second, size));
                cpu.v[rt as usize] = a;
                cpu.v[rt2 as usize] = b;
            } else {
                store_vector(at, size, cpu.v[rt as usize]);
                store_vector(second, size, cpu.v[rt2 as usize]);
            }
            if let Some(b) = base {
                cpu.set_sp(rn, b);
            }
        }
        Inst::LoadExclusive { size, pair, acquire, rt, rt2, rn } => {
            let at = cpu.get_sp(rn);
            let whole = size + pair as u8;
            if !aligned(at, whole) {
                return MISALIGNED;
            }
            let value = match (pair, size) {
                (false, _) => [with_atomic!(at, size, |a, _T| a.load(Ordering::Acquire) as u64), 0],
                (true, 2) => {
                    let v = with_atomic!(at, 3, |a, _T| a.load(Ordering::Acquire) as u64);
                    [v as u32 as u64, v >> 32]
                }
                // The two halves may come from different moments. The store that follows compares all of it.
                (true, _) => [load_acquire(at, 3), load_acquire(at + 8, 3)],
            };
            if acquire {
                fence(Ordering::SeqCst);
            }
            cpu.exclusive_addr = at;
            cpu.exclusive_value = value;
            cpu.exclusive_size = 1 << whole;
            cpu.set(rt, value[0]);
            if pair {
                cpu.set(rt2, value[1]);
            }
        }
        Inst::StoreExclusive { size, pair, rs, rt, rt2, rn, .. } => {
            let at = cpu.get_sp(rn);
            let whole = size + pair as u8;
            if !aligned(at, whole) {
                return MISALIGNED;
            }
            let (old, new) = (cpu.exclusive_value, [cpu.get(rt), cpu.get(rt2)]);
            let mine = cpu.exclusive_size == 1 << whole && cpu.exclusive_addr == at;
            cpu.exclusive_size = 0;
            let done = mine
                && match (pair, size) {
                    (false, _) => compare_swap(at, size, old[0], new[0]) == old[0],
                    (true, 2) => {
                        let old = old[0] | old[1] << 32;
                        compare_swap(at, 3, old, new[0] as u32 as u64 | new[1] << 32) == old
                    }
                    (true, _) => compare_swap_wide(at, old, new) == old,
                };
            cpu.set(rs, !done as u64);
        }
        Inst::LoadAcquire { size, rt, rn } => {
            let v = load_acquire(cpu.get_sp(rn), size);
            cpu.set(rt, v);
        }
        Inst::StoreRelease { size, rt, rn } => store_release(cpu.get_sp(rn), size, cpu.get(rt)),
        Inst::Atomic { op, size, rs, rt, rn, .. } => {
            let at = cpu.get_sp(rn);
            if !aligned(at, size) {
                return MISALIGNED;
            }
            let old = read_modify_write(at, size, op, cpu.get(rs));
            cpu.set(rt, old);
        }
        Inst::Cas { size, rs, rt, rn, .. } => {
            let at = cpu.get_sp(rn);
            if !aligned(at, size) {
                return MISALIGNED;
            }
            let old = compare_swap(at, size, cpu.get(rs), cpu.get(rt));
            cpu.set(rs, old);
        }
        Inst::Casp { size, rs, rt, rn, .. } => {
            let at = cpu.get_sp(rn);
            if !aligned(at, size + 1) {
                return MISALIGNED;
            }
            let (e, n) = ([cpu.get(rs), cpu.get(rs + 1)], [cpu.get(rt), cpu.get(rt + 1)]);
            let old = if size == 2 {
                let join = |p: [u64; 2]| p[0] as u32 as u64 | p[1] << 32;
                let v = compare_swap(at, 3, join(e), join(n));
                [v as u32 as u64, v >> 32]
            } else {
                compare_swap_wide(at, e, n)
            };
            cpu.set(rs, old[0]);
            cpu.set(rs + 1, old[1]);
        }
        Inst::VLoadMulti { load: loads, q, size, regs, elements, rt, rn, post } => {
            multi(cpu, loads, q, size, regs, elements, rt, rn, post);
        }
        Inst::VLoadLane { load: loads, replicate, q, size, elements, lane, rt, rn, post } => {
            let base = cpu.get_sp(rn);
            let mut at = base;
            for i in 0..elements {
                let r = (rt + i) as usize & 31;
                let shift = (lane as u32) << (3 + size);
                let ones = if size == 3 { u64::MAX } else { (1 << (8 << size)) - 1 } as u128;
                if !loads {
                    store(at, size, (cpu.v[r] >> shift) as u64);
                } else if replicate {
                    let all = u128::MAX / ones * load(at, size) as u128;
                    cpu.v[r] = if q { all } else { all as u64 as u128 };
                } else {
                    cpu.v[r] = cpu.v[r] & !(ones << shift) | (load(at, size) as u128) << shift;
                }
                at = at.wrapping_add(1 << size);
            }
            after(cpu, rn, base, post, (elements as u64) << size);
        }
        Inst::Cache { op: Cache::Zva, rt } => {
            let at = cpu.get(rt) & !63;
            for i in 0..8 {
                store(at + 8 * i, 3, 0);
            }
        }
        Inst::Cache { op: Cache::Instructions, rt } => {
            let line = cpu.get(rt) & !63;
            cpu.pc = cpu.pc.wrapping_add(4);
            return Flow::Stop(Stop::Changed(line));
        }
        Inst::Cache { .. } => {}
        ref other => unreachable!("{other:?} does not touch memory"),
    }
    Flow::Next
}

fn after(cpu: &mut Cpu, rn: u8, base: u64, post: Option<u8>, moved: u64) {
    if let Some(rm) = post {
        let by = if rm == 31 { moved } else { cpu.get(rm) };
        cpu.set_sp(rn, base.wrapping_add(by));
    }
}

#[allow(clippy::too_many_arguments)]
fn multi(
    cpu: &mut Cpu,
    loads: bool,
    q: bool,
    size: u8,
    regs: u8,
    elements: u8,
    rt: u8,
    rn: u8,
    post: Option<u8>,
) {
    let base = cpu.get_sp(rn);
    let bytes: u64 = if q { 16 } else { 8 };
    let r = |i: u64| (rt as usize + i as usize) & 31;
    if elements == 1 {
        for i in 0..regs as u64 {
            let (at, kind) = (base.wrapping_add(i * bytes), if q { 4 } else { 3 });
            if loads { cpu.v[r(i)] = load_vector(at, kind) } else { store_vector(at, kind, cpu.v[r(i)]) }
        }
    } else {
        let width = 1u64 << size;
        let lanes = bytes / width;
        let mut at = base;
        let mut new = [0u128; 4];
        for lane in 0..lanes {
            let shift = lane * width * 8;
            for i in 0..elements as u64 {
                if loads {
                    new[i as usize] |= (load(at, size) as u128) << shift;
                } else {
                    store(at, size, (cpu.v[r(i)] >> shift) as u64);
                }
                at = at.wrapping_add(width);
            }
        }
        if loads {
            for i in 0..elements as u64 {
                cpu.v[r(i)] = new[i as usize];
            }
        }
    }
    after(cpu, rn, base, post, regs as u64 * bytes);
}

#[cfg(test)]
mod tests {
    use super::compare_swap_wide;

    #[repr(align(16))]
    struct Pair([u64; 2]);

    /// Takes what it gets from memory that the compiler cannot see through, so that all values are in registers.
    fn swap(pair: &mut Pair, expected: [u64; 2], new: [u64; 2]) -> [u64; 2] {
        let addr = std::hint::black_box((&raw mut *pair) as u64);
        compare_swap_wide(addr, std::hint::black_box(expected), std::hint::black_box(new))
    }

    #[test]
    fn sixteen_bytes_change_only_when_both_halves_are_as_expected() {
        let mut pair = Pair([1, 2]);
        assert_eq!(swap(&mut pair, [1, 2], [3, 4]), [1, 2]);
        assert_eq!(pair.0, [3, 4]);
        for wrong in [[3, 5], [5, 4], [4, 3]] {
            assert_eq!(swap(&mut pair, wrong, [6, 7]), [3, 4]);
            assert_eq!(pair.0, [3, 4]);
        }
        assert_eq!(swap(&mut pair, [3, 4], [u64::MAX, 0]), [3, 4]);
        assert_eq!(pair.0, [u64::MAX, 0]);
    }

    #[test]
    fn threads_lose_no_swap_of_sixteen_bytes() {
        const ROUNDS: u64 = 20_000;
        let mut pair = Pair([0, 0]);
        let addr = (&raw mut pair) as u64;
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(move || {
                    let mut seen = [0, 0];
                    for _ in 0..ROUNDS {
                        loop {
                            let old = compare_swap_wide(addr, seen, [seen[0] + 1, seen[1] + 2]);
                            if std::mem::replace(&mut seen, old) == old {
                                break;
                            }
                        }
                    }
                });
            }
        });
        let all = swap(&mut pair, [0, 0], [0, 0]);
        assert_eq!(all, [4 * ROUNDS, 8 * ROUNDS]);
    }
}
