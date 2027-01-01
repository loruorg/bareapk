//! Vector instructions on whole numbers for which the host has no single instruction: shifts whose distance is in a register,
//! results that stay within the range of their lane, and halves of sums.
//!
//! XMM0 to XMM2 are free, and the operands stay readable until the result is stored.

use std::mem::offset_of;

use super::super::cpu::{Cpu, FPSR_QC};
use super::super::inst::*;
use super::asm::*;
use super::emit::{Emit, exclusive};

/// The lanes of an instruction.
#[derive(Clone, Copy)]
pub(super) struct Lanes {
    pub q: bool,
    /// Only the first lane counts, and the others of the result are zero.
    pub scalar: bool,
    pub size: u8,
}

/// The numbers that a lane of a narrow result can have.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Range {
    Signed,
    Unsigned,
    /// The same for operands with a sign.
    Positive,
}

/// The host's instruction for the larger or the smaller one of two lanes of up to 4 bytes: map and number.
pub(super) fn extreme(larger: bool, signed: bool, size: u8) -> (u8, u8) {
    match (larger, signed, size) {
        (true, true, 1) => (1, 0xee),
        (true, false, 0) => (1, 0xde),
        (true, true, _) => (2, if size == 0 { 0x3c } else { 0x3d }),
        (true, false, _) => (2, if size == 1 { 0x3e } else { 0x3f }),
        (false, true, 1) => (1, 0xea),
        (false, false, 0) => (1, 0xda),
        (false, true, _) => (2, if size == 0 { 0x38 } else { 0x39 }),
        (false, false, _) => (2, if size == 1 { 0x3a } else { 0x3b }),
    }
}

/// The number of the host's addition for lanes of a size.
pub(super) fn plus(size: u8) -> u8 {
    [0xfc, 0xfd, 0xfe, 0xd4][size as usize]
}

impl Emit<'_> {
    /// Operations of three registers in this file. None when `op` is another one.
    pub(super) fn v3_int(&mut self, op: V3, lanes: Lanes, rd: u8, rn: u8, rm: u8) -> Option<bool> {
        use V3::*;
        match op {
            Sshl | Ushl | Srshl | Urshl if !lanes.scalar || lanes.size == 3 => {
                self.shift_by(matches!(op, Sshl | Srshl), matches!(op, Srshl | Urshl), lanes, rn, rm);
                Some(self.finish(lanes.q && !lanes.scalar, rd, 0))
            }
            Sqshl | Uqshl | Sqrshl | Uqrshl if !lanes.scalar || lanes.size == 3 => {
                // Only a shift to the left can lose something, and those are for the interpreter.
                let back = self.a.label();
                let slow = self.slow(back);
                let size = lanes.size;
                let mut m = self.vvalue(rm, 0);
                if size != 0 {
                    self.a.vshift_imm(0x70 + size, 6, 0, m, (8 << size) - 8);
                    m = 0;
                }
                self.a.vmov(0, m);
                self.a.vzero(1);
                let (map, greater) = if size == 3 { (2, 0x37) } else { (1, 0x64 + size) };
                self.a.vex(Pp::P66, map, false, false, greater, 0, 0, Rm::Reg(1), 0);
                self.keep(lanes, 0);
                self.a.vi38(0x17, 0, 0, Rm::Reg(0));
                self.a.jcc(Cc::Ne, slow);
                self.shift_by(matches!(op, Sqshl | Sqrshl), matches!(op, Sqrshl | Uqrshl), lanes, rn, rm);
                self.finish(lanes.q && !lanes.scalar, rd, 0);
                self.a.bind(back);
                Some(true)
            }
            Sqadd | Uqadd | Sqsub | Uqsub => {
                self.within(op, lanes, rn, rm);
                self.keep(lanes, 0);
                self.vput(rd, 0);
                Some(true)
            }
            // The host has the other averages that are rounded up.
            Shadd | Uhadd | Srhadd | Urhadd | Shsub | Uhsub if op != Urhadd || lanes.size == 2 => {
                self.half(op, lanes.size, rn, rm);
                Some(self.finish(lanes.q, rd, 0))
            }
            Sqdmulh | Sqrdmulh => {
                let m = self.vplace(rm);
                self.high_half(op == Sqrdmulh, lanes, rn, m);
                self.vput(rd, 0);
                Some(true)
            }
            _ => None,
        }
    }

    /// Clears the lanes of a register that the instruction does not have.
    pub(super) fn keep(&mut self, lanes: Lanes, r: u8) {
        match lanes {
            Lanes { scalar: false, q: true, .. } => {}
            Lanes { scalar: false, .. } | Lanes { size: 3, .. } => self.a.vlow64(r, r),
            Lanes { size: 2, .. } => self.a.vlow32(r, r),
            Lanes { size, .. } => {
                self.extract(size, Rm::Reg(RAX), r, 0);
                self.a.vmov_from(false, r, Rm::Reg(RAX));
            }
        }
    }

    /// Notes that a result did not fit, when a lane of `lost` has a bit.
    pub(super) fn note_lost(&mut self, lanes: Lanes, lost: u8) {
        self.keep(lanes, lost);
        self.a.vi38(0x17, lost, 0, Rm::Reg(lost));
        let fits = self.a.label();
        self.a.jcc(Cc::E, fits);
        self.a.alu_imm(false, Alu::Or, exclusive(offset_of!(Cpu, fpsr)), FPSR_QC as i32);
        self.a.bind(fits);
    }

    /// Fills each lane with its highest bit.
    fn spread_sign(&mut self, size: u8, to: u8, from: u8) {
        self.a.vshift_imm(0x72, 4, to, from, 31);
        if size == 3 {
            self.a.vpshuf(Pp::P66, to, Rm::Reg(to), 0xf5);
        }
    }

    /// Shifts by the signed low byte of each lane of `rm`, to the right when it is negative.
    fn shift_by(&mut self, signed: bool, rounds: bool, lanes: Lanes, rn: u8, rm: u8) {
        match lanes.size {
            0 => self.shift_bytes(signed, rounds, lanes.q, rn, rm),
            1 => self.shift_halves(signed, rounds, rn, rm),
            size if signed => self.shift_signed(rounds, size, rn, rm),
            size => self.shift_unsigned(rounds, size, rn, rm),
        }
    }

    /// Each byte times `2 ^ (8 + distance)` in 16 bits, of which the upper half is the result.
    fn shift_bytes(&mut self, signed: bool, rounds: bool, q: bool, rn: u8, rm: u8) {
        let c = self.consts;
        let mut m = self.vvalue(rm, 1);
        if signed {
            // All distances from 8 to the right leave only signs.
            self.a.vi38(0x3c, 1, m, Rm::Near(c.minus8_b));
            m = 1;
        }
        // Distances outside get the highest bit, and the tables give zero for them.
        self.a.vi(0xfc, 1, m, Rm::Near(c.eight_b));
        self.a.vi(0xdc, 1, 1, Rm::Near(c.table_limit));
        self.a.vload(4, 2, Rm::Near(c.powers_low));
        self.a.vi38(0x00, 2, 2, Rm::Reg(1));
        self.a.vload(4, 0, Rm::Near(c.powers_high));
        self.a.vi38(0x00, 0, 0, Rm::Reg(1));
        self.a.vi(0x60, 1, 2, Rm::Reg(0));
        let widen = if signed { 0x20 } else { 0x30 };
        let product = |e: &mut Emit<'_>, r: u8| {
            e.a.vi(0xd5, r, r, Rm::Reg(2));
            if rounds {
                e.a.vi(0xfd, r, r, Rm::Near(c.half_h));
            }
            e.a.vshift_imm(0x71, 2, r, r, 8);
        };
        if !q {
            let n = self.vvalue(rn, 2);
            self.a.vi38(widen, 2, 0, Rm::Reg(n));
            product(self, 1);
            self.a.vi(0x67, 0, 1, Rm::Reg(1));
            return;
        }
        self.a.vi(0x68, 0, 2, Rm::Reg(0));
        let n = self.vvalue(rn, 2);
        self.a.vi38(widen, 2, 0, Rm::Reg(n));
        product(self, 1);
        self.a.vpshuf(Pp::P66, 2, self.vplace(rn), 0xee);
        self.a.vi38(widen, 2, 0, Rm::Reg(2));
        product(self, 0);
        self.a.vi(0x67, 0, 1, Rm::Reg(0));
    }

    /// Each lane in 32 bits, shifted to the left by 16 more than the distance. Bits 16 to 31 are the result.
    fn shift_halves(&mut self, signed: bool, rounds: bool, rn: u8, rm: u8) {
        let c = self.consts;
        let mut m = self.vvalue(rm, 1);
        if signed {
            // All distances from 16 to the right leave only signs.
            self.a.vi38(0x3c, 1, m, Rm::Near(c.minus16_b));
            m = 1;
        }
        self.a.vi(0xfc, 1, m, Rm::Near(c.sixteen_b));
        let right = if signed { 4 } else { 2 };
        let shift = |e: &mut Emit<'_>, r: u8, by: u8| {
            e.a.vi38(0x47, r, r, Rm::Reg(by));
            if rounds {
                e.a.vi(0xfe, r, r, Rm::Near(c.half_s));
            }
        };
        // The even lanes.
        let n = self.vvalue(rn, 2);
        self.a.vshift_imm(0x72, 6, 2, n, 16);
        self.a.vshift_imm(0x72, right, 2, 2, 16);
        self.a.vi(0xdb, 0, 1, Rm::Near(c.low_byte_s));
        shift(self, 2, 0);
        self.a.vshift_imm(0x72, 2, 2, 2, 16);
        // The odd ones.
        self.a.vshift_imm(0x72, 2, 1, 1, 16);
        self.a.vi(0xdb, 1, 1, Rm::Near(c.low_byte_s));
        let n = self.vvalue(rn, 0);
        self.a.vshift_imm(0x72, right, 0, n, 16);
        shift(self, 0, 1);
        self.a.vi3a(0x0e, 0, 2, Rm::Reg(0), 0xaa);
    }

    /// The distance in the low byte of each lane, as it is or for the other direction. `less` takes one from the latter.
    /// What goes the other way becomes at least as large as a lane, which the host shifts to zero.
    fn distance(&mut self, size: u8, to: u8, rm: u8, right: bool, less: bool) {
        let low = Rm::Near(if size == 3 { self.consts.low_byte_d } else { self.consts.low_byte_s });
        match (right, less) {
            (true, false) => {
                self.a.vzero(to);
                self.a.vi(0xf8 + size, to, to, self.vplace(rm));
                self.a.vi(0xdb, to, to, low);
            }
            // The bits of a number inverted are its negative less one.
            (true, true) => {
                let m = self.vvalue(rm, to);
                self.a.vi(0xdf, to, m, low);
            }
            _ => {
                let m = self.vvalue(rm, to);
                self.a.vi(0xdb, to, m, low);
            }
        }
    }

    /// Shifts each lane by the distance in the same lane: `op` 45 to the right, 46 the same with signs, 47 to the left.
    fn vshift(&mut self, op: u8, size: u8, to: u8, from: u8, by: u8) {
        self.a.vex(Pp::P66, 2, size == 3, false, op, to, from, Rm::Reg(by), 0);
    }

    /// One of both directions gives zero, so the result has the bits of both.
    fn shift_unsigned(&mut self, rounds: bool, size: u8, rn: u8, rm: u8) {
        let n = self.vvalue(rn, 0);
        self.distance(size, 1, rm, true, rounds);
        self.vshift(0x45, size, 1, n, 1);
        if rounds {
            // One step is left: half of it, and the bit that goes out.
            let one = if size == 3 { self.consts.ones_d } else { self.consts.ones_s };
            self.a.vshift_imm(0x70 + size, 2, 2, 1, 1);
            self.a.vi(0xdb, 1, 1, Rm::Near(one));
            self.a.vi(plus(size), 1, 1, Rm::Reg(2));
        }
        self.distance(size, 2, rm, false, false);
        self.vshift(0x47, size, 2, n, 2);
        self.a.vi(0xeb, 0, 1, Rm::Reg(2));
    }

    fn shift_signed(&mut self, rounds: bool, size: u8, rn: u8, rm: u8) {
        let n = self.vvalue(rn, 0);
        // XMM2: the lanes shifted to the right.
        if size == 2 && !rounds {
            self.distance(size, 2, rm, true, false);
            self.vshift(0x46, size, 2, n, 2);
        } else {
            // The bits of a negative number inverted are a positive one, which takes zeros from the left.
            self.a.vzero(1);
            let (map, greater) = if size == 3 { (2, 0x37) } else { (1, 0x66) };
            self.a.vex(Pp::P66, map, false, false, greater, 1, 1, Rm::Reg(n), 0);
            self.a.vi(0xef, 0, n, Rm::Reg(1));
            self.distance(size, 2, rm, true, rounds);
            self.vshift(0x45, size, 2, 0, 2);
            if rounds {
                // One step is left. Half of the number plus one, which is exact for the negative one too.
                self.a.vones(0);
                self.a.vi(0xf8 + size, 2, 2, Rm::Reg(0));
                self.a.vshift_imm(0x70 + size, 2, 2, 2, 1);
            }
            self.a.vi(0xef, 2, 2, Rm::Reg(1));
            if rounds {
                self.a.vi(0xf8 + size, 2, 2, Rm::Reg(1));
            }
        }
        // XMM1: the lanes shifted to the left.
        self.distance(size, 1, rm, false, false);
        let n = self.vvalue(rn, 0);
        self.vshift(0x47, size, 1, n, 1);
        // The sign of the distance selects.
        let m = self.vvalue(rm, 0);
        self.a.vshift_imm(0x70 + size, 6, 0, m, (8 << size) - 8);
        self.a.vi3a(0x48 + size, 0, 1, Rm::Reg(2), 0);
    }

    /// Sums and differences that stay within the range of a lane.
    fn within(&mut self, op: V3, lanes: Lanes, rn: u8, rm: u8) {
        let size = lanes.size;
        let signed = matches!(op, V3::Sqadd | V3::Sqsub);
        let adds = matches!(op, V3::Sqadd | V3::Uqadd);
        let wraps = if adds { plus(size) } else { 0xf8 + size };
        let n = self.vvalue(rn, 0);
        if size < 2 {
            let code = match (signed, adds) {
                (true, true) => 0xec,
                (true, false) => 0xe8,
                (false, true) => 0xdc,
                _ => 0xd8,
            };
            self.a.vi(wraps, 1, n, self.vplace(rm));
            self.a.vi(code + size, 0, n, self.vplace(rm));
            self.a.vi(0xef, 1, 1, Rm::Reg(0));
            return self.note_lost(lanes, 1);
        }
        self.a.vi(wraps, 2, n, self.vplace(rm));
        // The highest bit of XMM1: the result of a lane does not fit.
        match op {
            V3::Uqadd => {
                // Both have the bit, or one has it and the sum does not.
                self.a.vi(0xeb, 1, n, self.vplace(rm));
                self.a.vi(0xdf, 1, 2, Rm::Reg(1));
                self.a.vi(0xdb, 0, n, self.vplace(rm));
                self.a.vi(0xeb, 1, 1, Rm::Reg(0));
            }
            V3::Uqsub => {
                // Only the second has the bit, or both are the same there and the difference has it.
                self.a.vi(0xdf, 1, n, self.vplace(rm));
                self.a.vi(0xef, 0, n, self.vplace(rm));
                self.a.vi(0xdf, 0, 0, Rm::Reg(2));
                self.a.vi(0xeb, 1, 1, Rm::Reg(0));
            }
            _ => {
                // The sign is not the one of the first operand, though the second pulls to that side.
                self.a.vi(0xef, 1, if adds { 2 } else { n }, self.vplace(rm));
                self.a.vi(0xef, 0, n, Rm::Reg(2));
                self.a.vi(0xdb, 1, 1, Rm::Reg(0));
            }
        }
        self.spread_sign(size, 1, 1);
        self.note_lost(lanes, 1);
        match op {
            V3::Uqadd => self.a.vi(0xeb, 0, 2, Rm::Reg(1)),
            V3::Uqsub => self.a.vi(0xdf, 0, 1, Rm::Reg(2)),
            _ => {
                let n = self.vvalue(rn, 0);
                self.spread_sign(size, 0, n);
                self.a.vi(
                    0xef,
                    0,
                    0,
                    Rm::Near(if size == 3 { self.consts.abs_d } else { self.consts.abs_s }),
                );
                // The limit where the result is lost.
                self.a.vi(0xef, 0, 0, Rm::Reg(2));
                self.a.vi(0xdb, 0, 0, Rm::Reg(1));
                self.a.vi(0xef, 0, 0, Rm::Reg(2));
            }
        }
    }

    /// How many zeros a lane has before its first one, or how many bits behind the sign are the same as it.
    pub(super) fn leading(&mut self, signs: bool, size: u8, rn: u8) {
        let c = self.consts;
        let n = self.vvalue(rn, 0);
        self.a.vmov(0, n);
        if signs {
            // A bit is set where it differs from the one before, and the lowest one ends the count.
            self.a.vi(plus(size), 1, 0, Rm::Reg(0));
            self.a.vi(0xef, 0, 0, Rm::Reg(1));
            self.a.vi(0xeb, 0, 0, Rm::Near([c.ones_b, c.ones_h, c.ones_s][size as usize]));
        }
        self.a.vshift_imm(0x71, 2, 1, 0, 4);
        self.a.vi(0xdb, 1, 1, Rm::Near(c.low_nibbles));
        self.a.vload(4, 2, Rm::Near(c.zeros_high));
        self.a.vi38(0x00, 1, 2, Rm::Reg(1));
        self.a.vi(0xdb, 0, 0, Rm::Near(c.low_nibbles));
        self.a.vload(4, 2, Rm::Near(c.zeros_low));
        self.a.vi38(0x00, 0, 2, Rm::Reg(0));
        self.a.vi(0xda, 0, 0, Rm::Reg(1));
        // The lower half of a lane counts where the upper one has nothing but zeros.
        for half in 0..size {
            let all = if half == 0 { c.eight_b } else { c.sixteen_h };
            self.a.vi(0x74 + half, 1, 0, Rm::Near(all));
            self.a.vshift_imm(0x71 + half, 2, 1, 1, 8 << half);
            self.a.vi(0xdb, 1, 1, Rm::Reg(0));
            self.a.vshift_imm(0x71 + half, 2, 0, 0, 8 << half);
            self.a.vi(plus(half + 1), 0, 0, Rm::Reg(1));
        }
    }

    /// The absolute value or the negative one, within the range of a lane. Only the smallest number has none.
    pub(super) fn turn(&mut self, negative: bool, lanes: Lanes, rd: u8, rn: u8) {
        let c = self.consts;
        let size = lanes.size;
        let n = self.vvalue(rn, 0);
        if negative {
            self.a.vzero(1);
            self.a.vi(0xf8 + size, 0, 1, Rm::Reg(n));
        } else {
            self.a.vi38(0x1c + size, 0, 0, Rm::Reg(n));
        }
        let least = [c.sign_b, c.sign_h, c.sign_s, c.sign_d][size as usize];
        let (map, equal) = if size == 3 { (2, 0x29) } else { (1, 0x74 + size) };
        self.a.vex(Pp::P66, map, false, false, equal, 1, 0, Rm::Near(least), 0);
        self.a.vi(0xef, 0, 0, Rm::Reg(1));
        self.note_lost(lanes, 1);
        self.finish(lanes.q && !lanes.scalar, rd, 0);
    }

    /// Adds signed lanes of 1 or 2 bytes to those of `rd`, which have no sign.
    pub(super) fn add_signed(&mut self, lanes: Lanes, rd: u8, rn: u8) {
        let size = lanes.size;
        let n = self.vvalue(rn, 2);
        // The positive ones are added, and what the negative ones have is taken away.
        self.a.vzero(0);
        let (map, larger) = extreme(true, true, size);
        self.a.vex(Pp::P66, map, false, false, larger, 0, 0, Rm::Reg(n), 0);
        self.a.vi(0xf8 + size, 1, 0, Rm::Reg(n));
        self.a.vi(0xdc + size, 0, 0, self.vplace(rd));
        self.a.vi(0xd8 + size, 0, 0, Rm::Reg(1));
        self.a.vi(plus(size), 1, n, self.vplace(rd));
        self.a.vi(0xef, 1, 1, Rm::Reg(0));
        self.note_lost(lanes, 1);
        self.finish(lanes.q, rd, 0);
    }

    /// Half of a sum or a difference, rounded down or up.
    fn half(&mut self, op: V3, size: u8, rn: u8, rm: u8) {
        use V3::*;
        let c = self.consts;
        let signed = matches!(op, Shadd | Srhadd | Shsub);
        let mut n = self.vvalue(rn, 0);
        let mut m = self.vplace(rm);
        if size == 2 {
            // A sum is the bits of both twice, and the bits of one of them.
            self.a.vi(0xef, 2, n, m);
            self.a.vshift_imm(0x72, if signed { 4 } else { 2 }, 2, 2, 1);
            match op {
                Shadd | Uhadd => {
                    self.a.vi(0xdb, 0, n, m);
                    self.a.vi(0xfe, 0, 0, Rm::Reg(2));
                }
                Srhadd | Urhadd => {
                    self.a.vi(0xeb, 0, n, m);
                    self.a.vi(0xfa, 0, 0, Rm::Reg(2));
                }
                _ => {
                    self.a.vi(0xdf, 1, n, m);
                    self.a.vi(0xfa, 0, 2, Rm::Reg(1));
                }
            }
            return;
        }
        let (sign, one) = if size == 0 { (c.sign_b, c.ones_b) } else { (c.sign_h, c.ones_h) };
        let (average, minus) = (if size == 0 { 0xe0 } else { 0xe3 }, 0xf8 + size);
        if signed {
            // The host has averages of numbers without a sign. With the highest bit inverted the order is the same.
            let old = self.vvalue(rm, 1);
            self.a.vi(0xef, 1, old, Rm::Near(sign));
            self.a.vi(0xef, 0, n, Rm::Near(sign));
            (n, m) = (0, Rm::Reg(1));
        }
        match op {
            Shsub | Uhsub => {
                self.a.vi(average, 1, n, m);
                self.a.vi(minus, 0, n, Rm::Reg(1));
                return;
            }
            Shadd | Uhadd => {
                // The average is rounded up where the lowest bits differ.
                self.a.vi(0xef, 2, n, m);
                self.a.vi(0xdb, 2, 2, Rm::Near(one));
                self.a.vi(average, 0, n, m);
                self.a.vi(minus, 0, 0, Rm::Reg(2));
            }
            _ => self.a.vi(average, 0, n, m),
        }
        if signed {
            self.a.vi(0xef, 0, 0, Rm::Near(sign));
        }
    }

    /// The upper half of twice the product. `m` may be XMM1.
    pub(super) fn high_half(&mut self, rounds: bool, lanes: Lanes, rn: u8, m: Rm) {
        let c = self.consts;
        let n = self.vvalue(rn, 0);
        // The one product that does not fit becomes the smallest number, which no other product gives.
        let (equal, least) = if lanes.size == 1 { (0x75, c.sign_h) } else { (0x76, c.sign_s) };
        if lanes.size == 1 {
            if rounds {
                self.a.vi38(0x0b, 0, n, m);
            } else {
                self.a.vi(0xe5, 2, n, m);
                self.a.vi(0xd5, 0, n, m);
                self.a.vshift_imm(0x71, 2, 0, 0, 15);
                self.a.vi(0xfd, 2, 2, Rm::Reg(2));
                self.a.vi(0xeb, 0, 0, Rm::Reg(2));
            }
        } else {
            self.a.vi38(0x28, 2, n, m);
            self.a.vpshuf(Pp::P66, 0, Rm::Reg(n), 0xf5);
            self.a.vpshuf(Pp::P66, 1, m, 0xf5);
            self.a.vi38(0x28, 0, 0, Rm::Reg(1));
            for r in [0, 2] {
                if rounds {
                    self.a.vi(0xd4, r, r, Rm::Near(c.quarter_d));
                }
                self.a.vi(0xd4, r, r, Rm::Reg(r));
            }
            self.a.vshift_imm(0x73, 2, 2, 2, 32);
            self.a.vi3a(0x0e, 0, 2, Rm::Reg(0), 0xcc);
        }
        self.a.vi(equal, 1, 0, Rm::Near(least));
        self.a.vi(0xef, 0, 0, Rm::Reg(1));
        self.note_lost(lanes, 1);
        self.keep(lanes, 0);
    }

    /// Takes the lanes of `from` to half their width and keeps them within `range`. The result is in the low half of XMM0.
    /// `lanes` has the size of the result.
    pub(super) fn narrow_within(&mut self, range: Range, lanes: Lanes, from: u8) {
        let c = self.consts;
        // The lanes of the operand that count.
        let whole = Lanes { q: true, size: lanes.size + 1, ..lanes };
        if lanes.size == 2 {
            self.a.vpshuf(Pp::P66, 2, Rm::Reg(from), 0x08);
            self.a.vpshuf(Pp::P66, 1, Rm::Reg(from), 0x0d);
            // XMM0: where the upper half has nothing but the sign.
            if range == Range::Signed {
                self.a.vshift_imm(0x72, 4, 0, 2, 31);
            } else {
                self.a.vzero(0);
            }
            self.a.vi(0x76, 0, 0, Rm::Reg(1));
            self.a.vi(0xdb, 2, 2, Rm::Reg(0));
            self.a.vi(0xef, 0, 0, Rm::Near(c.all));
            // XMM1: the limit on the side of the number.
            match range {
                Range::Signed => {
                    self.a.vshift_imm(0x72, 4, 1, 1, 31);
                    self.a.vi(0xef, 1, 1, Rm::Near(c.abs_s));
                    self.a.vi(0xdb, 1, 1, Rm::Reg(0));
                }
                Range::Unsigned => self.a.vmov(1, 0),
                Range::Positive => {
                    self.a.vshift_imm(0x72, 4, 1, 1, 31);
                    self.a.vi(0xdf, 1, 1, Rm::Reg(0));
                }
            }
            self.a.vi(0xeb, 2, 2, Rm::Reg(1));
            self.note_lost(Lanes { q: false, ..lanes }, 0);
            self.a.vlow64(0, 2);
        } else {
            let words = lanes.size == 0;
            let (pack, widen): ((u8, u8), u8) = match (range, words) {
                (Range::Signed, true) => ((1, 0x63), 0x20),
                (Range::Signed, _) => ((1, 0x6b), 0x23),
                (_, true) => ((1, 0x67), 0x30),
                _ => ((2, 0x2b), 0x33),
            };
            if range == Range::Unsigned {
                // The host takes its operands as signed numbers.
                let (least, limit) = if words { (0x3a, c.low_bytes) } else { (0x3b, c.low_halves) };
                self.a.vi38(least, 2, from, Rm::Near(limit));
                self.a.vi(0xef, 1, 2, Rm::Reg(from));
                self.a.vex(Pp::P66, pack.0, false, false, pack.1, 2, 2, Rm::Reg(2), 0);
            } else {
                self.a.vex(Pp::P66, pack.0, false, false, pack.1, 2, from, Rm::Reg(from), 0);
                self.a.vi38(widen, 1, 0, Rm::Reg(2));
                self.a.vi(0xef, 1, 1, Rm::Reg(from));
            }
            self.note_lost(whole, 1);
            self.a.vlow64(0, 2);
        }
        if lanes.scalar {
            self.keep(lanes, 0);
        }
    }
}
