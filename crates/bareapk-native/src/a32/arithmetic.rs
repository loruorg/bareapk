//! Products, fields of bits, and operations on the parts of a register.

use super::expand::{Expand, reg};
use super::op::*;
use crate::a64::inst::sysreg;
use crate::front::words::{self, *};
use crate::front::{Item, Rare};
use reg::{T, V};

/// `fmov s, w` and `fmov w, s`.
const fn to_vector(vd: u8, rn: u8) -> u32 {
    two(0x1e27_0000, vd, rn)
}

const fn from_vector(rd: u8, vn: u8) -> u32 {
    two(0x1e26_0000, rd, vn)
}

impl Expand {
    /// A half word of a register with its sign.
    fn half(&mut self, rd: u8, rn: u8, top: bool) {
        self.put(sbfx(rd, rn, 16 * top as u8, 16));
    }

    /// `hi:lo` as one number.
    fn joined(&mut self, rd: u8, lo: u8, hi: u8) {
        self.put(words::shifted(ORR | WIDE, rd, lo, hi, Shift::Lsl, 32));
    }

    fn split(&mut self, lo: u8, hi: u8, from: u8) {
        self.put(mov(lo, from));
        self.put(lsr_wide(hi, from, 32));
    }

    /// Takes the lower half of a sum with 64 bits as the result, and notes when that is not the whole sum.
    fn noted(&mut self, rd: u8, sum: u8) {
        self.put(sub_signed(T[5], sum, sum));
        self.put(three(ORR | WIDE, reg::Q, reg::Q, T[5]));
        self.put(mov(rd, sum));
    }

    fn flags_of_product(&mut self, r: u8, wide: bool) {
        let keeps = self.live & (flag::C | flag::V);
        if keeps != 0 {
            self.put(read_system(T[3], sysreg::NZCV));
        }
        self.flags_of(r, wide, keeps, None);
    }

    pub(super) fn arithmetic(&mut self, op: Op) {
        match op {
            Op::Mul { s, sub, rd, rn, rm, ra } => {
                let ra = if ra == 15 { ZR } else { ra };
                self.put(four(if sub { MSUB } else { MADD }, rd, rn, rm, ra));
                if s {
                    self.flags_of_product(rd, false);
                }
            }
            Op::MulLong { s, signed, add, lo, hi, rn, rm } => {
                let mut ra = ZR;
                if add {
                    ra = T[1];
                    self.joined(ra, lo, hi);
                }
                self.put(four(if signed { SMADDL } else { UMADDL }, T[0], rn, rm, ra));
                self.split(lo, hi, T[0]);
                if s {
                    self.flags_of_product(T[0], true);
                }
            }
            Op::MulAddAdd { lo, hi, rn, rm } => {
                self.put(four(UMADDL, T[0], rn, rm, lo));
                self.put(three(ADD | WIDE, T[0], T[0], hi));
                self.split(lo, hi, T[0]);
            }
            Op::MulHalf { op, rd, ra, rn, rm, n_top, m_top } => {
                self.half(T[1], rm, m_top);
                let mut n = rn;
                if !matches!(op, Half::Wide | Half::WideAdd) {
                    self.half(T[0], rn, n_top);
                    n = T[0];
                }
                match op {
                    Half::Mul => self.put(four(MADD, rd, n, T[1], ZR)),
                    Half::Add => {
                        self.put(sxtw(T[2], ra));
                        self.put(four(SMADDL, T[0], n, T[1], T[2]));
                        self.noted(rd, T[0]);
                    }
                    Half::AddLong => {
                        self.joined(T[2], ra, rd);
                        self.put(four(SMADDL, T[0], n, T[1], T[2]));
                        self.split(ra, rd, T[0]);
                    }
                    Half::Wide | Half::WideAdd => {
                        self.put(four(SMADDL, T[0], n, T[1], ZR));
                        self.put(asr_wide(T[0], T[0], 16));
                        if op == Half::Wide {
                            self.put(mov(rd, T[0]));
                        } else {
                            self.put(sxtw(T[2], ra));
                            self.put(three(ADD | WIDE, T[0], T[0], T[2]));
                            self.noted(rd, T[0]);
                        }
                    }
                }
            }
            Op::MulHigh { rd, ra, rn, rm, sub, round } => {
                let mut sum = ZR;
                if ra != 15 {
                    sum = T[1];
                    self.put(words::shifted(ORR | WIDE, sum, ZR, ra, Shift::Lsl, 32));
                }
                self.put(four(if sub { SMSUBL } else { SMADDL }, T[0], rn, rm, sum));
                if round {
                    self.constant(T[1], 1 << 31);
                    self.put(three(ADD | WIDE, T[0], T[0], T[1]));
                }
                self.put(lsr_wide(rd, T[0], 32));
            }
            Op::MulDual { rd, ra, rn, rm, cross, sub, long } => {
                self.half(T[0], rn, false);
                self.half(T[1], rm, cross);
                self.put(four(SMADDL, T[2], T[0], T[1], ZR));
                self.half(T[0], rn, true);
                self.half(T[1], rm, !cross);
                self.put(four(if sub { SMSUBL } else { SMADDL }, T[2], T[0], T[1], T[2]));
                if long {
                    self.joined(T[0], rd, ra);
                    self.put(three(ADD | WIDE, T[0], T[0], T[2]));
                    return self.split(rd, ra, T[0]);
                }
                if ra != 15 {
                    self.put(sxtw(T[0], ra));
                    self.put(three(ADD | WIDE, T[2], T[2], T[0]));
                }
                self.noted(rd, T[2]);
            }
            Op::Div { signed, rd, rn, rm } => self.put(three(if signed { SDIV } else { UDIV }, rd, rn, rm)),
            Op::Extend { signed, bits: bits @ (8 | 16), rd, rn, rm, rotate } => {
                let field = if signed { sbfx } else { ubfx };
                let d = if rn == 15 { rd } else { T[0] };
                if rotate + bits > 32 {
                    self.put(ror(T[0], rm, rotate));
                    self.put(field(d, T[0], 0, bits));
                } else {
                    self.put(field(d, rm, rotate, bits));
                }
                if rn != 15 {
                    self.put(three(ADD, rd, rn, d));
                }
            }
            Op::Extend { signed: false, rd, rn: 15, rm, rotate, .. } => {
                self.put(ror(T[0], rm, rotate));
                self.put(logic_imm(AND, rd, T[0], 0x00ff_00ff).unwrap_or(0));
            }
            Op::Insert { rd, rn, lsb, width } => {
                self.put(bfi(rd, if rn == 15 { ZR } else { rn }, lsb, width));
            }
            Op::Field { signed, rd, rn, lsb, width } => {
                self.put(if signed { sbfx(rd, rn, lsb, width) } else { ubfx(rd, rn, lsb, width) });
            }
            Op::Unary { op, rd, rm } => match op {
                Unary::Clz => self.put(two(CLZ, rd, rm)),
                Unary::Rbit => self.put(two(RBIT, rd, rm)),
                Unary::Rev => self.put(two(REV, rd, rm)),
                Unary::Rev16 => self.put(two(REV16, rd, rm)),
                Unary::Revsh => {
                    self.put(two(REV16, T[0], rm));
                    self.half(rd, T[0], false);
                }
            },
            Op::Pack { rd, rn, rm, amount, top } => {
                let shift = if top { Shift::Asr } else { Shift::Lsl };
                let m = self.operand(Operand::Reg { rm, shift, amount }, T[0]);
                if top {
                    self.put(mov(T[1], rn));
                    self.put(bfi(T[1], m, 0, 16));
                } else {
                    self.put(mov(T[1], m));
                    self.put(bfi(T[1], rn, 0, 16));
                }
                self.put(mov(rd, T[1]));
            }
            // Without somebody who reads the flags, comparisons are free.
            Op::Saturate { signed, bits, rd, rn, right, amount } if self.live == 0 => {
                let shift = if right { Shift::Asr } else { Shift::Lsl };
                let n = self.operand(Operand::Reg { rm: rn, shift, amount }, T[0]);
                let most = if signed { (1u64 << (bits - 1)) - 1 } else { (1u64 << bits) - 1 } as u32;
                let least = if signed { !most } else { 0 };
                const LT: u8 = 11;
                const GT: u8 = 12;
                self.constant(T[1], least);
                self.put(three(SUBS, ZR, n, T[1]));
                self.put(csel(T[2], T[1], n, LT));
                self.constant(T[1], most);
                self.put(three(SUBS, ZR, T[2], T[1]));
                self.put(csel(T[2], T[1], T[2], GT));
                self.put(three(EOR, T[1], T[2], n));
                self.put(three(ORR | WIDE, reg::Q, reg::Q, T[1]));
                self.put(mov(rd, T[2]));
            }
            Op::Parallel { fit, op, rd, rn, rm }
                if !matches!(op, Parallel::AddSub | Parallel::SubAdd)
                    && !matches!(fit, Fit::Saturate | Fit::SaturateUnsigned) =>
            {
                self.parallel(fit, op, rd, rn, rm);
            }
            Op::Select { rd, rn, rm } => {
                self.put(three(AND, T[0], rn, reg::GE));
                self.put(three(BIC, T[1], rm, reg::GE));
                self.put(three(ORR, rd, T[0], T[1]));
            }
            Op::Differences { rd, rn, rm, ra } => {
                self.put(to_vector(V, rn));
                self.put(to_vector(V + 1, rm));
                // `uabd` and `uaddlv` of eight bytes, of which four are zero.
                self.put(three(0x2e20_7400, V, V, V + 1));
                self.put(two(0x2e30_3800, V, V));
                if ra == 15 {
                    self.put(from_vector(rd, V));
                } else {
                    self.put(from_vector(T[0], V));
                    self.put(three(ADD, rd, ra, T[0]));
                }
            }
            other => self.push(Item::Rare(Rare::Arm32(other))),
        }
    }

    /// The parts of a register are lanes of a vector.
    fn parallel(&mut self, fit: Fit, op: Parallel, rd: u8, rn: u8, rm: u8) {
        const EIGHT: u32 = 0x0e20_0000;
        let size = if matches!(op, Parallel::Add16 | Parallel::Sub16) { 1 << 22 } else { 0 };
        let sub = matches!(op, Parallel::Sub16 | Parallel::Sub8);
        let lanes = |word: u32, vd: u8, vn: u8, vm: u8| three(EIGHT | size | word, vd, vn, vm);
        const UNSIGNED: u32 = 1 << 29;
        let (a, b, sum) = (V, V + 1, V + 2);
        self.put(to_vector(a, rn));
        self.put(to_vector(b, rm));
        let word = match (fit, sub) {
            (Fit::Halve, false) => 0x0400,
            (Fit::Halve, true) => 0x2400,
            (Fit::HalveUnsigned, false) => UNSIGNED | 0x0400,
            (Fit::HalveUnsigned, true) => UNSIGNED | 0x2400,
            (_, false) => 0x8400,
            (_, true) => UNSIGNED | 0x8400,
        };
        self.put(lanes(word, sum, a, b));
        match fit {
            // The half of the exact result tells its sign.
            Fit::Signed => {
                self.put(lanes(if sub { 0x2400 } else { 0x0400 }, a, a, b));
                self.put(two(0x2e20_8800 | size, a, a));
                self.put(from_vector(reg::GE, a));
            }
            // A sum with a carry is smaller than each operand. A difference has none when the first is not smaller.
            Fit::Unsigned => {
                let (word, other) = if sub { (0x3c00, b) } else { (0x3400, sum) };
                self.put(lanes(UNSIGNED | word, a, a, other));
                self.put(from_vector(reg::GE, a));
            }
            _ => {}
        }
        self.put(from_vector(rd, sum));
    }
}
