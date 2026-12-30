//! The bits of the vector instructions of A64 that the code of other processors becomes. All work on 16 bytes if nothing else
//! is said. `size` is the logarithm of the bytes of a lane.

use super::words::{three, two};

pub const V_AND: u32 = 0x4e20_1c00;
/// `rn` without the bits of `rm`.
pub const V_BIC: u32 = 0x4e60_1c00;
pub const V_ORR: u32 = 0x4ea0_1c00;
pub const V_EOR: u32 = 0x6e20_1c00;
/// Takes `rn` where the result has ones, else `rm`.
pub const V_BSL: u32 = 0x6e60_1c00;
pub const AESE: u32 = 0x4e28_4800;
pub const AESD: u32 = 0x4e28_5800;
pub const AESMC: u32 = 0x4e28_6800;
pub const AESIMC: u32 = 0x4e28_7800;
/// The product of two numbers of 64 bits without carries.
pub const PMULL: u32 = 0x0ee0_e000;

// Numbers of operations with three vectors of the same kind.
pub const VADD: u32 = 0x10;
pub const VMUL: u32 = 0x13;
pub const CMGT: u32 = 0x06;
pub const CMEQ: u32 = 0x11;
pub const ADD_LIMIT: u32 = 0x01;
pub const SUB_LIMIT: u32 = 0x05;
pub const VMAX: u32 = 0x0c;
pub const VMIN: u32 = 0x0d;
/// To the left by the numbers of `rm`, to the right when those are negative.
pub const SHIFT_BY: u32 = 0x08;
pub const ADD_PAIRS: u32 = 0x17;
pub const MAX_PAIRS: u32 = 0x14;
pub const MIDDLE: u32 = 0x02;
pub const DISTANCE: u32 = 0x0e;

/// An operation of integers. With the first flag it is the one without signs, or another one.
pub const fn same(u: bool, size: u8, op: u32, rd: u8, rn: u8, rm: u8) -> u32 {
    three(0x4e20_0400 | (u as u32) << 29 | (size as u32) << 22 | op << 11, rd, rn, rm)
}

// Operations of numbers with a point.
pub const FADD: u32 = 0x4e20_d400;
pub const FSUB: u32 = 0x4ea0_d400;
pub const FMUL: u32 = 0x6e20_dc00;
pub const FDIV: u32 = 0x6e20_fc00;
pub const FADDP: u32 = 0x6e20_d400;
pub const FCMEQ: u32 = 0x4e20_e400;
pub const FCMGE: u32 = 0x6e20_e400;
pub const FCMGT: u32 = 0x6ea0_e400;

pub const fn float(op: u32, double: bool, rd: u8, rn: u8, rm: u8) -> u32 {
    three(op | (double as u32) << 22, rd, rn, rm)
}

/// One of the first four on a single number.
pub const fn float_alone(op: u32, double: bool, rd: u8, rn: u8, rm: u8) -> u32 {
    let word = match op {
        FADD => 0x1e20_2800,
        FSUB => 0x1e20_3800,
        FMUL => 0x1e20_0800,
        _ => 0x1e20_1800,
    };
    three(word | (double as u32) << 22, rd, rn, rm)
}

pub const fn square_root(double: bool, alone: bool, rd: u8, rn: u8) -> u32 {
    two(if alone { 0x1e21_c000 } else { 0x6ea1_f800 } | (double as u32) << 22, rd, rn)
}

/// Rounds to a whole number: 0 to the nearest, 1 down, 2 up, 3 to zero, 4 as the control register says.
pub const fn round(double: bool, how: u8, rd: u8, rn: u8) -> u32 {
    let word = [0x4e21_8800, 0x4e21_9800, 0x4ea1_8800, 0x4ea1_9800, 0x6ea1_9800][how as usize];
    two(word | (double as u32) << 22, rd, rn)
}

pub const fn round_alone(double: bool, how: u8, rd: u8, rn: u8) -> u32 {
    let word = [0x1e24_4000, 0x1e25_4000, 0x1e24_c000, 0x1e25_c000, 0x1e27_c000][how as usize];
    two(word | (double as u32) << 22, rd, rn)
}

/// Sets the flags. `loud` notes every NaN as an error.
pub const fn compare(double: bool, loud: bool, rn: u8, rm: u8) -> u32 {
    three(0x1e20_2000 | (double as u32) << 22 | (loud as u32) << 4, 0, rn, rm)
}

/// Two numbers of 32 bits as numbers of 64.
pub const fn longer(rd: u8, rn: u8) -> u32 {
    two(0x0e61_7800, rd, rn)
}

/// The opposite, with zeros above.
pub const fn shorter(rd: u8, rn: u8) -> u32 {
    two(0x0e61_6800, rd, rn)
}

/// One number with the other size. `double` is that of the source.
pub const fn change_alone(double: bool, rd: u8, rn: u8) -> u32 {
    two(if double { 0x1e62_4000 } else { 0x1e22_c000 }, rd, rn)
}

pub const fn from_int(wide: bool, double: bool, vd: u8, rn: u8) -> u32 {
    two(0x1e22_0000 | (wide as u32) << 31 | (double as u32) << 22, vd, rn)
}

/// Without the fraction, and the nearest that fits.
pub const fn to_int_alone(wide: bool, double: bool, rd: u8, vn: u8) -> u32 {
    two(0x1e38_0000 | (wide as u32) << 31 | (double as u32) << 22, rd, vn)
}

pub const fn int_to_float(double: bool, rd: u8, rn: u8) -> u32 {
    two(0x4e21_d800 | (double as u32) << 22, rd, rn)
}

pub const fn to_int_vector(double: bool, rd: u8, rn: u8) -> u32 {
    two(0x4ea1_b800 | (double as u32) << 22, rd, rn)
}

/// 1.0 in four lanes.
pub const fn ones(rd: u8) -> u32 {
    0x4f03_f600 | rd as u32
}

// Constants and copies.

pub const fn copy(rd: u8, rn: u8) -> u32 {
    three(V_ORR, rd, rn, rn)
}

pub const fn clear(rd: u8) -> u32 {
    0x6f00_e400 | rd as u32
}

pub const fn invert(rd: u8, rn: u8) -> u32 {
    two(0x6e20_5800, rd, rn)
}

const fn constant(word: u32, rd: u8, v: u8) -> u32 {
    word | (v as u32 >> 5) << 16 | (v as u32 & 31) << 5 | rd as u32
}

pub const fn all_bytes(rd: u8, v: u8) -> u32 {
    constant(0x4f00_e400, rd, v)
}

/// A constant in the highest byte of four lanes, with zeros below.
pub const fn high_byte(rd: u8, v: u8) -> u32 {
    constant(0x4f00_6400, rd, v)
}

/// The lower half, with zeros above.
pub const fn low_half(rd: u8, rn: u8) -> u32 {
    two(0x1e60_4000, rd, rn)
}

const fn place(size: u8, lane: u8) -> u32 {
    ((lane as u32) << (size + 1) | 1 << size) << 16
}

/// Copies a lane into another one.
pub const fn insert(size: u8, rd: u8, lane: u8, rn: u8, from: u8) -> u32 {
    two(0x6e00_0400 | place(size, lane) | ((from as u32) << size) << 11, rd, rn)
}

/// Copies a lane into all.
pub const fn repeat(size: u8, rd: u8, rn: u8, lane: u8) -> u32 {
    two(0x4e00_0400 | place(size, lane), rd, rn)
}

/// Copies a lane into the lowest one, with zeros above.
pub const fn pick(size: u8, rd: u8, rn: u8, lane: u8) -> u32 {
    two(0x5e00_0400 | place(size, lane), rd, rn)
}

/// A lane as a number without a sign, and the opposite.
pub const fn to_general(size: u8, rd: u8, vn: u8, lane: u8) -> u32 {
    two(0x0e00_3c00 | ((size == 3) as u32) << 30 | place(size, lane), rd, vn)
}

pub const fn from_general(size: u8, vd: u8, lane: u8, rn: u8) -> u32 {
    two(0x4e00_1c00 | place(size, lane), vd, rn)
}

/// A general register into the lowest lane, with zeros above, and back.
pub const fn to_vector(wide: bool, vd: u8, rn: u8) -> u32 {
    two(if wide { 0x9e67_0000 } else { 0x1e27_0000 }, vd, rn)
}

pub const fn from_vector(wide: bool, rd: u8, vn: u8) -> u32 {
    two(if wide { 0x9e66_0000 } else { 0x1e26_0000 }, rd, vn)
}

// Places.

/// Lanes of both in turns, from their lower or upper halves.
pub const fn zip(high: bool, size: u8, rd: u8, rn: u8, rm: u8) -> u32 {
    three(0x4e00_3800 | (high as u32) << 14 | (size as u32) << 22, rd, rn, rm)
}

/// All even or all odd lanes, those of `rn` first.
pub const fn unzip(odd: bool, size: u8, rd: u8, rn: u8, rm: u8) -> u32 {
    three(0x4e00_1800 | (odd as u32) << 14 | (size as u32) << 22, rd, rn, rm)
}

/// The even or odd lanes of both in turns.
pub const fn transpose(odd: bool, size: u8, rd: u8, rn: u8, rm: u8) -> u32 {
    three(0x4e00_2800 | (odd as u32) << 14 | (size as u32) << 22, rd, rn, rm)
}

/// 16 bytes from byte `n` of `rm:rn` on.
pub const fn join(rd: u8, rn: u8, rm: u8, n: u8) -> u32 {
    three(0x6e00_0000 | (n as u32) << 11, rd, rn, rm)
}

/// Bytes of `rn` by the numbers in `rm`, and zero for a number above 15.
pub const fn look_up(rd: u8, rn: u8, rm: u8) -> u32 {
    three(0x4e00_0000, rd, rn, rm)
}

// Shifts.

pub const fn shift_right(signed: bool, size: u8, rd: u8, rn: u8, n: u8) -> u32 {
    let word = if signed { 0x4f00_0400 } else { 0x6f00_0400 };
    two(word | ((16 << size) - n as u32) << 16, rd, rn)
}

/// Shifts without a sign, and adds the result.
pub const fn shift_right_add(size: u8, rd: u8, rn: u8, n: u8) -> u32 {
    two(0x6f00_1400 | ((16 << size) - n as u32) << 16, rd, rn)
}

pub const fn shift_left(size: u8, rd: u8, rn: u8, n: u8) -> u32 {
    two(0x4f00_5400 | ((8 << size) + n as u32) << 16, rd, rn)
}

// Other sizes.

/// Lanes of the lower or upper half with twice the size.
pub const fn widen(signed: bool, size: u8, high: bool, rd: u8, rn: u8) -> u32 {
    let word = if signed { 0x0f00_a400 } else { 0x2f00_a400 };
    two(word | (high as u32) << 30 | (8 << size) << 16, rd, rn)
}

/// The lower half of each lane. `size` is that of the results.
pub const fn narrow(size: u8, rd: u8, rn: u8) -> u32 {
    two(0x0e21_2800 | (size as u32) << 22, rd, rn)
}

/// The nearest number that fits, into the lower or upper half. The operands have signs.
pub const fn narrow_limit(unsigned: bool, size: u8, high: bool, rd: u8, rn: u8) -> u32 {
    let word = if unsigned { 0x2e21_2800 } else { 0x0e21_4800 };
    two(word | (high as u32) << 30 | (size as u32) << 22, rd, rn)
}

/// The same for operands without a sign, into the lower half.
pub const fn narrow_limit_unsigned(size: u8, rd: u8, rn: u8) -> u32 {
    two(0x2e21_4800 | (size as u32) << 22, rd, rn)
}

/// Lanes of 32 bits less their lowest 15, rounded, as lanes of 16.
pub const fn narrow_rounded(rd: u8, rn: u8, high: bool) -> u32 {
    two(0x0f00_8c00 | (high as u32) << 30 | (32 - 15) << 16, rd, rn)
}

/// Products with twice the size of the lanes of the lower or upper halves.
pub const fn product(signed: bool, size: u8, high: bool, rd: u8, rn: u8, rm: u8) -> u32 {
    let word = if signed { 0x0e20_c000 } else { 0x2e20_c000 };
    three(word | (high as u32) << 30 | (size as u32) << 22, rd, rn, rm)
}

/// Sums of two lanes next to each other with twice the size.
pub const fn sum_of_pairs(size: u8, rd: u8, rn: u8) -> u32 {
    two(0x6e20_2800 | (size as u32) << 22, rd, rn)
}

// One operand.

pub const fn negate(size: u8, rd: u8, rn: u8) -> u32 {
    two(0x6e20_b800 | (size as u32) << 22, rd, rn)
}

pub const fn absolute(size: u8, rd: u8, rn: u8) -> u32 {
    two(0x4e20_b800 | (size as u32) << 22, rd, rn)
}

/// Ones in the lanes that are negative, and in those that are zero.
pub const fn is_negative(size: u8, rd: u8, rn: u8) -> u32 {
    two(0x4e20_a800 | (size as u32) << 22, rd, rn)
}

pub const fn is_zero(size: u8, rd: u8, rn: u8) -> u32 {
    two(0x4e20_9800 | (size as u32) << 22, rd, rn)
}

/// The ones of each byte of the lower half, and the sum of these bytes.
pub const fn count_ones(r: u8) -> u32 {
    two(0x0e20_5800, r, r)
}

pub const fn sum_of_bytes(r: u8) -> u32 {
    two(0x0e31_b800, r, r)
}

/// A load or store at `rn + rm`, where `rm` counts elements when `scaled`. `size` is up to 4.
pub const fn vector_index(size: u8, load: bool, rt: u8, rn: u8, rm: u8, scaled: bool) -> u32 {
    let op = (size as u32 >> 2) << 1 | load as u32;
    let head = (size as u32 & 3) << 30 | op << 22;
    three(0x3c20_6800 | head | (scaled as u32) << 12, rt, rn, rm)
}
