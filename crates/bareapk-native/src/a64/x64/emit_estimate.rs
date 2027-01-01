//! Estimates of reciprocals and of their square roots, and the steps from there to the exact result.

use super::asm::*;
use super::emit::Emit;
use super::emit_vec_int::Lanes;

impl Emit<'_> {
    /// An estimate in single precision. The guest takes 8 bits from a table. A division gives the same ones: no entry is so
    /// near to a border that the rounding of the host could change it.
    pub(super) fn estimate(&mut self, root: bool, lanes: Lanes, rd: u8, rn: u8) -> bool {
        let c = self.consts;
        let back = self.a.label();
        let slow = self.slow(back);
        // Lanes that do not count get a number from one that does.
        let all = match lanes {
            Lanes { scalar: true, .. } => 0,
            Lanes { q: false, .. } => 0x44,
            _ => 0xe4,
        };
        self.a.vpshuf(Pp::P66, 0, self.vplace(rn), all);
        // Zeros, infinities and very small or large numbers are rare, and so are roots of negative ones.
        let most = if root {
            self.a.vi(0xfa, 1, 0, Rm::Near(c.normal_s));
            c.root_most
        } else {
            self.a.vi(0xdb, 1, 0, Rm::Near(c.abs_s));
            self.a.vi(0xfa, 1, 1, Rm::Near(c.normal_s));
            c.reciprocal_most
        };
        self.a.vi38(0x3f, 2, 1, Rm::Near(most));
        self.a.vi(0x76, 2, 2, Rm::Reg(1));
        self.a.vi38(0x17, 2, 0, Rm::Reg(2));
        self.a.jcc(Cc::Ne, slow);
        // XMM1: the number whose whole part is twice the result, or one less.
        if root {
            // The number with an exponent of 8 or 9, and a one behind the 7 bits that count.
            self.a.vi(0xef, 1, 0, Rm::Near(c.normal_s));
            self.a.vi(0xdb, 1, 1, Rm::Near(c.root_bits));
            self.a.vi(0xfe, 1, 1, Rm::Near(c.root_base));
            self.a.vfp(0x51, false, false, 1, 0, Rm::Reg(1));
            self.a.vload(4, 2, Rm::Near(c.two14_s));
        } else {
            // 513 and twice the 8 bits that count.
            self.a.vshift_imm(0x72, 2, 1, 0, 14);
            self.a.vi(0xdb, 1, 1, Rm::Near(c.reciprocal_bits));
            self.a.vi(0xeb, 1, 1, Rm::Near(c.reciprocal_base));
            self.a.vex(Pp::None, 1, false, false, 0x5b, 1, 0, Rm::Reg(1), 0);
            self.a.vload(4, 2, Rm::Near(c.two19_s));
        }
        self.a.vfp(0x5e, false, false, 1, 2, Rm::Reg(1));
        self.a.vex(Pp::F3, 1, false, false, 0x5b, 1, 0, Rm::Reg(1), 0);
        self.a.vi(0xfa, 1, 1, Rm::Near(c.all));
        self.a.vshift_imm(0x72, 2, 1, 1, 1);
        // Its highest bit adds one to the exponent, which is one less for that.
        self.a.vshift_imm(0x72, 6, 1, 1, 15);
        if root {
            self.a.vshift_imm(0x72, 2, 2, 0, 23);
            self.a.vload(4, 0, Rm::Near(c.root_exponent));
            self.a.vi(0xfa, 2, 0, Rm::Reg(2));
            self.a.vshift_imm(0x72, 2, 2, 2, 1);
            self.a.vshift_imm(0x72, 6, 2, 2, 23);
            self.a.vi(0xfe, 0, 1, Rm::Reg(2));
        } else {
            self.a.vi(0xdb, 2, 0, Rm::Near(c.infinity_s));
            self.a.vi(0xfe, 1, 1, Rm::Near(c.reciprocal_most));
            self.a.vi(0xfa, 1, 1, Rm::Reg(2));
            self.a.vi(0xdb, 0, 0, Rm::Near(c.sign_s));
            self.a.vi(0xeb, 0, 0, Rm::Reg(1));
        }
        self.keep(lanes, 0);
        self.vput(rd, 0);
        self.a.bind(back);
        true
    }

    /// A step: `2 - a * b`, or half of `3 - a * b`, rounded once. XMM0 and XMM1 have the operands.
    pub(super) fn estimate_step(&mut self, root: bool, lanes: Lanes, rd: u8) -> bool {
        let c = self.consts;
        let double = lanes.size == 3;
        let pick = |single: u64, other: u64| Rm::Near(if double { other } else { single });
        let back = self.a.label();
        let slow = self.slow(back);
        self.keep(lanes, 0);
        self.keep(lanes, 1);
        let mut from = pick(c.two_s, c.two_d);
        if root {
            // The half is taken from the first operand, because the product of both can be too large where half of it is not. A
            // number that is too small for that goes to the interpreter.
            self.a.vi(0xdb, 2, 0, pick(c.abs_s, c.abs_d));
            self.a.vfp_imm(0xc2, double, false, 2, 2, pick(c.halved_s, c.halved_d), 17);
            self.a.vfp(0x59, double, false, 0, 0, pick(c.point5_s, c.point5_d));
            from = pick(c.three_halves_s, c.three_halves_d);
        }
        self.a.vex(Pp::P66, 2, double, false, 0xac, 0, 1, from, 0);
        // So does a NaN, which gets the other sign on arm64.
        self.a.vfp_imm(0xc2, double, false, 1, 0, Rm::Reg(0), 3);
        if root {
            self.a.vi(0xeb, 1, 1, Rm::Reg(2));
        }
        self.a.vi38(0x17, 1, 0, Rm::Reg(1));
        self.a.jcc(Cc::Ne, slow);
        self.keep(lanes, 0);
        self.vput(rd, 0);
        self.a.bind(back);
        true
    }
}
