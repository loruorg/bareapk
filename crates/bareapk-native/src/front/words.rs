//! The bits of the A64 instructions that the code of other processors becomes.
#![allow(clippy::too_many_arguments)]

use crate::a64::decode::logical_immediate;
use crate::a64::inst::Shift;

const fn r(rd: u8, rn: u8, rm: u8) -> u32 {
    rd as u32 | (rn as u32) << 5 | (rm as u32) << 16
}

const fn shift(s: Shift) -> u32 {
    (match s {
        Shift::Lsl => 0,
        Shift::Lsr => 1,
        Shift::Asr => 2,
        Shift::Ror => 3,
    }) << 22
}

/// The zero register.
pub const ZR: u8 = 31;

/// 64 bits in the place of 32.
pub const WIDE: u32 = 1 << 31;

// Sums, with 32 bits.
pub const ADD: u32 = 0x0b00_0000;
pub const ADDS: u32 = 0x2b00_0000;
pub const SUB: u32 = 0x4b00_0000;
pub const SUBS: u32 = 0x6b00_0000;
// Logical operations.
pub const AND: u32 = 0x0a00_0000;
pub const BIC: u32 = 0x0a20_0000;
pub const ORR: u32 = 0x2a00_0000;
pub const EOR: u32 = 0x4a00_0000;
pub const ORN: u32 = 0x2a20_0000;
pub const ANDS: u32 = 0x6a00_0000;
// Three registers without a shift.
pub const ADC: u32 = 0x1a00_0000;
pub const ADCS: u32 = 0x3a00_0000;
pub const SBC: u32 = 0x5a00_0000;
pub const SBCS: u32 = 0x7a00_0000;
pub const UDIV: u32 = 0x1ac0_0800;
pub const SDIV: u32 = 0x1ac0_0c00;
pub const LSLV: u32 = 0x1ac0_2000;
pub const LSRV: u32 = 0x1ac0_2400;
pub const ASRV: u32 = 0x1ac0_2800;
pub const RORV: u32 = 0x1ac0_2c00;
// Two registers.
pub const RBIT: u32 = 0x5ac0_0000;
pub const REV16: u32 = 0x5ac0_0400;
pub const REV: u32 = 0x5ac0_0800;
pub const REV_WIDE: u32 = 0xdac0_0c00;
pub const CLZ: u32 = 0x5ac0_1000;
// Products with a sum.
pub const MADD: u32 = 0x1b00_0000;
pub const MSUB: u32 = 0x1b00_8000;
pub const SMADDL: u32 = 0x9b20_0000;
pub const SMSUBL: u32 = 0x9b20_8000;
pub const UMADDL: u32 = 0x9ba0_0000;
/// The upper half of a product of 64 bits.
pub const SMULH: u32 = 0x9b40_7c00;
pub const UMULH: u32 = 0x9bc0_7c00;

/// An operation of two registers, the second one shifted.
pub const fn shifted(op: u32, rd: u8, rn: u8, rm: u8, s: Shift, amount: u8) -> u32 {
    op | r(rd, rn, rm) | shift(s) | (amount as u32) << 10
}

pub const fn three(op: u32, rd: u8, rn: u8, rm: u8) -> u32 {
    op | r(rd, rn, rm)
}

pub const fn two(op: u32, rd: u8, rn: u8) -> u32 {
    op | r(rd, rn, 0)
}

pub const fn four(op: u32, rd: u8, rn: u8, rm: u8, ra: u8) -> u32 {
    op | r(rd, rn, rm) | (ra as u32) << 10
}

pub const fn mov(rd: u8, rm: u8) -> u32 {
    three(ORR, rd, ZR, rm)
}

/// `rd = rn - rm` with 64 bits, where the lower half of `rm` counts with its sign.
pub const fn sub_signed(rd: u8, rn: u8, rm: u8) -> u32 {
    0xcb20_c000 | r(rd, rn, rm)
}

/// A sum with a constant of 12 bits, or of 12 bits with 12 zeros behind them. `op` is one of the four sums.
pub const fn sum_imm(op: u32, rd: u8, rn: u8, v: u32) -> Option<u32> {
    let base = op & 0xe000_0000 | 0x1100_0000;
    if v < 4096 {
        Some(base | r(rd, rn, 0) | v << 10)
    } else if v & 0xfff == 0 && v < 1 << 24 {
        Some(base | r(rd, rn, 0) | 1 << 22 | (v >> 12) << 10)
    } else {
        None
    }
}

/// A logical operation with a constant, if the instruction can have it. `op` is AND, ORR, EOR or ANDS.
pub fn logic_imm(op: u32, rd: u8, rn: u8, v: u32) -> Option<u32> {
    (v != 0 && v != u32::MAX).then_some(())?;
    // The constant is a run of ones that is repeated and turned.
    let mut size = 32;
    while size > 2 {
        let half = size / 2;
        let mask = (1u64 << half) - 1;
        if (v as u64 & mask) != (v as u64 >> half & mask) {
            break;
        }
        size = half;
    }
    let mask = ((1u64 << size) - 1) as u32;
    let part = v & mask;
    let ones = part.count_ones();
    let turned = |n: u32| if n == 0 { part } else { (part >> n | part << (size - n)) & mask };
    let run = ((1u64 << ones) - 1) as u32;
    let turn = (0..size).find(|n| turned(*n) == run)?;
    let immr = (size - turn) % size;
    let imms = (!(size * 2 - 1) & 0x3f) | (ones - 1);
    debug_assert_eq!(logical_immediate(0, immr, imms, false), Some(v as u64));
    Some(op & 0x6000_0000 | 0x1200_0000 | r(rd, rn, 0) | immr << 16 | imms << 10)
}

/// The same for 32 or 64 bits, as `op` says.
pub fn logic_imm_any(op: u32, rd: u8, rn: u8, v: u64) -> Option<u32> {
    if op & WIDE == 0 || v >> 32 == v & 0xffff_ffff {
        // A pattern that repeats is the same for both sizes.
        return logic_imm(op, rd, rn, v as u32).map(|w| w | op & WIDE);
    }
    let ones = v.count_ones();
    let run = u64::MAX.checked_shr(64 - ones)?;
    let turn = (0..64).find(|n| v.rotate_right(*n) == run)?;
    let immr = (64 - turn) % 64;
    debug_assert_eq!(logical_immediate(1, immr, ones - 1, true), Some(v));
    Some(op & 0xe000_0000 | 0x1240_0000 | r(rd, rn, 0) | immr << 16 | (ones - 1) << 10)
}

pub const fn ubfm(rd: u8, rn: u8, immr: u8, imms: u8) -> u32 {
    0x5300_0000 | r(rd, rn, 0) | (immr as u32) << 16 | (imms as u32) << 10
}

pub const fn sbfm(rd: u8, rn: u8, immr: u8, imms: u8) -> u32 {
    0x1300_0000 | r(rd, rn, 0) | (immr as u32) << 16 | (imms as u32) << 10
}

pub const fn bfm(rd: u8, rn: u8, immr: u8, imms: u8) -> u32 {
    0x3300_0000 | r(rd, rn, 0) | (immr as u32) << 16 | (imms as u32) << 10
}

/// Bits `lsb` and up, `width` of them, without a sign.
pub const fn ubfx(rd: u8, rn: u8, lsb: u8, width: u8) -> u32 {
    ubfm(rd, rn, lsb, lsb + width - 1)
}

pub const fn sbfx(rd: u8, rn: u8, lsb: u8, width: u8) -> u32 {
    sbfm(rd, rn, lsb, lsb + width - 1)
}

/// Puts the lowest bits of `rn` into `rd` at `lsb`.
pub const fn bfi(rd: u8, rn: u8, lsb: u8, width: u8) -> u32 {
    bfm(rd, rn, (32 - lsb) % 32, width - 1)
}

/// The three with registers of 64 bits.
pub const fn ubfx_wide(rd: u8, rn: u8, lsb: u8, width: u8) -> u32 {
    0xd340_0000 | r(rd, rn, 0) | (lsb as u32) << 16 | (lsb as u32 + width as u32 - 1) << 10
}

pub const fn sbfx_wide(rd: u8, rn: u8, lsb: u8, width: u8) -> u32 {
    0x9340_0000 | r(rd, rn, 0) | (lsb as u32) << 16 | (lsb as u32 + width as u32 - 1) << 10
}

pub const fn bfi_wide(rd: u8, rn: u8, lsb: u8, width: u8) -> u32 {
    0xb340_0000 | r(rd, rn, 0) | ((64 - lsb as u32) % 64) << 16 | (width as u32 - 1) << 10
}

/// `n` places to the right of `hi:lo`.
pub const fn extract(wide: bool, rd: u8, hi: u8, lo: u8, n: u8) -> u32 {
    let word = if wide { 0x93c0_0000 } else { 0x1380_0000 };
    word | r(rd, hi, lo) | (n as u32) << 10
}

/// `rd = rm` turned to the right.
pub const fn ror(rd: u8, rm: u8, n: u8) -> u32 {
    0x1380_0000 | r(rd, rm, rm) | (n as u32) << 10
}

/// Shifts 64 bits to the right.
pub const fn lsr_wide(rd: u8, rn: u8, n: u8) -> u32 {
    0xd340_fc00 | r(rd, rn, 0) | (n as u32) << 16
}

pub const fn asr_wide(rd: u8, rn: u8, n: u8) -> u32 {
    0x9340_fc00 | r(rd, rn, 0) | (n as u32) << 16
}

/// The lower half with its sign, as 64 bits.
pub const fn sxtw(rd: u8, rn: u8) -> u32 {
    0x9340_7c00 | r(rd, rn, 0)
}

pub const fn csel(rd: u8, rn: u8, rm: u8, cond: u8) -> u32 {
    0x1a80_0000 | r(rd, rn, rm) | (cond as u32) << 12
}

pub const fn csinc(rd: u8, rn: u8, rm: u8, cond: u8) -> u32 {
    csel(rd, rn, rm, cond) | 1 << 10
}

/// One when the condition is true, else zero.
pub const fn cset(rd: u8, cond: u8) -> u32 {
    csinc(rd, ZR, ZR, cond ^ 1)
}

/// Compares with a small constant, or with its negative, if a condition is true. Else the flags become `nzcv`.
pub const fn compare_if(wide: bool, negative: bool, rn: u8, imm: u8, nzcv: u8, cond: u8) -> u32 {
    let word = if negative { 0x3a40_0800 } else { 0x7a40_0800 } | (wide as u32) << 31;
    word | (imm as u32) << 16 | (cond as u32) << 12 | (rn as u32) << 5 | nzcv as u32
}

/// Compares 64 bits with the lower half of a register and its sign.
pub const fn compare_signed(rn: u8, rm: u8) -> u32 {
    0xeb20_c000 | r(ZR, rn, rm)
}

pub const fn mov_wide(rd: u8, rm: u8) -> u32 {
    mov(rd, rm) | WIDE
}

pub const fn read_system(rt: u8, reg: u16) -> u32 {
    0xd530_0000 | (reg as u32 & 0x7fff) << 5 | rt as u32
}

pub const fn write_system(rt: u8, reg: u16) -> u32 {
    0xd510_0000 | (reg as u32 & 0x7fff) << 5 | rt as u32
}

pub const DMB: u32 = 0xd503_3bbf;
pub const DMB_LOAD: u32 = 0xd503_39bf;
pub const DMB_STORE: u32 = 0xd503_3abf;
pub const CLREX: u32 = 0xd503_3f5f;
pub const YIELD: u32 = 0xd503_203f;

/// The shortest way to a constant of 32 bits.
pub fn constant(rd: u8, v: u32, out: &mut impl FnMut(u32)) {
    let (low, high) = (v & 0xffff, v >> 16);
    if high == 0 {
        out(0x5280_0000 | low << 5 | rd as u32);
    } else if low == 0 {
        out(0x52a0_0000 | high << 5 | rd as u32);
    } else if high == 0xffff {
        out(0x1280_0000 | (!low & 0xffff) << 5 | rd as u32);
    } else if low == 0xffff {
        out(0x12a0_0000 | (!high & 0xffff) << 5 | rd as u32);
    } else {
        out(0x5280_0000 | low << 5 | rd as u32);
        out(0x72a0_0000 | high << 5 | rd as u32);
    }
}

/// The shortest way to a constant of 64 bits.
pub fn constant_wide(rd: u8, v: u64, out: &mut impl FnMut(u32)) {
    if v >> 32 == 0 {
        return constant(rd, v as u32, out);
    }
    let part = |n: u32| (v >> (16 * n)) as u32 & 0xffff;
    let (zeros, ones) =
        (0..4).fold((0, 0), |(z, o), n| (z + (part(n) == 0) as u32, o + (part(n) == 0xffff) as u32));
    // Parts that the first instruction gives already.
    let usual = if ones > zeros { 0xffff } else { 0 };
    let first = (0..4).find(|n| part(*n) != usual).unwrap_or(0);
    let start =
        if usual == 0 { 0xd280_0000 | part(first) << 5 } else { 0x9280_0000 | (part(first) ^ 0xffff) << 5 };
    out(start | first << 21 | rd as u32);
    for n in first + 1..4 {
        if part(n) != usual {
            out(0xf280_0000 | n << 21 | part(n) << 5 | rd as u32);
        }
    }
}

/// A load or store of general registers with the distance `imm`. `size` is the logarithm of the bytes, `op` 0 for a store,
/// 1 for a load, 3 for a load with a sign to 32 bits. `None` when the distance does not fit.
pub const fn mem(size: u8, op: u8, rt: u8, rn: u8, imm: i32) -> Option<u32> {
    let head = (size as u32) << 30 | (op as u32) << 22 | r(rt, rn, 0);
    any_mem(0x3800_0000 | head, size, imm)
}

/// The same for the registers with vectors. `size` is up to 4.
pub const fn mem_vector(size: u8, load: bool, rt: u8, rn: u8, imm: i32) -> Option<u32> {
    let op = (size as u32 >> 2) << 1 | load as u32;
    let head = (size as u32 & 3) << 30 | op << 22 | r(rt, rn, 0);
    any_mem(0x3c00_0000 | head, size, imm)
}

const fn any_mem(head: u32, size: u8, imm: i32) -> Option<u32> {
    if imm >= 0 && imm & ((1 << size) - 1) == 0 && imm >> size < 4096 {
        Some(head | 1 << 24 | ((imm >> size) as u32) << 10)
    } else if imm >= -256 && imm < 256 {
        Some(head | (imm as u32 & 0x1ff) << 12)
    } else {
        None
    }
}

/// The same at `rn + rm`, all 64 bits of both.
pub const fn mem_index(size: u8, op: u8, rt: u8, rn: u8, rm: u8) -> u32 {
    0x3820_6800 | (size as u32) << 30 | (op as u32) << 22 | r(rt, rn, rm)
}

/// The same where `rm` counts elements when `scaled`.
pub const fn mem_index_by(size: u8, op: u8, rt: u8, rn: u8, rm: u8, scaled: bool) -> u32 {
    mem_index(size, op, rt, rn, rm) | (scaled as u32) << 12
}

/// A load that no later access may overtake, and a store that comes behind all earlier ones.
pub const fn load_acquire(size: u8, rt: u8, rn: u8) -> u32 {
    0x38bf_c000 | (size as u32) << 30 | r(rt, rn, 0)
}

pub const fn store_release(size: u8, rt: u8, rn: u8) -> u32 {
    0x089f_fc00 | (size as u32) << 30 | r(rt, rn, 0)
}

/// Stores a register below the stack pointer of x86-64 and moves that, and the opposite.
pub const fn push(rt: u8) -> u32 {
    0xf81f_8c00 | r(rt, 4, 0)
}

pub const fn pop(rt: u8) -> u32 {
    0xf840_8400 | r(rt, 4, 0)
}

/// Two words at once. `None` when the distance does not fit.
pub const fn pair(load: bool, rt: u8, rt2: u8, rn: u8, imm: i32) -> Option<u32> {
    if imm % 4 != 0 || imm < -256 || imm > 252 {
        return None;
    }
    Some(
        0x2900_0000
            | (load as u32) << 22
            | ((imm / 4) as u32 & 0x7f) << 15
            | (rt2 as u32) << 10
            | r(rt, rn, 0),
    )
}

/// Loads for the exclusive access. `pair` takes two words.
pub const fn load_exclusive(size: u8, pair: bool, rt: u8, rt2: u8, rn: u8) -> u32 {
    let (size, pair) = if pair { (2, 1 << 21) } else { (size, 0) };
    0x0840_0000 | (size as u32) << 30 | 31 << 16 | pair | (rt2 as u32) << 10 | r(rt, rn, 0)
}

pub const fn store_exclusive(size: u8, pair: bool, rs: u8, rt: u8, rt2: u8, rn: u8) -> u32 {
    let (size, pair) = if pair { (2, 1 << 21) } else { (size, 0) };
    0x0800_0000 | (size as u32) << 30 | pair | (rt2 as u32) << 10 | r(rt, rn, rs)
}

/// An exchange with memory in one step.
pub const fn swap(size: u8, rs: u8, rt: u8, rn: u8) -> u32 {
    0x3820_8000 | (size as u32) << 30 | 3 << 22 | r(rt, rn, rs)
}

/// An operation on memory in one step, which gives the old value: 0 adds, 1 clears bits, 2 turns them around, 3 sets them.
pub const fn fetch(op: u32, size: u8, rs: u8, rt: u8, rn: u8) -> u32 {
    0x38e0_0000 | (size as u32) << 30 | op << 12 | r(rt, rn, rs)
}

/// Writes `rt` when the memory has the value of `rs`, which gets the old one.
pub const fn compare_and_swap(size: u8, rs: u8, rt: u8, rn: u8) -> u32 {
    0x08e0_fc00 | (size as u32) << 30 | r(rt, rn, rs)
}

/// The same with pairs of registers.
pub const fn compare_and_swap_pair(wide: bool, rs: u8, rt: u8, rn: u8) -> u32 {
    0x0860_fc00 | (wide as u32) << 30 | r(rt, rn, rs)
}

/// The checksum with the polynomial of Castagnoli, with a number of the size.
pub const fn checksum(size: u8, rd: u8, rn: u8, rm: u8) -> u32 {
    0x1ac0_5000 | ((size == 3) as u32) << 31 | (size as u32) << 10 | r(rd, rn, rm)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::a64::decode::decode;
    use crate::a64::inst::*;

    #[test]
    fn words_mean_what_their_names_say() {
        let sum = sum_imm(SUBS, 1, 2, 4095).unwrap();
        let want = Inst::AddImm { sf: false, sub: true, flags: true, rd: 1, rn: 2, imm: 4095 };
        assert_eq!(decode(sum), want);
        let want = Inst::AddImm { sf: false, sub: false, flags: false, rd: 1, rn: 2, imm: 0x5000 };
        assert_eq!((decode(sum_imm(ADD, 1, 2, 0x5000).unwrap()), sum_imm(ADD, 1, 2, 0x5001)), (want, None));
        for v in [1, 0xff, 0x00ff_00ff, 0x8000_0001, 0xf0f0_f0f0, 0xaaaa_aaaa, 0xffff_fffe, 0x3fc0] {
            let want = Inst::LogicImm { sf: false, op: Logic::Eor, rd: 3, rn: 4, imm: v as u64 };
            assert_eq!(decode(logic_imm(EOR, 3, 4, v).unwrap()), want, "{v:#x}");
        }
        assert_eq!((logic_imm(AND, 0, 0, 5), logic_imm(AND, 0, 0, 0)), (None, None));
        let want =
            Inst::LoadImm { size: 1, op: Access::LoadS32, rt: 1, rn: 2, imm: -4, index: Index::Offset };
        assert_eq!(decode(mem(1, 3, 1, 2, -4).unwrap()), want);
        let want =
            Inst::LoadReg { size: 2, op: Access::Load, rt: 1, rn: 27, rm: 3, ext: Extend::Uxtx, amount: 0 };
        assert_eq!(decode(mem_index(2, 1, 1, 27, 3)), want);
        assert_eq!(decode(read_system(3, sysreg::NZCV)), Inst::Mrs { rt: 3, reg: sysreg::NZCV });
        assert_eq!(decode(write_system(3, sysreg::NZCV)), Inst::Msr { rt: 3, reg: sysreg::NZCV });
        let want = Inst::LoadExclusive { size: 2, pair: true, acquire: false, rt: 1, rt2: 2, rn: 3 };
        assert_eq!(decode(load_exclusive(3, true, 1, 2, 3)), want);
    }
}
