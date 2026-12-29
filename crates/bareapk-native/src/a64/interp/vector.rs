//! Integer instructions on vectors, lane by lane.

use super::super::cpu::{Cpu, FPSR_QC};
use super::super::inst::*;
use super::soft::{self, DOUBLE, SINGLE, Status, estimate_reciprocal, estimate_root};
use super::vector_fp;

/// A vector register seen as lanes of `1 << size` bytes.
#[derive(Clone, Copy)]
pub struct Lanes {
    value: u128,
    size: u8,
}

impl Lanes {
    #[inline(always)]
    pub fn new(value: u128, size: u8) -> Lanes {
        Lanes { value, size }
    }

    #[inline(always)]
    fn ones(size: u8) -> u64 {
        if size == 3 { u64::MAX } else { (1 << (8 << size)) - 1 }
    }

    #[inline(always)]
    pub fn get(&self, i: usize) -> u64 {
        (self.value >> ((i << self.size) * 8)) as u64 & Self::ones(self.size)
    }

    /// With the sign above.
    #[inline(always)]
    pub fn signed(&self, i: usize) -> i64 {
        long(self.get(i), self.size)
    }

    #[inline(always)]
    pub fn set(&mut self, i: usize, v: u64) {
        let shift = (i << self.size) * 8;
        let ones = Self::ones(self.size);
        self.value = self.value & !((ones as u128) << shift) | ((v & ones) as u128) << shift;
    }

    pub fn value(&self) -> u128 {
        self.value
    }
}

#[inline(always)]
fn long(v: u64, size: u8) -> i64 {
    let up = 64 - (8 << size);
    (v << up) as i64 >> up
}

/// The number of lanes that an instruction works on.
#[inline(always)]
pub fn with_lanes(size: u8, q: bool, scalar: bool) -> usize {
    if scalar { 1 } else { (if q { 16 } else { 8 }) >> size }
}

/// Fits a value into a lane. The second value is true when it did not fit.
fn saturate(v: i128, size: u8, unsigned: bool) -> (u64, bool) {
    let bits = 8 << size;
    let (least, most) =
        if unsigned { (0, (1i128 << bits) - 1) } else { (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1) };
    let r = v.clamp(least, most);
    (r as u64, r != v)
}

/// Shifts by a signed amount from a register; right shifts may round.
fn shift_by(v: i128, by: i8, round: bool, size: u8) -> i128 {
    let by = by as i32;
    if by >= 0 {
        // A lane has 64 bits at most, so more than that only moves bits out.
        return if by >= (8 << size) { if v == 0 { 0 } else { v.signum() << 100 } } else { v << by };
    }
    let by = (-by) as u32;
    if by > 64 {
        return if round || v >= 0 { 0 } else { -1 };
    }
    if round { (v + (1 << (by - 1))) >> by } else { v >> by }
}

fn carryless(a: u64, b: u64) -> u128 {
    (0..64).filter(|i| b >> i & 1 != 0).fold(0, |r, i| r ^ (a as u128) << i)
}

/// Doubles the product and takes its upper half.
fn doubling_high(a: i64, b: i64, size: u8, round: bool, add: i128) -> (u64, bool) {
    let bits = 8 << size;
    let r = (add << bits) + 2 * a as i128 * b as i128 + if round { 1i128 << (bits - 1) } else { 0 };
    saturate(r >> bits, size, false)
}

#[allow(clippy::too_many_arguments)]
fn three(cpu: &mut Cpu, op: V3, q: bool, scalar: bool, size: u8, rd: u8, a: u128, b: u128) {
    let old = cpu.v[rd as usize];
    let half = |v: u128| if q { v } else { v as u64 as u128 };
    let bitwise = match op {
        V3::And => Some(a & b),
        V3::Bic => Some(a & !b),
        V3::Orr => Some(a | b),
        V3::Orn => Some(a | !b),
        V3::Eor => Some(a ^ b),
        V3::Bsl => Some(old & a | !old & b),
        V3::Bit => Some(old & !b | a & b),
        V3::Bif => Some(old & b | a & !b),
        _ => None,
    };
    if let Some(r) = bitwise {
        cpu.v[rd as usize] = half(r);
        return;
    }
    let lanes = with_lanes(size, q, scalar);
    let (x, y, d) = (Lanes::new(a, size), Lanes::new(b, size), Lanes::new(old, size));
    let mut r = Lanes::new(0, size);
    let mut saturated = false;
    let mask = |yes: bool| if yes { u64::MAX } else { 0 };
    for i in 0..lanes {
        let (u, v) = (x.get(i), y.get(i));
        let (s, t) = (x.signed(i), y.signed(i));
        let (us, ut, ss, st) = (u as i128, v as i128, s as i128, t as i128);
        let mut fit = |wide: i128, unsigned: bool| {
            let (r, over) = saturate(wide, size, unsigned);
            saturated |= over;
            r
        };
        let by = v as i8;
        let new = match op {
            V3::Shadd => ((ss + st) >> 1) as u64,
            V3::Uhadd => ((us + ut) >> 1) as u64,
            V3::Srhadd => ((ss + st + 1) >> 1) as u64,
            V3::Urhadd => ((us + ut + 1) >> 1) as u64,
            V3::Shsub => ((ss - st) >> 1) as u64,
            V3::Uhsub => ((us - ut) >> 1) as u64,
            V3::Sqadd => fit(ss + st, false),
            V3::Uqadd => fit(us + ut, true),
            V3::Sqsub => fit(ss - st, false),
            V3::Uqsub => fit(us - ut, true),
            V3::Cmgt => mask(s > t),
            V3::Cmhi => mask(u > v),
            V3::Cmge => mask(s >= t),
            V3::Cmhs => mask(u >= v),
            V3::Cmtst => mask(u & v != 0),
            V3::Cmeq => mask(u == v),
            V3::Sshl => shift_by(ss, by, false, size) as u64,
            V3::Ushl => shift_by(us, by, false, size) as u64,
            V3::Srshl => shift_by(ss, by, true, size) as u64,
            V3::Urshl => shift_by(us, by, true, size) as u64,
            V3::Sqshl => fit(shift_by(ss, by, false, size), false),
            V3::Uqshl => fit(shift_by(us, by, false, size), true),
            V3::Sqrshl => fit(shift_by(ss, by, true, size), false),
            V3::Uqrshl => fit(shift_by(us, by, true, size), true),
            V3::Smax => s.max(t) as u64,
            V3::Umax => u.max(v),
            V3::Smin => s.min(t) as u64,
            V3::Umin => u.min(v),
            V3::Sabd => s.abs_diff(t),
            V3::Uabd => u.abs_diff(v),
            V3::Saba => d.get(i).wrapping_add(s.abs_diff(t)),
            V3::Uaba => d.get(i).wrapping_add(u.abs_diff(v)),
            V3::Add => u.wrapping_add(v),
            V3::Sub => u.wrapping_sub(v),
            V3::Mul => u.wrapping_mul(v),
            V3::Mla => d.get(i).wrapping_add(u.wrapping_mul(v)),
            V3::Mls => d.get(i).wrapping_sub(u.wrapping_mul(v)),
            V3::Pmul => carryless(u, v) as u64,
            V3::Addp | V3::Smaxp | V3::Umaxp | V3::Sminp | V3::Uminp => {
                let (from, k) = if i < lanes / 2 { (&x, i) } else { (&y, i - lanes / 2) };
                let (g, h) = (from.get(2 * k), from.get(2 * k + 1));
                let (gs, hs) = (from.signed(2 * k), from.signed(2 * k + 1));
                match op {
                    V3::Addp => g.wrapping_add(h),
                    V3::Smaxp => gs.max(hs) as u64,
                    V3::Umaxp => g.max(h),
                    V3::Sminp => gs.min(hs) as u64,
                    _ => g.min(h),
                }
            }
            V3::Sqdmulh | V3::Sqrdmulh | V3::Sqrdmlah | V3::Sqrdmlsh => {
                let (add, t) = match op {
                    V3::Sqrdmlah => (d.signed(i) as i128, t),
                    V3::Sqrdmlsh => (d.signed(i) as i128, -t),
                    _ => (0, t),
                };
                let (r, over) = doubling_high(s, t, size, op != V3::Sqdmulh, add);
                saturated |= over;
                r
            }
            V3::And | V3::Bic | V3::Orr | V3::Orn | V3::Eor | V3::Bsl | V3::Bit | V3::Bif => 0,
        };
        r.set(i, new);
    }
    cpu.v[rd as usize] = r.value();
    if saturated {
        cpu.fpsr |= FPSR_QC;
    }
}

#[allow(clippy::too_many_arguments)]
fn wide(cpu: &mut Cpu, op: V3Wide, q: bool, scalar: bool, size: u8, rd: u8, a: u128, b: u128) {
    let old = cpu.v[rd as usize];
    let up = |v: u128| if q { v >> 64 } else { v };
    use V3Wide::*;
    if op == Pmull {
        cpu.v[rd as usize] = if size == 3 {
            carryless(up(a) as u64, up(b) as u64)
        } else {
            let (x, y, mut r) = (Lanes::new(up(a), 0), Lanes::new(up(b), 0), Lanes::new(0, 1));
            for i in 0..8 {
                r.set(i, carryless(x.get(i), y.get(i)) as u64);
            }
            r.value()
        };
        return;
    }
    let lanes = if scalar { 1 } else { 8 >> size };
    if matches!(op, Addhn | Raddhn | Subhn | Rsubhn) {
        let (x, y, mut r) = (Lanes::new(a, size + 1), Lanes::new(b, size + 1), Lanes::new(0, size));
        let bits = 8 << size;
        for i in 0..lanes {
            let (u, v) = (x.get(i), y.get(i));
            let s = if matches!(op, Addhn | Raddhn) { u.wrapping_add(v) } else { u.wrapping_sub(v) };
            let round = if matches!(op, Raddhn | Rsubhn) { 1 << (bits - 1) } else { 0 };
            r.set(i, s.wrapping_add(round) >> bits);
        }
        cpu.v[rd as usize] = if q { old as u64 as u128 | r.value() << 64 } else { r.value() };
        return;
    }
    // Forms with a wide first operand take all of it.
    let first_wide = matches!(op, Saddw | Uaddw | Ssubw | Usubw);
    let x = if first_wide { Lanes::new(a, size + 1) } else { Lanes::new(up(a), size) };
    let (y, d) = (Lanes::new(up(b), size), Lanes::new(old, size + 1));
    let mut r = Lanes::new(0, size + 1);
    let mut saturated = false;
    for i in 0..lanes {
        let (u, v, s, t) = (x.get(i), y.get(i), x.signed(i), y.signed(i));
        let acc = d.get(i);
        let mut doubled = |base: Option<i64>, minus: bool| {
            let (p, over) = saturate(2 * s as i128 * t as i128, size + 1, false);
            saturated |= over;
            let p = long(p, size + 1) as i128;
            let Some(base) = base else { return p as u64 };
            let (r, over) = saturate(base as i128 + if minus { -p } else { p }, size + 1, false);
            saturated |= over;
            r
        };
        let new = match op {
            Saddl | Saddw => s.wrapping_add(t) as u64,
            Uaddl | Uaddw => u.wrapping_add(v),
            Ssubl | Ssubw => s.wrapping_sub(t) as u64,
            Usubl | Usubw => u.wrapping_sub(v),
            Sabdl => s.abs_diff(t),
            Uabdl => u.abs_diff(v),
            Sabal => acc.wrapping_add(s.abs_diff(t)),
            Uabal => acc.wrapping_add(u.abs_diff(v)),
            Smull => s.wrapping_mul(t) as u64,
            Umull => u.wrapping_mul(v),
            Smlal => acc.wrapping_add(s.wrapping_mul(t) as u64),
            Umlal => acc.wrapping_add(u.wrapping_mul(v)),
            Smlsl => acc.wrapping_sub(s.wrapping_mul(t) as u64),
            Umlsl => acc.wrapping_sub(u.wrapping_mul(v)),
            Sqdmull => doubled(None, false),
            Sqdmlal => doubled(Some(d.signed(i)), false),
            Sqdmlsl => doubled(Some(d.signed(i)), true),
            Addhn | Raddhn | Subhn | Rsubhn | Pmull => 0,
        };
        r.set(i, new);
    }
    cpu.v[rd as usize] = r.value();
    if saturated {
        cpu.fpsr |= FPSR_QC;
    }
}

fn two(cpu: &mut Cpu, op: V2, q: bool, scalar: bool, size: u8, rd: u8, rn: u8) {
    let (a, old) = (cpu.v[rn as usize], cpu.v[rd as usize]);
    let half = |v: u128| if q { v } else { v as u64 as u128 };
    let bits = 8u32 << size;
    use V2::*;
    let mut saturated = false;
    let result = match op {
        Not => half(!a),
        Rbit => {
            let mut r = Lanes::new(0, 0);
            let x = Lanes::new(a, 0);
            (0..16).for_each(|i| r.set(i, (x.get(i) as u8).reverse_bits() as u64));
            half(r.value())
        }
        Rev64 | Rev32 | Rev16 => {
            // Lanes change places inside of a group.
            let group = match op {
                Rev64 => 8,
                Rev32 => 4,
                _ => 2,
            } >> size;
            let (x, mut r) = (Lanes::new(a, size), Lanes::new(0, size));
            (0..with_lanes(size, q, false)).for_each(|i| r.set(i, x.get(i ^ (group - 1))));
            r.value()
        }
        Saddlp | Uaddlp | Sadalp | Uadalp => {
            let (x, d, mut r) = (Lanes::new(a, size), Lanes::new(old, size + 1), Lanes::new(0, size + 1));
            for i in 0..with_lanes(size + 1, q, false) {
                let s = if matches!(op, Saddlp | Sadalp) {
                    x.signed(2 * i).wrapping_add(x.signed(2 * i + 1)) as u64
                } else {
                    x.get(2 * i) + x.get(2 * i + 1)
                };
                r.set(i, if matches!(op, Sadalp | Uadalp) { s.wrapping_add(d.get(i)) } else { s });
            }
            r.value()
        }
        Xtn | Sqxtun | Sqxtn | Uqxtn => {
            let (x, mut r) = (Lanes::new(a, size + 1), Lanes::new(0, size));
            for i in 0..if scalar { 1 } else { 8 >> size } {
                let (v, over) = match op {
                    Xtn => (x.get(i), false),
                    Sqxtun => saturate(x.signed(i) as i128, size, true),
                    Sqxtn => saturate(x.signed(i) as i128, size, false),
                    _ => saturate(x.get(i) as i128, size, true),
                };
                saturated |= over;
                r.set(i, v);
            }
            if q { old as u64 as u128 | r.value() << 64 } else { r.value() }
        }
        Shll => {
            let (x, mut r) = (Lanes::new(if q { a >> 64 } else { a }, size), Lanes::new(0, size + 1));
            (0..8 >> size).for_each(|i| r.set(i, x.get(i) << bits));
            r.value()
        }
        _ => {
            let (x, d, mut r) = (Lanes::new(a, size), Lanes::new(old, size), Lanes::new(0, size));
            for i in 0..with_lanes(size, q, scalar) {
                let (u, s) = (x.get(i), x.signed(i));
                let mask = |yes: bool| if yes { u64::MAX } else { 0 };
                let mut fit = |v: i128, unsigned: bool| {
                    let (r, over) = saturate(v, size, unsigned);
                    saturated |= over;
                    r
                };
                let v = match op {
                    Suqadd => fit(d.signed(i) as i128 + u as i128, false),
                    Usqadd => fit(d.get(i) as i128 + s as i128, true),
                    Sqabs => fit((s as i128).abs(), false),
                    Sqneg => fit(-(s as i128), false),
                    Clz => (u.leading_zeros() - (64 - bits)) as u64,
                    Cls => (((s ^ s << 1) as u64) << (64 - bits) | 1 << (64 - bits)).leading_zeros() as u64,
                    Cnt => u.count_ones() as u64,
                    Cmgt0 => mask(s > 0),
                    Cmge0 => mask(s >= 0),
                    Cmeq0 => mask(s == 0),
                    Cmle0 => mask(s <= 0),
                    Cmlt0 => mask(s < 0),
                    Abs => s.wrapping_abs() as u64,
                    Neg => s.wrapping_neg() as u64,
                    Urecpe => {
                        if u >> 31 == 0 {
                            u64::MAX
                        } else {
                            (estimate_reciprocal((u >> 23) as u32) as u64) << 23
                        }
                    }
                    Ursqrte => {
                        if u >> 30 == 0 {
                            u64::MAX
                        } else {
                            (estimate_root((u >> 23) as u32) as u64) << 23
                        }
                    }
                    _ => 0,
                };
                r.set(i, v);
            }
            r.value()
        }
    };
    cpu.v[rd as usize] = result;
    if saturated {
        cpu.fpsr |= FPSR_QC;
    }
}

fn across(cpu: &mut Cpu, op: Across, q: bool, size: u8, rd: u8, rn: u8) {
    let a = Lanes::new(cpu.v[rn as usize], size);
    let lanes = with_lanes(size, q, false);
    let ones = Lanes::ones(size);
    let u = || (0..lanes).map(|i| a.get(i));
    let s = || (0..lanes).map(|i| a.signed(i));
    let r = match op {
        Across::Saddlv => s().sum::<i64>() as u64 & Lanes::ones(size + 1),
        Across::Uaddlv => u().sum::<u64>(),
        Across::Addv => u().sum::<u64>() & ones,
        Across::Smaxv => s().max().unwrap_or(0) as u64 & ones,
        Across::Umaxv => u().max().unwrap_or(0),
        Across::Sminv => s().min().unwrap_or(0) as u64 & ones,
        Across::Uminv => u().min().unwrap_or(0),
        Across::FmaxNmv | Across::FminNmv | Across::Fmaxv | Across::Fminv => {
            let mut st = Status::new(cpu);
            let pick =
                if matches!(op, Across::FmaxNmv | Across::Fmaxv) { soft::Pick::Max } else { soft::Pick::Min };
            let number = matches!(op, Across::FmaxNmv | Across::FminNmv);
            let mut two = |x, y| soft::extreme(&mut st, SINGLE, x, y, pick, number);
            let (lo, hi) = (two(a.get(0), a.get(1)), two(a.get(2), a.get(3)));
            let r = two(lo, hi);
            st.done(cpu);
            r
        }
    };
    cpu.v[rd as usize] = r as u128;
}

#[allow(clippy::too_many_arguments)]
fn shift(cpu: &mut Cpu, op: VShift, q: bool, scalar: bool, size: u8, rd: u8, rn: u8, amount: u8) {
    let (a, old) = (cpu.v[rn as usize], cpu.v[rd as usize]);
    let by = amount as u32;
    use VShift::*;
    let mut saturated = false;
    let result = match op {
        Shrn | Rshrn | Sqshrn | Uqshrn | Sqrshrn | Uqrshrn | Sqshrun | Sqrshrun => {
            let (x, mut r) = (Lanes::new(a, size + 1), Lanes::new(0, size));
            let round =
                if matches!(op, Rshrn | Sqrshrn | Uqrshrn | Sqrshrun) { 1i128 << (by - 1) } else { 0 };
            for i in 0..if scalar { 1 } else { 8 >> size } {
                let (u, s) = ((x.get(i) as i128 + round) >> by, (x.signed(i) as i128 + round) >> by);
                let (v, over) = match op {
                    Shrn | Rshrn => (u as u64, false),
                    Sqshrn | Sqrshrn => saturate(s, size, false),
                    Uqshrn | Uqrshrn => saturate(u, size, true),
                    _ => saturate(s, size, true),
                };
                saturated |= over;
                r.set(i, v);
            }
            if q { old as u64 as u128 | r.value() << 64 } else { r.value() }
        }
        Sshll | Ushll => {
            let (x, mut r) = (Lanes::new(if q { a >> 64 } else { a }, size), Lanes::new(0, size + 1));
            for i in 0..8 >> size {
                r.set(i, if op == Sshll { (x.signed(i) as u64) << by } else { x.get(i) << by });
            }
            r.value()
        }
        Scvtf | Ucvtf | Fcvtzs | Fcvtzu => {
            let mut st = Status::new(cpu);
            let (f, width) = if size == 3 { (DOUBLE, 64) } else { (SINGLE, 32) };
            let (x, mut r) = (Lanes::new(a, size), Lanes::new(0, size));
            for i in 0..with_lanes(size, q, scalar) {
                let v = x.get(i);
                r.set(
                    i,
                    match op {
                        Scvtf | Ucvtf => soft::from_integer(&mut st, f, v, width, op == Ucvtf, by),
                        _ => soft::to_integer(&mut st, f, v, Round::Zero, width, op == Fcvtzu, by),
                    },
                );
            }
            st.done(cpu);
            r.value()
        }
        _ => {
            let (x, d, mut r) = (Lanes::new(a, size), Lanes::new(old, size), Lanes::new(0, size));
            let ones = Lanes::ones(size);
            for i in 0..with_lanes(size, q, scalar) {
                let (u, s, acc) = (x.get(i) as i128, x.signed(i) as i128, d.get(i));
                let round = if matches!(op, Srshr | Urshr | Srsra | Ursra) { 1i128 << (by - 1) } else { 0 };
                let mut fit = |v: i128, unsigned: bool| {
                    let (r, over) = saturate(v, size, unsigned);
                    saturated |= over;
                    r
                };
                let v = match op {
                    Sshr | Srshr => ((s + round) >> by) as u64,
                    Ushr | Urshr => ((u + round) >> by) as u64,
                    Ssra | Srsra => acc.wrapping_add(((s + round) >> by) as u64),
                    Usra | Ursra => acc.wrapping_add(((u + round) >> by) as u64),
                    Sri => {
                        let keep = if by == 8 << size { ones } else { ones & !(ones >> by) };
                        acc & keep | (u >> by) as u64
                    }
                    Shl => (u << by) as u64,
                    Sli => acc & !(ones << by) | (u << by) as u64,
                    Sqshlu => fit(s << by, true),
                    Sqshl => fit(s << by, false),
                    _ => fit(u << by, true),
                };
                r.set(i, v);
            }
            r.value()
        }
    };
    cpu.v[rd as usize] = result;
    if saturated {
        cpu.fpsr |= FPSR_QC;
    }
}

fn dot(cpu: &mut Cpu, unsigned: bool, q: bool, rd: u8, a: u128, b: impl Fn(usize) -> u32) {
    let mut r = Lanes::new(cpu.v[rd as usize], 2);
    let x = Lanes::new(a, 0);
    for i in 0..if q { 4 } else { 2 } {
        let y = Lanes::new(b(i) as u128, 0);
        let mut sum = r.get(i);
        for k in 0..4 {
            let p = if unsigned {
                x.get(4 * i + k) * y.get(k)
            } else {
                (x.signed(4 * i + k) * y.signed(k)) as u64
            };
            sum = sum.wrapping_add(p);
        }
        r.set(i, sum);
    }
    cpu.v[rd as usize] = if q { r.value() } else { r.value() as u64 as u128 };
}

pub fn execute(cpu: &mut Cpu, inst: &Inst) {
    let v = |cpu: &Cpu, r: u8| cpu.v[r as usize];
    match *inst {
        Inst::V3 { op, q, scalar, size, rd, rn, rm } => {
            let (a, b) = (v(cpu, rn), v(cpu, rm));
            three(cpu, op, q, scalar, size, rd, a, b);
        }
        Inst::V3Wide { op, q, scalar, size, rd, rn, rm } => {
            let (a, b) = (v(cpu, rn), v(cpu, rm));
            wide(cpu, op, q, scalar, size, rd, a, b);
        }
        Inst::V2 { op, q, scalar, size, rd, rn } => two(cpu, op, q, scalar, size, rd, rn),
        Inst::Across { op, q, size, rd, rn } => across(cpu, op, q, size, rd, rn),
        Inst::AddPair { rd, rn } => {
            let a = v(cpu, rn);
            cpu.v[rd as usize] = (a as u64).wrapping_add((a >> 64) as u64) as u128;
        }
        Inst::VIndexed { op, q, scalar, size, rd, rn, rm, lane } => {
            let (a, m) = (v(cpu, rn), v(cpu, rm));
            let one = Lanes::new(m, size).get(lane as usize) as u128;
            // The lane in all places, so that the operation is the one of whole registers.
            let all = u128::MAX / Lanes::ones(size) as u128 * one;
            match op {
                VIndexed::Same(op) => three(cpu, op, q, scalar, size, rd, a, all),
                VIndexed::Fp(op) => vector_fp::three(cpu, op, q, scalar, size == 3, rd, a, all),
                VIndexed::Wide(op) => wide(cpu, op, q, scalar, size, rd, a, all),
                VIndexed::Dot { unsigned } => dot(cpu, unsigned, q, rd, a, |_| one as u32),
            }
        }
        Inst::Dot { unsigned, q, rd, rn, rm } => {
            let (a, b) = (v(cpu, rn), v(cpu, rm));
            dot(cpu, unsigned, q, rd, a, |i| (b >> (32 * i)) as u32);
        }
        Inst::VShift { op, q, scalar, size, rd, rn, amount } => {
            shift(cpu, op, q, scalar, size, rd, rn, amount)
        }
        Inst::VImm { op, q, rd, imm } => {
            let all = imm as u128 | (imm as u128) << 64;
            let old = v(cpu, rd);
            let r = match op {
                VImmediate::Mov => all,
                VImmediate::Orr => old | all,
                VImmediate::Bic => old & !all,
            };
            cpu.v[rd as usize] = if q { r } else { r as u64 as u128 };
        }
        Inst::Dup { q, scalar, size, rd, rn, lane } => {
            let one = Lanes::new(v(cpu, rn), size).get(lane as usize) as u128;
            let all = u128::MAX / Lanes::ones(size) as u128 * one;
            cpu.v[rd as usize] = match (scalar, q) {
                (true, _) => one,
                (_, true) => all,
                _ => all as u64 as u128,
            };
        }
        Inst::DupGeneral { q, size, rd, rn } => {
            let one = cpu.get(rn) & Lanes::ones(size);
            let all = u128::MAX / Lanes::ones(size) as u128 * one as u128;
            cpu.v[rd as usize] = if q { all } else { all as u64 as u128 };
        }
        Inst::Ins { size, rd, rn, to, from } => {
            let one = Lanes::new(v(cpu, rn), size).get(from as usize);
            let mut d = Lanes::new(v(cpu, rd), size);
            d.set(to as usize, one);
            cpu.v[rd as usize] = d.value();
        }
        Inst::InsGeneral { size, rd, rn, lane } => {
            let mut d = Lanes::new(v(cpu, rd), size);
            d.set(lane as usize, cpu.get(rn));
            cpu.v[rd as usize] = d.value();
        }
        Inst::MovLane { sf, signed, size, rd, rn, lane } => {
            let a = Lanes::new(v(cpu, rn), size);
            let r = if signed { a.signed(lane as usize) as u64 } else { a.get(lane as usize) };
            cpu.put(sf, rd, r);
        }
        Inst::Permute { op, q, size, rd, rn, rm } => {
            let (a, b) = (Lanes::new(v(cpu, rn), size), Lanes::new(v(cpu, rm), size));
            let lanes = with_lanes(size, q, false);
            let mut r = Lanes::new(0, size);
            for i in 0..lanes {
                let odd = i & 1;
                let x = match op {
                    Permute::Uzp1 | Permute::Uzp2 => {
                        let k = 2 * i + (op == Permute::Uzp2) as usize;
                        if k < lanes { a.get(k) } else { b.get(k - lanes) }
                    }
                    Permute::Trn1 | Permute::Trn2 => {
                        let k = i - odd + (op == Permute::Trn2) as usize;
                        if odd == 0 { a.get(k) } else { b.get(k) }
                    }
                    Permute::Zip1 | Permute::Zip2 => {
                        let k = i / 2 + if op == Permute::Zip2 { lanes / 2 } else { 0 };
                        if odd == 0 { a.get(k) } else { b.get(k) }
                    }
                };
                r.set(i, x);
            }
            cpu.v[rd as usize] = r.value();
        }
        Inst::Ext { q, rd, rn, rm, at } => {
            let (a, b, by) = (v(cpu, rn), v(cpu, rm), at as u32 * 8);
            cpu.v[rd as usize] = if q {
                if by == 0 { a } else { a >> by | b << (128 - by) }
            } else {
                ((b as u64 as u128) << 64 | a as u64 as u128) >> by & u64::MAX as u128
            };
        }
        Inst::Table { q, keep, regs, rd, rn, rm } => {
            let index = Lanes::new(v(cpu, rm), 0);
            let old = Lanes::new(v(cpu, rd), 0);
            let mut r = Lanes::new(0, 0);
            for i in 0..if q { 16 } else { 8 } {
                let k = index.get(i) as usize;
                let x = if k < regs as usize * 16 {
                    Lanes::new(cpu.v[(rn as usize + k / 16) & 31], 0).get(k % 16)
                } else if keep {
                    old.get(i)
                } else {
                    0
                };
                r.set(i, x);
            }
            cpu.v[rd as usize] = r.value();
        }
        ref other => unreachable!("{other:?} is no integer vector instruction"),
    }
}
