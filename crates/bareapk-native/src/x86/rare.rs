//! Operations that programs hardly use, or that arm64 has no short code for, as plain functions.
//!
//! An operation changes registers behind its last access to memory. When it stops the processor, nothing has changed.

use super::decode::{Inst, Map, Prefix, Rm};
use super::expand::{RAX, RBX, RCX, RDX, RSP};
use super::flags::{ALL, C, O, P, S, Z, distance, is_even};
use super::memory::{Place, address, change, load, mask, operand, read, register, store, vector, write};
use super::state::{self, flags, set_flags};
use super::texts;
use crate::a64::interp::crypto::substitute;
use crate::cpu::{Cpu, Stop};

/// Features in EDX of the first page of `cpuid`: the older unit, the time stamp counter, the exchange of 8 bytes, moves with
/// a condition, `FXSAVE`, SSE and SSE2. Android demands MMX too, but no code for Android needs it, and libraries that ask do
/// without.
pub const FEATURES: u32 = 1 | 1 << 4 | 1 << 8 | 1 << 15 | 1 << 24 | 1 << 25 | 1 << 26;
/// The same in ECX: SSE3, `pclmulqdq`, SSSE3, the exchange of 16 bytes, SSE4.1, SSE4.2, `popcnt`, AES.
const MORE_FEATURES: u32 = 1 | 1 << 1 | 1 << 9 | 1 << 13 | 1 << 19 | 1 << 20 | 1 << 23 | 1 << 25;

fn bit(is_set: bool, f: u8) -> u8 {
    if is_set { f } else { 0 }
}

/// The highest bit of a number.
fn sign(v: u64, size: u8) -> bool {
    v >> ((8 << size) - 1) & 1 != 0
}

/// Parity, zero and sign of a result.
fn flags_of(v: u64, size: u8) -> u8 {
    let v = v & mask(size);
    bit(is_even(v), P) | bit(v == 0, Z) | bit(sign(v, size), S)
}

/// The operations of the first group: the result and the flags.
fn compute(op: u8, size: u8, a: u64, b: u64, carry: bool) -> (u64, u8) {
    let (a, b) = (a & mask(size), b & mask(size));
    let r = match op {
        0 | 2 => {
            let with = (op == 2 && carry) as u128;
            let sum = a as u128 + b as u128 + with;
            let r = sum as u64 & mask(size);
            let over = sign((a ^ r) & (b ^ r), size);
            return (r, flags_of(r, size) | bit(sum > mask(size) as u128, C) | bit(over, O));
        }
        3 | 5 | 7 => {
            let with = (op == 3 && carry) as u128;
            let r = a.wrapping_sub(b).wrapping_sub(with as u64) & mask(size);
            let over = sign((a ^ b) & (a ^ r), size);
            return (r, flags_of(r, size) | bit((a as u128) < b as u128 + with, C) | bit(over, O));
        }
        1 => a | b,
        4 => a & b,
        _ => a ^ b,
    };
    (r, flags_of(r, size))
}

/// Shifts and turns by a distance that is not zero. `old` has the flags from before.
fn shift(op: u8, size: u8, v: u64, n: u32, old: u8) -> (u64, u8) {
    let all = 8 << size as u32;
    let v = v & mask(size);
    let carry_in = old & C != 0;
    let turned = |r: u64, carry: bool, over: bool| (r, old & !(C | O) | bit(carry, C) | bit(over, O));
    match op {
        0 => {
            let k = n % all;
            let r = if k == 0 { v } else { (v << k | v >> (all - k)) & mask(size) };
            turned(r, r & 1 != 0, sign(r, size) != (r & 1 != 0))
        }
        1 => {
            let k = n % all;
            let r = if k == 0 { v } else { (v >> k | v << (all - k)) & mask(size) };
            turned(r, sign(r, size), sign(r, size) != sign(r << 1, size))
        }
        2 | 3 => {
            // One bit more takes part.
            let (wide, k) = ((carry_in as u128) << all | v as u128, n % (all + 1));
            let whole = (1u128 << (all + 1)) - 1;
            let r = match (k, op) {
                (0, _) => wide,
                (_, 2) => (wide << k | wide >> (all + 1 - k)) & whole,
                _ => (wide >> k | wide << (all + 1 - k)) & whole,
            };
            let (r, carry) = (r as u64 & mask(size), r >> all & 1 != 0);
            let over = if op == 2 { sign(r, size) != carry } else { sign(r, size) != sign(r << 1, size) };
            turned(r, carry, over)
        }
        5 => {
            let r = if n >= all { 0 } else { v >> n };
            let carry = n <= all && v >> (n - 1) & 1 != 0;
            (r, flags_of(r, size) | bit(carry, C) | bit(sign(v, size), O))
        }
        7 => {
            let wide = ((v << (64 - all)) as i64 >> (64 - all)) as i128;
            let r = (wide >> n.min(all)) as u64 & mask(size);
            (r, flags_of(r, size) | bit(wide >> (n - 1).min(all) & 1 != 0, C))
        }
        _ => {
            let wide = (v as u128) << n;
            let r = wide as u64 & mask(size);
            let carry = wide >> all & 1 != 0;
            (r, flags_of(r, size) | bit(carry, C) | bit(sign(r, size) != carry, O))
        }
    }
}

/// Runs an operation. `None` when the program can go on.
pub fn run(c: &mut Cpu, i: &Inst) -> Option<Stop> {
    match i.map {
        Map::One => one_byte(c, i),
        Map::Two => two_bytes(c, i),
        _ => wide(c, i),
    }
}

fn one_byte(c: &mut Cpu, i: &Inst) -> Option<Stop> {
    let size = if i.code & 1 == 0 { 0 } else { i.size() };
    let old = flags(c);
    let carry = old & C != 0;
    match i.code {
        0..0x40 => {
            let (op, to_register) = (i.code >> 3, matches!(i.code & 7, 2 | 3));
            let (r, rm) = (register(i, size, i.reg), operand(c, i, size));
            match i.code & 7 {
                0..4 if to_register => {
                    let (v, f) = compute(op, size, read(c, r, size), read(c, rm, size), carry);
                    write(c, r, size, v);
                    set_flags(c, f);
                }
                0..4 => {
                    let b = read(c, r, size);
                    let a = change(c, rm, size, i.lock, |a| compute(op, size, a, b, carry).0);
                    set_flags(c, compute(op, size, a, b, carry).1);
                }
                _ => {
                    let (v, f) = compute(op, size, c.x[RAX as usize], i.imm as u64, carry);
                    write(c, Place::Reg(RAX), size, v);
                    set_flags(c, f);
                }
            }
        }
        0x80 | 0x81 | 0x83 => {
            let size = if i.code == 0x80 { 0 } else { i.size() };
            let (op, b, rm) = (i.group(), i.imm as u64, operand(c, i, size));
            let a = change(c, rm, size, i.lock, |a| compute(op, size, a, b, carry).0);
            set_flags(c, compute(op, size, a, b, carry).1);
        }
        // Waiting for the older unit.
        0x9b => {}
        0x9c => {
            let sp = c.x[RSP as usize].wrapping_sub(8);
            // SAFETY: a fault is one of the guest, and whoever runs guest code guards against it.
            unsafe { store(sp, 3, state::register(c) as u64) };
            c.x[RSP as usize] = sp;
        }
        0x9d => {
            // SAFETY: as above.
            let v = unsafe { load(c.x[RSP as usize], 3) };
            c.x[RSP as usize] = c.x[RSP as usize].wrapping_add(8);
            state::set_register(c, v as u32);
        }
        // The flags in the second byte of `rax`, without the overflow.
        0x9e => {
            let direction = c.x[super::expand::reg::DIRECTION as usize];
            let v = (c.x[RAX as usize] >> 8) as u32 & 0xff;
            state::set_register(c, v);
            let f = flags(c) & !O | old & O;
            set_flags(c, f);
            c.x[super::expand::reg::DIRECTION as usize] = direction;
        }
        0x9f => {
            let v = state::register(c) as u64 & 0xd7;
            write(c, Place::High(RAX), 0, v);
        }
        0xa4..=0xa7 | 0xaa..=0xaf => texts::run(c, i),
        0xfc | 0xfd => c.x[super::expand::reg::DIRECTION as usize] = (i.code & 1) as u64,
        0xc0 | 0xc1 | 0xd0..=0xd3 => {
            let by_register = matches!(i.code, 0xd2 | 0xd3);
            let count = if by_register { c.x[RCX as usize] as u8 } else { distance(i) };
            let n = count as u32 & if size == 3 { 63 } else { 31 };
            let rm = operand(c, i, size);
            if n == 0 {
                let v = read(c, rm, size);
                write(c, rm, size, v);
                return None;
            }
            let op = i.group();
            let v = change(c, rm, size, i.lock, |v| shift(op, size, v, n, old).0);
            set_flags(c, shift(op, size, v, n, old).1);
        }
        0xd8..=0xdf => return older_unit(c, i),
        0xf6 | 0xf7 => return group_three(c, i, size),
        0xfe | 0xff => {
            let op = if i.group() == 0 { 0 } else { 5 };
            let rm = operand(c, i, size);
            let a = change(c, rm, size, i.lock, |a| compute(op, size, a, 1, false).0);
            set_flags(c, compute(op, size, a, 1, false).1 & !C | old & C);
        }
        _ => return Some(Stop::Undefined),
    }
    None
}

fn group_three(c: &mut Cpu, i: &Inst, size: u8) -> Option<Stop> {
    let rm = operand(c, i, size);
    match i.group() {
        2 => {
            change(c, rm, size, i.lock, |v| !v);
        }
        3 => {
            let v = change(c, rm, size, i.lock, |v| v.wrapping_neg());
            set_flags(c, compute(5, size, 0, v, false).1);
        }
        4 | 5 => {
            let (a, b) = (c.x[RAX as usize] & mask(size), read(c, rm, size));
            let all = 8 << size as u32;
            let long = |v: u64| (v << (64 - all)) as i64 >> (64 - all);
            let product = match i.group() {
                4 => a as u128 * b as u128,
                _ => (long(a) as i128 * long(b) as i128) as u128,
            };
            let low = product as u64 & mask(size);
            let fits = match i.group() {
                4 => product >> all == 0,
                _ => product as i128 == long(low) as i128,
            };
            if size == 0 {
                write(c, Place::Reg(RAX), 1, product as u64);
            } else {
                write(c, Place::Reg(RAX), size, low);
                write(c, Place::Reg(RDX), size, (product >> all) as u64);
            }
            set_flags(c, flags_of(low, size) | if fits { 0 } else { C | O });
        }
        6 | 7 => {
            let divisor = read(c, rm, size);
            let all = 8 << size as u32;
            let (low, high) = match size {
                0 => (c.x[RAX as usize] & 0xff, c.x[RAX as usize] >> 8 & 0xff),
                _ => (c.x[RAX as usize] & mask(size), c.x[RDX as usize] & mask(size)),
            };
            let number = (high as u128) << all | low as u128;
            let (quotient, rest) = if i.group() == 6 {
                let quotient = number.checked_div(divisor as u128).filter(|q| *q <= mask(size) as u128);
                let Some(quotient) = quotient else { return Some(Stop::Arithmetic) };
                (quotient as u64, (number % divisor as u128) as u64)
            } else {
                let up = 128 - 2 * all;
                let number = (number << up) as i128 >> up;
                let divisor = (divisor << (64 - all)) as i64 >> (64 - all);
                let quotient = number.checked_div(divisor as i128);
                let most = (mask(size) >> 1) as i128;
                let Some(quotient) = quotient.filter(|q| (-most - 1..=most).contains(q)) else {
                    return Some(Stop::Arithmetic);
                };
                (quotient as u64, (number % divisor as i128) as u64)
            };
            if size == 0 {
                write(c, Place::Reg(RAX), 1, quotient & 0xff | (rest & 0xff) << 8);
            } else {
                write(c, Place::Reg(RAX), size, quotient);
                write(c, Place::Reg(RDX), size, rest);
            }
        }
        _ => return Some(Stop::Undefined),
    }
    None
}

/// What the functions for the state of floating point numbers use of the older unit. Its numbers with 80 bits are missing:
/// on Android, no type of C has them.
fn older_unit(c: &mut Cpu, i: &Inst) -> Option<Stop> {
    // The control word, the status and a mark for eight empty registers, each in a word of 32 bits, then four zeros.
    const ENVIRONMENT: u64 = 28;
    let memory = |c: &Cpu| match i.rm {
        Rm::Mem(m) => Some(address(c, i, m)),
        Rm::Reg(_) => None,
    };
    match (i.code, i.group(), memory(c)) {
        // SAFETY: a fault is one of the guest, and whoever runs guest code guards against it.
        (0xd9, 5, Some(at)) => state::set_old_control(c, unsafe { load(at, 1) } as u16),
        // SAFETY: as above.
        (0xd9, 7, Some(at)) => unsafe { store(at, 1, state::old_control(c) as u64) },
        // SAFETY: as above.
        (0xdd, 7, Some(at)) => unsafe { store(at, 1, 0) },
        (0xd9, 6, Some(at)) => {
            for k in (0..ENVIRONMENT).step_by(4) {
                let v = match k {
                    0 => 0xffff_0000 | state::old_control(c) as u64,
                    4 => 0xffff_0000,
                    8 => 0xffff_ffff,
                    _ => 0,
                };
                // SAFETY: as above.
                unsafe { store(at + k, 2, v) };
            }
        }
        // SAFETY: as above.
        (0xd9, 4, Some(at)) => state::set_old_control(c, unsafe { load(at, 1) } as u16),
        // `fnstsw ax`: no error.
        (0xdf, 4, None) => write(c, Place::Reg(RAX), 1, 0),
        // `fnclex` and `fninit`.
        (0xdb, 4, None) => {
            if i.rm == Rm::Reg(3) {
                state::set_old_control(c, state::OLD_CONTROL);
            }
        }
        _ => return Some(Stop::Undefined),
    }
    None
}

fn two_bytes(c: &mut Cpu, i: &Inst) -> Option<Stop> {
    let size = i.size();
    let old = flags(c);
    match i.code {
        0x31 => {
            let now = crate::a64::interp::read_system(c, crate::a64::inst::sysreg::CNTVCT_EL0).unwrap_or(0);
            // The counter has the speed of the processor in `/proc/cpuinfo`.
            let now = now * (2_400_000_000 / crate::a64::interp::COUNTER_HZ);
            (c.x[RAX as usize], c.x[RDX as usize]) = (now & 0xffff_ffff, now >> 32);
        }
        0xa2 => identify(c),
        0xa3 | 0xab | 0xb3 | 0xbb | 0xba => {
            let by_constant = i.code == 0xba;
            let op = if by_constant { i.group() & 3 } else { i.code >> 3 & 3 };
            let all = 8 << size as i64;
            let number = if by_constant { i.imm } else { read(c, Place::Reg(i.reg), size) as i64 };
            // A number with a sign can lead to another place in memory.
            let number = (number << (64 - all)) >> (64 - all);
            let rm = match operand(c, i, size) {
                Place::Memory(at) if !by_constant => {
                    Place::Memory(at.wrapping_add((number.div_euclid(all) * (all / 8)) as u64))
                }
                other => other,
            };
            let one = 1 << number.rem_euclid(all);
            let v = match op {
                0 => read(c, rm, size),
                1 => change(c, rm, size, i.lock, |v| v | one),
                2 => change(c, rm, size, i.lock, |v| v & !one),
                _ => change(c, rm, size, i.lock, |v| v ^ one),
            };
            set_flags(c, old & !C | bit(v & one != 0, C));
        }
        0xa4 | 0xa5 | 0xac | 0xad => {
            let count = if i.code & 1 == 0 { i.imm as u8 } else { c.x[RCX as usize] as u8 };
            let n = count as u32 & if size == 3 { 63 } else { 31 };
            let (all, rm) = (8 << size as u32, operand(c, i, size));
            let other = c.x[i.reg as usize] & mask(size);
            let v = read(c, rm, size);
            if n == 0 {
                write(c, rm, size, v);
                return None;
            }
            // With 16 bits, more than all of them can go. The result is not defined then.
            let n = if n > all { n - all } else { n };
            let (r, carry) = if i.code < 0xa8 {
                let both = (v as u128) << all | other as u128;
                ((both << n >> all) as u64 & mask(size), v >> (all - n) & 1 != 0)
            } else {
                let both = (other as u128) << all | v as u128;
                ((both >> n) as u64 & mask(size), v >> (n - 1) & 1 != 0)
            };
            write(c, rm, size, r);
            let over = sign(r ^ v, size);
            set_flags(c, flags_of(r, size) | bit(carry, C) | bit(over, O));
        }
        0xc7 => return exchange_pair(c, i),
        0xae => return state_group(c, i),
        // Bytes of a vector whose mask has the highest bit.
        0xf7 => {
            let Rm::Reg(m) = i.rm else { return Some(Stop::Undefined) };
            let (v, m) = (c.v[i.reg as usize].to_le_bytes(), c.v[m as usize].to_le_bytes());
            let to = c.x[7];
            for k in (0..16).filter(|k| m[*k] >> 7 != 0) {
                // SAFETY: a fault is one of the guest, and whoever runs guest code guards against it.
                unsafe { store(to.wrapping_add(k as u64), 0, v[k] as u64) };
            }
        }
        _ => return Some(Stop::Undefined),
    }
    None
}

/// `cmpxchg8b` and `cmpxchg16b` when somebody reads flags that they keep.
fn exchange_pair(c: &mut Cpu, i: &Inst) -> Option<Stop> {
    let (Rm::Mem(m), old) = (i.rm, flags(c)) else { return Some(Stop::Undefined) };
    let at = address(c, i, m);
    let size = if i.wide { 3 } else { 2 };
    let [a, d, b, h] = [RAX, RDX, RBX, RCX].map(|r| c.x[r as usize] & mask(size));
    let step = 1 << size;
    if !at.is_multiple_of(2 * step) {
        return Some(Stop::Undefined);
    }
    // One lock for all of these, because no type of the standard library has 16 bytes.
    static ONE: parking_lot::Mutex<()> = parking_lot::const_mutex(());
    // SAFETY: a fault is one of the guest. The first access comes before the lock, so nobody leaves with it.
    let (low, high) = unsafe { (load(at, size), load(at + step, size)) };
    let is_same = {
        let _one = ONE.lock();
        // SAFETY: the memory was there a moment ago.
        unsafe {
            let same = (load(at, size), load(at + step, size)) == (a, d);
            if same {
                store(at, size, b);
                store(at + step, size, h);
            }
            same
        }
    };
    if !is_same {
        write(c, Place::Reg(RAX), size, low);
        write(c, Place::Reg(RDX), size, high);
    }
    set_flags(c, old & !Z | bit(is_same, Z));
    None
}

/// The state of the vector unit in memory.
fn state_group(c: &mut Cpu, i: &Inst) -> Option<Stop> {
    let Rm::Mem(m) = i.rm else { return Some(Stop::Undefined) };
    let at = address(c, i, m);
    const LEGACY: usize = 512;
    match i.group() {
        0 => {
            let all = state::read_extended(c);
            for (k, b) in all[..LEGACY].as_chunks::<8>().0.iter().enumerate() {
                // SAFETY: a fault is one of the guest. The copy of the state leaks at worst.
                unsafe { store(at + 8 * k as u64, 3, u64::from_le_bytes(*b)) };
            }
        }
        1 => {
            let mut all = [0u8; LEGACY + 64];
            for (k, b) in all[..LEGACY].as_chunks_mut::<8>().0.iter_mut().enumerate() {
                // SAFETY: as above.
                *b = unsafe { load(at + 8 * k as u64, 3) }.to_le_bytes();
            }
            all[LEGACY] = 3;
            state::write_extended(c, &all);
        }
        // SAFETY: as above.
        2 => state::set_control(c, unsafe { load(at, 2) } as u32),
        // SAFETY: as above.
        _ => unsafe { store(at, 2, state::control(c) as u64) },
    }
    None
}

/// `cpuid`: a processor with all that Android demands and nothing more.
fn identify(c: &mut Cpu) {
    let name = |k: usize| {
        let mut all = [0u8; 48];
        let text = b"BareAPK virtual processor";
        all[..text.len()].copy_from_slice(text);
        std::array::from_fn(|r| u32::from_le_bytes(std::array::from_fn(|b| all[16 * k + 4 * r + b])))
    };
    let page = c.x[RAX as usize] as u32;
    let [a, b, h, d] = match page {
        // "GenuineIntel", in the order of the registers.
        0 => [7, 0x756e_6547, 0x6c65_746e, 0x4965_6e69],
        // The model of `/proc/cpuinfo`, and lines of 64 bytes for the caches.
        1 => [0x0008_06e1, 8 << 8, MORE_FEATURES, FEATURES],
        0x8000_0000 => [0x8000_0008, 0, 0, 0],
        // `lahf` in 64 bits. System calls, memory without code, 64 bits.
        0x8000_0001 => [0, 0, 1, 1 << 11 | 1 << 20 | 1 << 29],
        0x8000_0002..=0x8000_0004 => name((page - 0x8000_0002) as usize),
        // Sizes of addresses.
        0x8000_0008 => [48 << 8 | 39, 0, 0, 0],
        _ => [0; 4],
    };
    for (r, v) in [(RAX, a), (RBX, b), (RCX, h), (RDX, d)] {
        c.x[r as usize] = v as u64;
    }
}

fn wide(c: &mut Cpu, i: &Inst) -> Option<Stop> {
    let s = vector(c, i);
    let d = c.v[i.reg as usize];
    let imm = i.imm as u8;
    let floats = |v: u128| -> [f32; 4] { std::array::from_fn(|k| f32::from_bits((v >> (32 * k)) as u32)) };
    let doubles = |v: u128| -> [f64; 2] { std::array::from_fn(|k| f64::from_bits((v >> (64 * k)) as u64)) };
    let new = match (i.map, i.code) {
        // The smallest number of 16 bits and its place.
        (Map::Three38, 0x41) => {
            let all: [u16; 8] = std::array::from_fn(|k| (s >> (16 * k)) as u16);
            let place = (0..8).min_by_key(|k| all[*k]).unwrap_or(0);
            all[place] as u128 | (place as u128) << 16
        }
        // Products of chosen numbers, and their sum in chosen places.
        (Map::Three3a, 0x40) => {
            let (a, b) = (floats(d), floats(s));
            let p: [f32; 4] =
                std::array::from_fn(|k| if imm >> (4 + k) & 1 != 0 { a[k] * b[k] } else { 0.0 });
            let sum = (p[0] + p[1]) + (p[2] + p[3]);
            (0..4).filter(|k| imm >> k & 1 != 0).fold(0, |v, k| v | (sum.to_bits() as u128) << (32 * k))
        }
        (Map::Three3a, 0x41) => {
            let (a, b) = (doubles(d), doubles(s));
            let p: [f64; 2] =
                std::array::from_fn(|k| if imm >> (4 + k) & 1 != 0 { a[k] * b[k] } else { 0.0 });
            let sum = p[0] + p[1];
            (0..2).filter(|k| imm >> k & 1 != 0).fold(0, |v, k| v | (sum.to_bits() as u128) << (64 * k))
        }
        // Differences of four bytes with eight places in a row.
        (Map::Three3a, 0x42) => {
            let (a, b) = (d.to_le_bytes(), s.to_le_bytes());
            let (from, with) = ((imm as usize >> 2 & 1) * 4, (imm as usize & 3) * 4);
            (0..8).fold(0, |v, k| {
                let sum: u16 = (0..4).map(|j| a[from + k + j].abs_diff(b[with + j]) as u16).sum();
                v | (sum as u128) << (16 * k)
            })
        }
        (Map::Three3a, 0x60..=0x63) => {
            texts::compare(c, i, d, s);
            return None;
        }
        // A step of the key schedule.
        (Map::Three3a, 0xdf) => {
            let word = |k: usize| ((s >> (32 * k)) as u32).to_le_bytes().map(substitute);
            let [a, b] = [1, 3].map(|k| u32::from_le_bytes(word(k)));
            let turned = |v: u32| v.rotate_right(8) ^ imm as u32;
            a as u128 | (turned(a) as u128) << 32 | (b as u128) << 64 | (turned(b) as u128) << 96
        }
        _ => return Some(Stop::Undefined),
    };
    c.v[i.reg as usize] = new;
    None
}

/// Notes the flags after a comparison of texts or numbers.
pub fn compare(size: u8, a: u64, b: u64) -> u8 {
    compute(7, size, a, b, false).1 & ALL
}

/// True for the prefix that repeats while the operands are the same, false for the other one. `None` without a prefix.
pub fn repeats(i: &Inst) -> Option<bool> {
    match i.repeat {
        Prefix::F3 => Some(true),
        Prefix::F2 => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_follow_the_manual() {
        assert_eq!(compute(0, 0, 0xff, 1, false), (0, C | P | Z));
        assert_eq!(compute(0, 0, 0x7f, 1, false), (0x80, S | O));
        assert_eq!(compute(3, 3, 0, 0, true), (u64::MAX, C | P | S));
        assert_eq!(compute(5, 2, 0x8000_0000, 1, false), (0x7fff_ffff, P | O));
        assert_eq!(shift(4, 0, 0x81, 1, 0), (2, C | O));
        assert_eq!(shift(7, 1, 0x8001, 1, 0), (0xc000, C | P | S));
        assert_eq!(shift(2, 0, 0x80, 1, 0), (0, C | O));
        assert_eq!(shift(3, 2, 1, 1, C), (0x8000_0000, C | O));
    }
}
