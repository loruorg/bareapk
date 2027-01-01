//! Translation of scalar floating point, and the parts that vectors share.
//!
//! The control word of the host raises a fault for "invalid operation". That is every case in which a NaN comes out that would
//! differ from the guest's: the interpreter repeats the instruction then. Two NaNs that meet in one fused multiplication and
//! addition may come out in another order. Tininess is found after rounding, so the underflow flag can differ at the border.

use super::super::inst::*;
use super::asm::*;
use super::emit::{Emit, Kind, Upper};

/// The constant of `vround` for a mode. Bit 3 keeps "inexact" quiet.
fn rounding(r: Round) -> Option<u8> {
    match r {
        Round::Nearest => Some(8),
        Round::Down => Some(9),
        Round::Up => Some(10),
        Round::Zero => Some(11),
        Round::Away => None,
    }
}

impl Emit<'_> {
    pub(super) fn float(&mut self, i: &Inst) -> bool {
        match *i {
            Inst::FpCompare { ty, rn, rm, zero, .. } => {
                let n = self.vvalue(rn, 0);
                let m = if zero {
                    self.a.vzero(1);
                    Rm::Reg(1)
                } else {
                    self.vplace(rm)
                };
                self.a.vex(if ty == 1 { Pp::P66 } else { Pp::None }, 1, false, false, 0x2e, n, 0, m, 0);
                self.set_flags(Kind::Fp);
            }
            Inst::FpCondCompare { ty, rn, rm, nzcv, cond, .. } => {
                let (skip, end) = (self.a.label(), self.a.label());
                if cond < 14 {
                    let t = self.test(cond ^ 1);
                    self.jump_if(t, skip);
                }
                let n = self.vvalue(rn, 0);
                let m = self.vplace(rm);
                self.a.vex(if ty == 1 { Pp::P66 } else { Pp::None }, 1, false, false, 0x2e, n, 0, m, 0);
                // Both ways end in the same form.
                self.set_flags(Kind::Fp);
                self.normalize_flags();
                if cond < 14 {
                    self.a.jmp(end);
                    self.a.bind(skip);
                    let bit = |k: u8| (nzcv >> k & 1) as u64;
                    self.a.mov_imm(RAX, bit(3) << 15 | bit(2) << 14 | bit(1) << 8 | bit(0));
                    self.a.add_al(0x7f);
                    self.a.sahf();
                    self.a.bind(end);
                }
                self.set_flags(Kind::Add);
            }
            Inst::FpSelect { ty, rd, rn, rm, cond } => {
                let t = self.test(cond);
                let (yes, end) = (self.a.label(), self.a.label());
                self.jump_if(t, yes);
                self.scalar_copy(ty, 0, rm);
                self.a.jmp(end);
                self.a.bind(yes);
                self.scalar_copy(ty, 0, rn);
                self.a.bind(end);
                self.vput(rd, 0);
            }
            Inst::Fp1 { op, ty, rd, rn } => return self.fp1(op, ty, rd, rn),
            Inst::Fp2 { op, ty, rd, rn, rm } => return self.fp2(op, ty, rd, rn, rm),
            Inst::Fp3 { op, ty, rd, rn, rm, ra } => {
                let double = ty == 1;
                // Numbers in the names of the forms: which operands are multiplied. 231 is `d = a * b + d`.
                let code = match op {
                    Fp3::Madd => 0xb9,
                    Fp3::Msub => 0xbd,
                    // `-a - n * m` and `n * m - a`.
                    Fp3::Nmadd => 0xbf,
                    Fp3::Nmsub => 0xbb,
                };
                let enough = if double { Upper::Clean64 } else { Upper::Clean32 };
                let is_free = rd == ra || rd != rn && rd != rm;
                if self.upper[ra as usize] >= enough && is_free && !self.runtime.options.default_nan {
                    // In the place of the result. A fault comes before it is written, and its old value is `ra` or nothing.
                    let d = self.vtarget(rd, 0);
                    self.vcopy(ra, d);
                    let n = self.vvalue(rn, 1);
                    let m = self.vplace(rm);
                    self.a.vex(Pp::P66, 2, double, false, code, d, n, m, 0);
                    self.vput(rd, d);
                    return true;
                }
                let a = self.vvalue(ra, 0);
                self.a.vmov(0, a);
                let n = self.vvalue(rn, 1);
                let m = self.vplace(rm);
                self.a.vex(Pp::P66, 2, double, false, code, 0, n, m, 0);
                self.finish_scalar(double, self.upper[ra as usize], rd, 0);
            }
            Inst::FpImm { rd, bits, .. } => {
                let d = self.vtarget(rd, 0);
                if bits == 0 {
                    self.a.vzero(d);
                } else {
                    self.a.mov_imm(RAX, bits);
                    self.a.vmov_from(true, d, Rm::Reg(RAX));
                }
                self.vput(rd, d);
            }
            Inst::FmovToInt { size, top, rd, rn } => {
                if rd == 31 {
                    return true;
                }
                let d = self.target_of(rd, RAX);
                let n = self.vvalue(rn, 0);
                if top {
                    self.extract(3, Rm::Reg(d), n, 1);
                } else {
                    self.a.vmov_to(size == 3, Rm::Reg(d), n);
                }
                self.put(rd, d);
            }
            Inst::FmovFromInt { size, top, rd, rn } => {
                let n = self.value(rn, RAX);
                let d = self.vtarget(rd, 0);
                if top {
                    let old = self.vvalue(rd, 0);
                    self.insert(3, d, old, Rm::Reg(n), 1);
                } else {
                    self.a.vmov_from(size == 3, d, Rm::Reg(n));
                }
                self.vput(rd, d);
            }
            Inst::FpToInt { sf, ty, round, unsigned, rd, rn, fraction } => {
                if fraction != 0 {
                    return false;
                }
                self.fp_to_int(sf, ty == 1, round, unsigned, rd, rn);
            }
            Inst::IntToFp { sf, ty, unsigned, rd, rn, fraction } => {
                if fraction != 0 {
                    return false;
                }
                let double = ty == 1;
                let mut n = self.value(rn, RAX);
                let back = self.a.label();
                let mut wide = sf;
                if !sf && unsigned {
                    // 32 bits without a sign fit into 64 bits with one.
                    self.a.mov(false, RAX, Rm::Reg(n));
                    (n, wide) = (RAX, true);
                } else if unsigned {
                    let slow = self.slow(back);
                    self.a.test(true, Rm::Reg(n), n);
                    self.a.jcc(Cc::S, slow);
                }
                let d = self.vtarget(rd, 0);
                // The old value of the target would make the result wait for it.
                self.a.vzero(d);
                self.a.vex(if double { Pp::F2 } else { Pp::F3 }, 1, wide, false, 0x2a, d, d, Rm::Reg(n), 0);
                self.vput(rd, d);
                self.a.bind(back);
            }
            _ => return false,
        }
        true
    }

    /// With the default NaN as the only result, looks for a NaN in XMM0 and lets the interpreter do the work then. The caller
    /// binds the label after it has stored the result.
    pub(super) fn check_nan(&mut self, double: bool) -> Option<Label> {
        if !self.runtime.options.default_nan {
            return None;
        }
        let back = self.a.label();
        let slow = self.slow(back);
        self.a.vfp_imm(0xc2, double, false, 1, 0, Rm::Reg(0), 3);
        self.a.vi38(0x17, 1, 0, Rm::Reg(1));
        self.a.jcc(Cc::Ne, slow);
        Some(back)
    }

    /// Turns the flags of `vucomisd` into those of an addition.
    fn normalize_flags(&mut self) {
        self.a.lahf();
        self.a.ah_to_rax();
        self.a.lea(true, RCX, Rm::Near(self.consts.fp_flags));
        self.a.movzx(1, RAX, Rm::Mem(RCX, Some((RAX, 1)), 0));
        self.a.add_al(0x7f);
        self.a.sahf();
    }

    /// Copies a scalar and clears everything above it.
    fn scalar_copy(&mut self, ty: u8, to: u8, r: u8) {
        match self.vplace(r) {
            Rm::Reg(h) if ty == 1 => self.a.vlow64(to, h),
            Rm::Reg(h) => self.a.vlow32(to, h),
            m => self.a.vload(if ty == 1 { 3 } else { 2 }, to, m),
        }
    }

    /// Clears what is above a scalar result, if the operand that gave the upper part was not clean.
    fn finish_scalar(&mut self, double: bool, upper: Upper, rd: u8, from: u8) {
        if self.runtime.options.default_nan && from == 0 {
            if double {
                self.a.vlow64(0, 0)
            } else {
                self.a.vlow32(0, 0)
            }
            let back = self.check_nan(double);
            self.vput(rd, 0);
            if let Some(l) = back {
                self.a.bind(l);
            }
            return;
        }
        let enough = if double { Upper::Clean64 } else { Upper::Clean32 };
        if upper >= enough {
            self.vput(rd, from);
        } else {
            let d = self.vtarget(rd, from);
            if double {
                self.a.vlow64(d, from)
            } else {
                self.a.vlow32(d, from)
            }
            self.vput(rd, d);
        }
    }

    fn fp1(&mut self, op: Fp1, ty: u8, rd: u8, rn: u8) -> bool {
        let double = ty == 1;
        match op {
            Fp1::Mov => {
                let d = self.vtarget(rd, 0);
                self.scalar_copy(ty, d, rn);
                self.vput(rd, d);
            }
            Fp1::Abs | Fp1::Neg => {
                self.scalar_copy(ty, 0, rn);
                let c = self.consts;
                // The mask has other bits set too, but they meet zeros. For the sign they must not.
                if op == Fp1::Abs {
                    self.a.vi(0xdb, 0, 0, Rm::Near(if double { c.abs_d } else { c.abs_s }));
                } else {
                    self.a.vload(
                        if double { 3 } else { 2 },
                        1,
                        Rm::Near(if double { c.sign_d } else { c.sign_s }),
                    );
                    self.a.vi(0xef, 0, 0, Rm::Reg(1));
                }
                self.vput(rd, 0);
            }
            Fp1::Sqrt => {
                let n = self.vvalue(rn, 0);
                self.a.vfp(0x51, double, true, 0, n, Rm::Reg(n));
                self.finish_scalar(double, self.upper[rn as usize], rd, 0);
            }
            Fp1::Cvt(to) => match (ty, to) {
                (0, 1) | (1, 0) => {
                    let n = self.vvalue(rn, 0);
                    self.a.vzero(1);
                    self.a.vfp(0x5a, double, true, 0, 1, Rm::Reg(n));
                    self.finish_scalar(to == 1, Upper::Clean32, rd, 0);
                }
                (3, 0) => {
                    let n = self.vvalue(rn, 0);
                    self.a.vi38(0x13, 0, 0, Rm::Reg(n));
                    self.scalar_down(false, rd, 0);
                }
                (0, 3) => {
                    self.scalar_copy(0, 0, rn);
                    // Rounds as the control word says.
                    self.a.vex(Pp::P66, 3, false, false, 0x1d, 0, 0, Rm::Reg(0), 1);
                    self.a.code.push(4);
                    self.a.vlow32(0, 0);
                    if self.runtime.options.default_nan {
                        return false;
                    }
                    self.vput(rd, 0);
                }
                _ => return false,
            },
            Fp1::Rint(round) => {
                let n = self.vvalue(rn, 0);
                let r = match rounding(round) {
                    Some(mode) => {
                        self.a.vi3a(if double { 0x0b } else { 0x0a }, 0, n, Rm::Reg(n), mode);
                        0
                    }
                    None => self.round_away(double, true, n),
                };
                self.scalar_down(double, rd, r);
            }
            Fp1::RintCurrent { exact } => {
                let n = self.vvalue(rn, 0);
                let mode = if exact { 4 } else { 12 };
                self.a.vi3a(if double { 0x0b } else { 0x0a }, 0, n, Rm::Reg(n), mode);
                self.scalar_down(double, rd, 0);
            }
        }
        true
    }

    /// Stores a scalar whose upper part has anything.
    pub(super) fn scalar_down(&mut self, double: bool, rd: u8, from: u8) {
        self.finish_scalar(double, Upper::Unknown, rd, from);
    }

    /// Rounds half away from zero, in every rounding mode: cuts off, and adds one where a half or more was lost. Returns the
    /// register with the result, one of XMM0 and XMM1.
    pub(super) fn round_away(&mut self, double: bool, scalar: bool, from: u8) -> u8 {
        let c = self.consts;
        let pick = |s: u64, d: u64| Rm::Near(if double { d } else { s });
        let to = if from <= 1 { from } else { 0 };
        let lost = 1 - to;
        if scalar {
            self.a.vi3a(if double { 0x0b } else { 0x0a }, 2, from, Rm::Reg(from), 11);
        } else {
            self.a.vi3a(if double { 0x09 } else { 0x08 }, 2, 0, Rm::Reg(from), 11);
        }
        self.a.vfp(0x5c, double, scalar, lost, from, Rm::Reg(2));
        self.a.vi(0xdb, lost, lost, pick(c.abs_s, c.abs_d));
        // 29 is "greater or equal" without a fault.
        self.a.vfp_imm(0xc2, double, false, lost, lost, pick(c.point5_s, c.point5_d), 29);
        self.a.vi(0xdb, lost, lost, pick(c.one_s, c.one_d));
        self.a.vi(0xdb, to, from, pick(c.sign_s, c.sign_d));
        self.a.vi(0xeb, lost, lost, Rm::Reg(to));
        self.a.vfp(0x58, double, scalar, to, 2, Rm::Reg(lost));
        to
    }

    /// True for a calculation that has often had no number as its result.
    pub(super) fn is_invalid(&self, i: &Inst) -> bool {
        self.region.invalid.get(self.index) == Some(&true)
            && matches!(
                i,
                Inst::Fp1 { .. }
                    | Inst::Fp2 { .. }
                    | Inst::Fp3 { .. }
                    | Inst::FpPair { .. }
                    | Inst::V2Fp { .. }
                    | Inst::V3Fp { .. }
                    | Inst::VIndexed { op: VIndexed::Fp(_), .. }
            )
    }

    /// Such a calculation in a form without a signal. False leaves it to a call of the interpreter.
    pub(super) fn without_signal(&mut self, i: &Inst) -> bool {
        let Inst::Fp2 { op: op @ (Fp2::Add | Fp2::Sub | Fp2::Mul | Fp2::Div), ty: ty @ (0 | 1), rd, rn, rm } =
            *i
        else {
            return false;
        };
        // No number comes from infinity less itself or divided by itself, and from zero divided by zero or times infinity. In
        // all of them the first operand is zero or infinite, and the interpreter gets those.
        let (double, minds_zero) = (ty == 1, matches!(op, Fp2::Mul | Fp2::Div));
        let back = self.a.label();
        let slow = self.slow(back);
        let n = self.vvalue(rn, 0);
        self.a.vmov_to(double, Rm::Reg(RAX), n);
        // Without its sign, infinity is above all numbers. One less, and zero is above it.
        self.a.alu(double, Alu::Add, RAX, Rm::Reg(RAX));
        if minds_zero {
            self.a.alu_imm(double, Alu::Sub, Rm::Reg(RAX), 1);
        }
        let infinity = if double { 0xffe0_0000_0000_0000 } else { 0xff00_0000 };
        self.a.mov_imm(RCX, infinity - minds_zero as u64);
        self.a.alu(double, Alu::Cmp, RAX, Rm::Reg(RCX));
        self.a.jcc(Cc::Ae, slow);
        let done = self.fp2(op, ty, rd, rn, rm);
        self.a.bind(back);
        done
    }

    fn fp2(&mut self, op: Fp2, ty: u8, rd: u8, rn: u8, rm: u8) -> bool {
        let double = ty == 1;
        let code = match op {
            Fp2::Add => 0x58,
            Fp2::Sub => 0x5c,
            Fp2::Mul | Fp2::Nmul => 0x59,
            Fp2::Div => 0x5e,
            Fp2::Max | Fp2::Min | Fp2::MaxNm | Fp2::MinNm => {
                self.extreme(op, double, rd, rn, rm);
                return true;
            }
        };
        let n = self.vvalue(rn, 0);
        let m = self.vplace(rm);
        let upper = self.upper[rn as usize];
        let enough = if double { Upper::Clean64 } else { Upper::Clean32 };
        if upper >= enough && op != Fp2::Nmul && !self.runtime.options.default_nan {
            let d = self.vtarget(rd, 0);
            self.a.vfp(code, double, true, d, n, m);
            self.vput(rd, d);
            return true;
        }
        self.a.vfp(code, double, true, 0, n, m);
        if op == Fp2::Nmul {
            let c = self.consts;
            self.a.vi(0xef, 0, 0, Rm::Near(if double { c.sign_d } else { c.sign_s }));
            // A NaN is still one with the other sign.
            self.scalar_down(double, rd, 0);
        } else {
            self.finish_scalar(double, upper, rd, 0);
        }
        true
    }

    /// Minimum and maximum. A NaN is for the interpreter.
    fn extreme(&mut self, op: Fp2, double: bool, rd: u8, rn: u8, rm: u8) {
        let n = self.vvalue(rn, 0);
        let m = self.vvalue(rm, 1);
        self.extreme_of(matches!(op, Fp2::Max | Fp2::MaxNm), double, rd, n, m);
    }

    /// The same for the lowest lanes of two registers of the host.
    pub(super) fn extreme_of(&mut self, max: bool, double: bool, rd: u8, n: u8, m: u8) {
        let back = self.a.label();
        let slow = self.slow(back);
        self.a.vex(if double { Pp::P66 } else { Pp::None }, 1, false, false, 0x2e, n, 0, Rm::Reg(m), 0);
        self.a.jcc(Cc::P, slow);
        self.both_orders(max, double, true, n, m);
        self.scalar_down(double, rd, 0);
        self.a.bind(back);
    }

    fn fp_to_int(&mut self, sf: bool, double: bool, round: Round, unsigned: bool, rd: u8, rn: u8) {
        let back = self.a.label();
        let slow = self.slow(back);
        let c = self.consts;
        let n = self.vvalue(rn, 0);
        // Out of range, or no number: the interpreter saturates.
        let (abs, limit) = match (double, sf || unsigned) {
            (true, true) => (c.abs_d, c.two63_d),
            (false, true) => (c.abs_s, c.two63_s),
            (true, false) => (c.abs_d, c.two31_d),
            (false, false) => (c.abs_s, c.two31_s),
        };
        self.a.vi(0xdb, 1, n, Rm::Near(abs));
        self.a.vex(if double { Pp::P66 } else { Pp::None }, 1, false, false, 0x2e, 1, 0, Rm::Near(limit), 0);
        // "Below" is also true for a NaN, whose parity says so.
        self.a.jcc(Cc::P, slow);
        self.a.jcc(Cc::Ae, slow);
        let from = match rounding(round) {
            Some(11) => n,
            Some(mode) => {
                self.a.vi3a(if double { 0x0b } else { 0x0a }, 1, n, Rm::Reg(n), mode);
                1
            }
            None => self.round_away(double, true, n),
        };
        let wide = sf || unsigned;
        self.a.vex(if double { Pp::F2 } else { Pp::F3 }, 1, wide, false, 0x2c, RAX, 0, Rm::Reg(from), 0);
        if unsigned {
            // Negative results and those above 32 bits are out of range.
            self.a.mov(true, RCX, Rm::Reg(RAX));
            if sf {
                self.a.test(true, Rm::Reg(RCX), RCX);
                self.a.jcc(Cc::S, slow);
            } else {
                self.a.shift_imm(true, Sh::Shr, Rm::Reg(RCX), 32);
                self.a.jcc(Cc::Ne, slow);
            }
        } else if !sf {
            // Rounding can lead out of the range at its upper end.
            if !matches!(round, Round::Zero) {
                self.a.alu_imm(false, Alu::Cmp, Rm::Reg(RAX), i32::MIN);
                self.a.jcc(Cc::E, slow);
            }
        }
        self.put(rd, RAX);
        self.a.bind(back);
    }

    pub(super) fn vector_rounding(&self, r: Round) -> Option<u8> {
        rounding(r)
    }
}
