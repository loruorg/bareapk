//! Operations on numbers with a point and on vectors.
//!
//! These compute when no rule but the usual ones applies. Everything else, and every result that is no normal number, goes the
//! long way.

use super::super::super::cpu::{Cpu, FPCR_MASK, FPSR_IXC};
use super::super::memory::{read_at, write_at};
use super::*;

/// No bit is set that changes how these compute.
#[inline(always)]
fn usual(c: &Cpu) -> bool {
    c.fpcr & FPCR_MASK == 0
}

/// The same, and the program has a note already that some result was not exact. The note stays until the program clears it, so
/// nobody has to find out whether one more is.
#[inline(always)]
fn noted(c: &Cpu) -> bool {
    usual(c) && c.fpsr & FPSR_IXC != 0
}

/// The kinds of numbers, with what these operations need of them.
trait Float: Copy + PartialOrd + std::ops::Neg<Output = Self> {
    const ZERO: Self;
    fn of(bits: u128) -> Self;
    fn bits(self) -> u128;
    /// A number that is large enough to have come out without another flag than "not exact".
    fn is_plain(self) -> bool;
    fn fused(self, by: Self, sum: Self) -> Self;
    fn root(self) -> Self;
}

macro_rules! float {
    ($float:ident, $int:ident) => {
        impl Float for $float {
            const ZERO: $float = 0.0;
            #[inline(always)]
            fn of(bits: u128) -> $float {
                $float::from_bits(bits as $int)
            }
            #[inline(always)]
            fn bits(self) -> u128 {
                self.to_bits() as u128
            }
            #[inline(always)]
            fn is_plain(self) -> bool {
                self.abs() > $float::MIN_POSITIVE && self.is_finite()
            }
            #[inline(always)]
            fn fused(self, by: $float, sum: $float) -> $float {
                self.mul_add(by, sum)
            }
            #[inline(always)]
            fn root(self) -> $float {
                self.sqrt()
            }
        }
    };
}

float!(f64, u64);
float!(f32, u32);

#[inline(always)]
fn read<F: Float>(c: &Cpu, r: u8) -> F {
    F::of(c.v[(r & 31) as usize])
}

#[inline(always)]
fn write<F: Float>(c: &mut Cpu, r: u8, v: F) {
    c.v[(r & 31) as usize] = v.bits();
}

macro_rules! sums {
    ($($name:ident, $float:ty, |$x:ident, $y:ident| $value:expr, $zero:expr, |$r:ident| $rest:expr;)*) => {$(
        fn $name(c: &mut Cpu, o: &Op) -> End {
            let ($x, $y) = (read::<$float>(c, o.b), read::<$float>(c, o.c));
            let $r: $float = $value;
            if !usual(c) || !($r.is_plain() || $r == 0.0 && $zero) {
                return other(c, o);
            }
            if c.fpsr & FPSR_IXC == 0 && $rest != 0.0 {
                c.fpsr |= FPSR_IXC;
            }
            write(c, o.a, $r);
            next(c, o)
        }
    )*};
}

sums! {
    add_double, f64, |x, y| x + y, true, |r| lost(x, y, r);
    sub_double, f64, |x, y| x - y, true, |r| lost(x, -y, r);
    mul_double, f64, |x, y| x * y, x == 0.0 || y == 0.0, |r| x.mul_add(y, -r);
    add_float, f32, |x, y| x + y, true, |r| lost(x as f64, y as f64, r as f64);
    sub_float, f32, |x, y| x - y, true, |r| lost(x as f64, -y as f64, r as f64);
    mul_float, f32, |x, y| x * y, x == 0.0 || y == 0.0, |r| x as f64 * y as f64 - r as f64;
}

/// What the rounded sum `r` of two numbers lacks.
fn lost(x: f64, y: f64, r: f64) -> f64 {
    let part = r - x;
    (x - (r - part)) + (y - part)
}

fn div_double(c: &mut Cpu, o: &Op) -> End {
    let (x, y) = (read::<f64>(c, o.b), read::<f64>(c, o.c));
    quotient(c, o, x / y, x == 0.0 && y != 0.0)
}

fn div_float(c: &mut Cpu, o: &Op) -> End {
    let (x, y) = (read::<f32>(c, o.b), read::<f32>(c, o.c));
    quotient(c, o, x / y, x == 0.0 && y != 0.0)
}

#[inline(always)]
fn quotient<F: Float>(c: &mut Cpu, o: &Op, r: F, zero: bool) -> End {
    if !noted(c) || !(r.is_plain() || r == F::ZERO && zero) {
        return other(c, o);
    }
    write(c, o.a, r);
    next(c, o)
}

fn root<F: Float>(c: &mut Cpu, o: &Op) -> End {
    let x = read::<F>(c, o.b);
    if !noted(c) || !x.is_plain() || x < F::ZERO {
        return other(c, o);
    }
    write(c, o.a, x.root());
    next(c, o)
}

/// A product and a sum with one rounding. The product or the third number can have the other sign.
fn fused<F: Float, const PRODUCT: bool, const SUM: bool>(c: &mut Cpu, o: &Op) -> End {
    let (x, y, sum) = (read::<F>(c, o.b), read::<F>(c, o.c), read::<F>(c, o.d));
    let r = if PRODUCT { -x } else { x }.fused(y, if SUM { -sum } else { sum });
    if !noted(c) || !r.is_plain() {
        return other(c, o);
    }
    write(c, o.a, r);
    next(c, o)
}

/// `ZERO`: with zero in the place of the second number.
fn compare<F: Float, const ZERO: bool>(c: &mut Cpu, o: &Op) -> End {
    let (x, y) = (read::<F>(c, o.b), if ZERO { F::ZERO } else { read::<F>(c, o.c) });
    // Without an order, one is no number, and that can be an error.
    let flags = match x.partial_cmp(&y) {
        Some(std::cmp::Ordering::Equal) => 6,
        Some(std::cmp::Ordering::Less) => 8,
        Some(std::cmp::Ordering::Greater) => 2,
        None => return other(c, o),
    };
    if !usual(c) {
        return other(c, o);
    }
    c.nzcv = flags << 28;
    next(c, o)
}

const COPY: u8 = 0;
const POSITIVE: u8 = 1;
const OPPOSITE: u8 = 2;

fn sign<F: Float, const HOW: u8>(c: &mut Cpu, o: &Op) -> End {
    let v = c.v[(o.b & 31) as usize];
    let sign = (-F::ZERO).bits();
    // Everything above the number becomes zero.
    let v = v & (sign | (sign - 1));
    c.v[(o.a & 31) as usize] = match HOW {
        COPY => v,
        POSITIVE => v & !sign,
        _ => v ^ sign,
    };
    next(c, o)
}

fn choose_number<F: Float>(c: &mut Cpu, o: &Op) -> End {
    let r = if holds(c, o) { o.b } else { o.c };
    c.v[(o.a & 31) as usize] = read::<F>(c, r).bits();
    next(c, o)
}

/// A constant, in both halves with `TWICE`.
fn fill<const TWICE: bool>(c: &mut Cpu, o: &Op) -> End {
    c.v[(o.a & 31) as usize] = o.v as u128 | if TWICE { (o.v as u128) << 64 } else { 0 };
    next(c, o)
}

fn from_general<const W: bool>(c: &mut Cpu, o: &Op) -> End {
    let v = get(c, o.b);
    c.v[(o.a & 31) as usize] = if W { v } else { v as u32 as u64 } as u128;
    next(c, o)
}

fn to_general<const W: bool>(c: &mut Cpu, o: &Op) -> End {
    let v = c.v[(o.b & 31) as usize] as u64;
    put::<W>(c, o.a, v);
    next(c, o)
}

fn from_int<const W: bool, const SIGNED: bool, const DOUBLE: bool>(c: &mut Cpu, o: &Op) -> End {
    // A number of 32 bits fits.
    if !(DOUBLE && !W || noted(c)) {
        return other(c, o);
    }
    let v = get(c, o.b);
    macro_rules! number {
        ($float:ty) => {
            match (W, SIGNED) {
                (true, true) => v as i64 as $float,
                (true, false) => v as $float,
                (false, true) => v as i32 as $float,
                (false, false) => v as u32 as $float,
            }
        };
    }
    c.v[(o.a & 31) as usize] = if DOUBLE { number!(f64).bits() } else { number!(f32).bits() };
    next(c, o)
}

/// Without the part behind the point.
fn to_int<const W: bool, const SIGNED: bool, const DOUBLE: bool>(c: &mut Cpu, o: &Op) -> End {
    let x = if DOUBLE { read::<f64>(c, o.b) } else { read::<f32>(c, o.b) as f64 };
    let (low, high) = match (W, SIGNED) {
        (true, true) => (-9.2e18, 9.2e18),
        (true, false) => (-0.5, 1.8e19),
        (false, true) => (-2147483648.5, 2147483647.5),
        (false, false) => (-0.5, 4294967295.5),
    };
    let is_inside = x > low && x < high;
    if !is_inside || !usual(c) || c.fpsr & FPSR_IXC == 0 && x.trunc() != x {
        return other(c, o);
    }
    put::<W>(c, o.a, if SIGNED { x as i64 as u64 } else { x as u64 });
    next(c, o)
}

// Vectors.

const ADD: u8 = 0;
const SUB: u8 = 1;
const MUL: u8 = 2;
const DIV: u8 = 3;
const MLA: u8 = 4;
const MLS: u8 = 5;

macro_rules! lanes {
    ($name:ident, $float:ty, $int:ty, $count:expr) => {
        /// The same with each lane. With `ONE`, all have the same second number, from lane `d`.
        fn $name<const OP: u8, const Q: bool, const ONE: bool>(c: &mut Cpu, o: &Op) -> End {
            const BITS: usize = 128 / $count;
            let of = |v: u128| -> [$float; $count] {
                std::array::from_fn(|k| <$float>::from_bits((v >> (BITS * k)) as $int))
            };
            let [a, x, y] = [o.a, o.b, o.c].map(|r| of(c.v[(r & 31) as usize]));
            let y = if ONE { [y[o.d as usize % $count]; $count] } else { y };
            let used = if Q { $count } else { $count / 2 };
            let r: [$float; $count] = std::array::from_fn(|k| {
                let (x, y) = (x[k], y[k]);
                match OP {
                    _ if k >= used => 0.0,
                    ADD => x + y,
                    SUB => x - y,
                    MUL => x * y,
                    DIV => x / y,
                    MLA => x.mul_add(y, a[k]),
                    _ => (-x).mul_add(y, a[k]),
                }
            });
            let fits = |k: usize| {
                let is_zero = match OP {
                    ADD | SUB => true,
                    DIV => x[k] == 0.0 && y[k] != 0.0,
                    _ => x[k] == 0.0 || y[k] == 0.0,
                };
                r[k].is_plain() || r[k] == 0.0 && is_zero
            };
            let good = noted(c) && (0..used).all(fits);
            if !good {
                return other(c, o);
            }
            let all = r.iter().enumerate().fold(0, |all, (k, v)| all | (v.to_bits() as u128) << (BITS * k));
            c.v[(o.a & 31) as usize] = all;
            next(c, o)
        }
    };
}

lanes!(lanes_float, f32, u32, 4);
lanes!(lanes_double, f64, u64, 2);

const AND: u8 = 0;
const AND_NOT: u8 = 1;
const OR: u8 = 2;
const XOR: u8 = 3;

fn bitwise<const OP: u8, const Q: bool>(c: &mut Cpu, o: &Op) -> End {
    let [x, y] = [o.b, o.c].map(|r| c.v[(r & 31) as usize]);
    let r = match OP {
        AND => x & y,
        AND_NOT => x & !y,
        OR => x | y,
        _ => x ^ y,
    };
    c.v[(o.a & 31) as usize] = if Q { r } else { r as u64 as u128 };
    next(c, o)
}

/// Sums of whole numbers. The highest bit of each lane is added alone, so that nothing goes over to the next lane.
fn sum_lanes<const SUB: bool, const Q: bool>(c: &mut Cpu, o: &Op) -> End {
    let [x, y] = [o.b, o.c].map(|r| c.v[(r & 31) as usize]);
    // `v` has the lowest bit of each lane.
    let high = (o.v as u128 | (o.v as u128) << 64) << (o.n - 1);
    let r = if SUB {
        ((x | high).wrapping_sub(y & !high)) ^ ((x ^ !y) & high)
    } else {
        ((x & !high).wrapping_add(y & !high)) ^ ((x ^ y) & high)
    };
    c.v[(o.a & 31) as usize] = if Q { r } else { r as u64 as u128 };
    next(c, o)
}

// Memory.

#[inline(always)]
fn load_number<const SIZE: u8>(at: u64) -> u128 {
    match SIZE {
        // SAFETY: a fault goes to the guest.
        4 => unsafe { read_at::<u128>(at) },
        _ => load_value::<SIZE, ZEROS>(at) as u128,
    }
}

#[inline(always)]
fn store_number<const SIZE: u8>(at: u64, v: u128) {
    match SIZE {
        // SAFETY: as above.
        4 => unsafe { write_at(at, v) },
        _ => store_value::<SIZE>(at, v as u64),
    }
}

fn load_vector<const SIZE: u8>(c: &mut Cpu, o: &Op) -> End {
    c.pc = o.pc;
    c.v[(o.a & 31) as usize] = load_number::<SIZE>(get(c, o.b).wrapping_add(o.v));
    next(c, o)
}

fn store_vector<const SIZE: u8>(c: &mut Cpu, o: &Op) -> End {
    c.pc = o.pc;
    store_number::<SIZE>(get(c, o.b).wrapping_add(o.v), c.v[(o.a & 31) as usize]);
    next(c, o)
}

fn load_vector_indexed<const SIZE: u8, const EXT: u8>(c: &mut Cpu, o: &Op) -> End {
    c.pc = o.pc;
    c.v[(o.a & 31) as usize] = load_number::<SIZE>(indexed::<EXT>(c, o));
    next(c, o)
}

fn store_vector_indexed<const SIZE: u8, const EXT: u8>(c: &mut Cpu, o: &Op) -> End {
    c.pc = o.pc;
    store_number::<SIZE>(indexed::<EXT>(c, o), c.v[(o.a & 31) as usize]);
    next(c, o)
}

/// One or two registers, with a change of the base as `n` says.
fn load_vectors<const SIZE: u8, const TWO: bool>(c: &mut Cpu, o: &Op) -> End {
    c.pc = o.pc;
    let (at, moved) = places(c, o);
    let first = load_number::<SIZE>(at);
    if TWO {
        c.v[(o.c & 31) as usize] = load_number::<SIZE>(at.wrapping_add(1 << SIZE));
    }
    c.v[(o.a & 31) as usize] = first;
    if o.n != STAYS {
        set(c, o.b, moved);
    }
    next(c, o)
}

fn store_vectors<const SIZE: u8, const TWO: bool>(c: &mut Cpu, o: &Op) -> End {
    c.pc = o.pc;
    let (at, moved) = places(c, o);
    store_number::<SIZE>(at, c.v[(o.a & 31) as usize]);
    if TWO {
        store_number::<SIZE>(at.wrapping_add(1 << SIZE), c.v[(o.c & 31) as usize]);
    }
    if o.n != STAYS {
        set(c, o.b, moved);
    }
    next(c, o)
}

/// Where an access is, and what the base becomes.
#[inline(always)]
fn places(c: &Cpu, o: &Op) -> (u64, u64) {
    let base = get(c, o.b);
    let moved = base.wrapping_add(o.v);
    (if o.n == AFTER { base } else { moved }, moved)
}

macro_rules! by_vector_size {
    ($size:expr, $name:ident $(, $more:tt)*) => {
        match $size {
            2 => $name::<2 $(, $more)*> as Run,
            3 => $name::<3 $(, $more)*> as Run,
            4 => $name::<4 $(, $more)*> as Run,
            _ => return None,
        }
    };
}

/// Chooses the function for numbers of 64 or 32 bits.
macro_rules! by_type {
    ($ty:expr, $name:ident $(, $more:tt)*) => {
        match $ty {
            1 => $name::<f64 $(, $more)*> as Run,
            0 => $name::<f32 $(, $more)*> as Run,
            _ => return None,
        }
    };
}

macro_rules! by_width {
    ($q:expr, $name:ident, $op:tt) => {
        if $q { $name::<$op, true> as Run } else { $name::<$op, false> as Run }
    };
}

macro_rules! three {
    ($a:expr, $b:expr, $c:expr, $name:ident) => {
        match ($a, $b, $c) {
            (true, true, true) => $name::<true, true, true> as Run,
            (true, true, false) => $name::<true, true, false> as Run,
            (true, false, true) => $name::<true, false, true> as Run,
            (true, false, false) => $name::<true, false, false> as Run,
            (false, true, true) => $name::<false, true, true> as Run,
            (false, true, false) => $name::<false, true, false> as Run,
            (false, false, true) => $name::<false, false, true> as Run,
            (false, false, false) => $name::<false, false, false> as Run,
        }
    };
}

fn lanes_of(op: V3Fp, double: bool, q: bool, one: bool) -> Option<Run> {
    macro_rules! pick {
        ($op:tt) => {
            match (double, q, one) {
                (true, true, true) => lanes_double::<$op, true, true> as Run,
                (true, true, false) => lanes_double::<$op, true, false> as Run,
                (true, false, _) => return None,
                (false, true, true) => lanes_float::<$op, true, true> as Run,
                (false, true, false) => lanes_float::<$op, true, false> as Run,
                (false, false, true) => lanes_float::<$op, false, true> as Run,
                (false, false, false) => lanes_float::<$op, false, false> as Run,
            }
        };
    }
    Some(match op {
        V3Fp::Add => pick!(ADD),
        V3Fp::Sub => pick!(SUB),
        V3Fp::Mul => pick!(MUL),
        V3Fp::Div => pick!(DIV),
        V3Fp::Mla => pick!(MLA),
        V3Fp::Mls => pick!(MLS),
        _ => return None,
    })
}

/// The operation for an instruction with a function of its own here.
pub fn quick(b: &mut Builder, i: &Inst) -> Option<Op> {
    // The long way needs the instruction.
    let three =
        |b: &mut Builder, run: Run, rd: u8, rn: u8, rm: u8| Op { run, a: rd, b: rn, c: rm, ..b.other(i) };
    Some(match *i {
        Inst::Fp2 { op, ty: ty @ (0 | 1), rd, rn, rm } => {
            let run: Run = match (op, ty) {
                (Fp2::Add, 1) => add_double,
                (Fp2::Sub, 1) => sub_double,
                (Fp2::Mul, 1) => mul_double,
                (Fp2::Div, 1) => div_double,
                (Fp2::Add, _) => add_float,
                (Fp2::Sub, _) => sub_float,
                (Fp2::Mul, _) => mul_float,
                (Fp2::Div, _) => div_float,
                _ => return None,
            };
            three(b, run, rd, rn, rm)
        }
        Inst::Fp3 { op, ty, rd, rn, rm, ra } => {
            let run = match op {
                Fp3::Madd => by_type!(ty, fused, false, false),
                Fp3::Msub => by_type!(ty, fused, true, false),
                Fp3::Nmadd => by_type!(ty, fused, true, true),
                Fp3::Nmsub => by_type!(ty, fused, false, true),
            };
            Op { d: ra, ..three(b, run, rd, rn, rm) }
        }
        Inst::Fp1 { op, ty, rd, rn } => {
            let run = match op {
                Fp1::Mov => by_type!(ty, sign, COPY),
                Fp1::Abs => by_type!(ty, sign, POSITIVE),
                Fp1::Neg => by_type!(ty, sign, OPPOSITE),
                Fp1::Sqrt => by_type!(ty, root),
                _ => return None,
            };
            three(b, run, rd, rn, 0)
        }
        Inst::FpCompare { ty, rn, rm, zero, .. } => {
            let run = if zero { by_type!(ty, compare, true) } else { by_type!(ty, compare, false) };
            three(b, run, 0, rn, rm)
        }
        Inst::FpSelect { ty, rd, rn, rm, cond } => {
            let run = by_type!(ty, choose_number);
            Op { run, a: rd, b: rn, c: rm, n: table_of(cond), ..NOTHING }
        }
        Inst::FpImm { rd, bits, .. } => Op { run: fill::<false>, a: rd, v: bits, ..NOTHING },
        Inst::VImm { op: VImmediate::Mov, q, rd, imm } => {
            let run: Run = if q { fill::<true> } else { fill::<false> };
            Op { run, a: rd, v: imm, ..NOTHING }
        }
        Inst::FmovFromInt { size: size @ (2 | 3), top: false, rd, rn } => {
            Op { run: wide!(size == 3, from_general), a: rd, b: from(rn), ..NOTHING }
        }
        Inst::FmovToInt { size: size @ (2 | 3), top: false, rd, rn } => {
            Op { run: wide!(size == 3, to_general), a: to(rd), b: rn, ..NOTHING }
        }
        Inst::IntToFp { sf, ty: ty @ (0 | 1), unsigned, rd, rn, fraction: 0 } => {
            three(b, three!(sf, !unsigned, ty == 1, from_int), rd, from(rn), 0)
        }
        Inst::FpToInt { sf, ty: ty @ (0 | 1), round: Round::Zero, unsigned, rd, rn, fraction: 0 } => {
            three(b, three!(sf, !unsigned, ty == 1, to_int), to(rd), rn, 0)
        }
        Inst::V3Fp { op, q, scalar: false, double, rd, rn, rm } => {
            three(b, lanes_of(op, double, q, false)?, rd, rn, rm)
        }
        Inst::VIndexed { op: VIndexed::Fp(op), q, scalar: false, size: size @ (2 | 3), rd, rn, rm, lane } => {
            Op { d: lane, ..three(b, lanes_of(op, size == 3, q, true)?, rd, rn, rm) }
        }
        Inst::V3 { op, q, scalar: false, size, rd, rn, rm } => {
            let o = Op { a: rd, b: rn, c: rm, ..NOTHING };
            let run = match op {
                V3::And => by_width!(q, bitwise, AND),
                V3::Bic => by_width!(q, bitwise, AND_NOT),
                V3::Orr => by_width!(q, bitwise, OR),
                V3::Eor => by_width!(q, bitwise, XOR),
                V3::Add | V3::Sub => {
                    let run = if op == V3::Sub {
                        by_width!(q, sum_lanes, true)
                    } else {
                        by_width!(q, sum_lanes, false)
                    };
                    let bits = 8u32 << size;
                    let ones = if size == 3 { 1 } else { u64::MAX / ((1 << bits) - 1) };
                    return Some(Op { run, n: bits, v: ones, ..o });
                }
                _ => return None,
            };
            Op { run, ..o }
        }
        Inst::FLoadImm { size, load, rt, rn, imm, index } => {
            let run = match (load, index) {
                (true, Index::Offset) => by_vector_size!(size, load_vector),
                (false, Index::Offset) => by_vector_size!(size, store_vector),
                (true, _) => by_vector_size!(size, load_vectors, false),
                (false, _) => by_vector_size!(size, store_vectors, false),
            };
            Op { run, a: rt, b: from_sp(rn), n: change(index), v: imm as i64 as u64, ..NOTHING }
        }
        Inst::FPair { size, load, rt, rt2, rn, imm, index } => {
            let run = if load {
                by_vector_size!(size, load_vectors, true)
            } else {
                by_vector_size!(size, store_vectors, true)
            };
            let (n, v) = (change(index), imm as i64 as u64);
            Op { run, a: rt, b: from_sp(rn), c: rt2, n, v, ..NOTHING }
        }
        Inst::FLoadReg { size, load, rt, rn, rm, ext, amount } => {
            let run = match (load, ext) {
                (true, Extend::Uxtx | Extend::Sxtx) => by_vector_size!(size, load_vector_indexed, WHOLE),
                (true, Extend::Uxtw) => by_vector_size!(size, load_vector_indexed, LOW),
                (true, Extend::Sxtw) => by_vector_size!(size, load_vector_indexed, LOW_SIGNED),
                (false, Extend::Uxtx | Extend::Sxtx) => by_vector_size!(size, store_vector_indexed, WHOLE),
                (false, Extend::Uxtw) => by_vector_size!(size, store_vector_indexed, LOW),
                (false, Extend::Sxtw) => by_vector_size!(size, store_vector_indexed, LOW_SIGNED),
                _ => return None,
            };
            Op { run, a: rt, b: from_sp(rn), c: from(rm), d: amount, ..NOTHING }
        }
        _ => return None,
    })
}
