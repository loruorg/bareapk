//! The floating point unit, and where its registers are.
//!
//! `Qn` is the vector register `n` of arm64, so `D2n` and `D2n+1` are its halves and `S4n` to `S4n+3` its quarters. An
//! operation of arm64 on less than a whole register clears the rest of it. So such results are computed in a register of
//! their own and then put into their place.

use super::copies::Number;
use super::expand::{Expand, reg};
use super::op::Op;
use crate::a64::inst::sysreg;
use crate::front::words::*;
use crate::front::{Item, Rare};
use reg::{FP_FLAGS, T, V};

pub(super) const fn bits(raw: u32, hi: u32, lo: u32) -> u32 {
    (raw >> lo) & ((1 << (hi - lo + 1)) - 1)
}

pub(super) const fn bit(raw: u32, at: u32) -> bool {
    raw >> at & 1 != 0
}

/// The number of a register of 64 bits: four bits at `lo`, and the highest one at `high`.
pub(super) const fn double(raw: u32, lo: u32, high: u32) -> u8 {
    ((raw >> lo & 15) | (raw >> high & 1) << 4) as u8
}

/// The number of a register of 32 bits, whose lowest bit is apart.
const fn single(raw: u32, lo: u32, low: u32) -> u8 {
    ((raw >> lo & 15) << 1 | (raw >> low & 1)) as u8
}

const DOUBLE: u32 = 1 << 22;

/// `fmov s, w` and `fmov w, s`.
pub(super) const fn to_single(vd: u8, rn: u8) -> u32 {
    two(0x1e27_0000, vd, rn)
}

const fn from_single(rd: u8, vn: u8) -> u32 {
    two(0x1e26_0000, rd, vn)
}

/// Copies lane 0 of `vn` to a lane of `vd`. `size` is the logarithm of the bytes of a lane.
pub(super) const fn insert(size: u8, vd: u8, lane: u8, vn: u8) -> u32 {
    let imm5 = (lane as u32) << (size + 1) | 1 << size;
    two(0x6e00_0400 | imm5 << 16, vd, vn)
}

/// Copies a lane of `vn` to lane 0 of `vd` and clears the rest.
pub(super) const fn extract(size: u8, vd: u8, vn: u8, lane: u8) -> u32 {
    let imm5 = (lane as u32) << (size + 1) | 1 << size;
    two(0x5e00_0400 | imm5 << 16, vd, vn)
}

impl Expand {
    /// A register of arm64 whose lower half has `Dn`.
    pub(super) fn d_in(&mut self, n: u8, free: u8) -> u8 {
        if let Some(r) = self.copies.find(Number { wide: true, n }) {
            return r;
        }
        if n & 1 == 0 {
            return n / 2;
        }
        self.put(extract(3, free, n / 2, 1));
        free
    }

    pub(super) fn d_out(&mut self, n: u8, from: u8) {
        self.put(insert(3, n / 2, n & 1, from));
        self.copies.note(from, Number { wide: true, n });
    }

    fn s_in(&mut self, n: u8, free: u8) -> u8 {
        if let Some(r) = self.copies.find(Number { wide: false, n }) {
            return r;
        }
        if n & 3 == 0 {
            return n / 4;
        }
        self.put(extract(2, free, n / 4, n & 3));
        free
    }

    fn s_out(&mut self, n: u8, from: u8) {
        self.put(insert(2, n / 4, n & 3, from));
        self.copies.note(from, Number { wide: false, n });
    }

    fn fp_in(&mut self, wide: bool, n: u8, free: u8) -> u8 {
        if wide { self.d_in(n, free) } else { self.s_in(n, free) }
    }

    /// The register for a result. Only the instruction that makes the result may write it.
    fn fresh(&mut self, wide: bool, n: u8) -> u8 {
        self.copies.take(Number { wide, n })
    }

    fn fp_out(&mut self, wide: bool, n: u8, from: u8) {
        if wide { self.d_out(n, from) } else { self.s_out(n, from) }
    }

    pub(super) fn vector(&mut self, raw: u32) {
        if let 0xf2..=0xf4 = raw >> 24 {
            // These write whole registers in many ways.
            self.copies.forget_all();
            if raw >> 24 == 0xf4 {
                self.structures(raw)
            } else {
                self.lanes(raw)
            }
            return self.copies.forget_all();
        }
        match bits(raw, 27, 24) {
            12 | 13 if raw & 0x0fe0_0ed0 == 0x0c40_0a10 => self.move_two(raw),
            12 | 13 => self.vector_memory(raw),
            14 if bit(raw, 4) => self.transfer(raw),
            14 => self.scalar(raw),
            _ => self.push(Item::Undefined),
        }
    }

    /// Operations on one number.
    fn scalar(&mut self, raw: u32) {
        let wide = bit(raw, 8);
        let (d, n, m) = if wide {
            (double(raw, 12, 22), double(raw, 16, 7), double(raw, 0, 5))
        } else {
            (single(raw, 12, 22), single(raw, 16, 7), single(raw, 0, 5))
        };
        let ty = if wide { DOUBLE } else { 0 };
        let op = bit(raw, 6);
        let code = bits(raw, 23, 23) << 2 | bits(raw, 21, 20);
        if code == 7 {
            return self.scalar_other(raw, wide, d, m);
        }
        const MUL: u32 = 0x1e20_0800;
        const NMUL: u32 = 0x1e20_8800;
        const FADD: u32 = 0x1e20_2800;
        const FSUB: u32 = 0x1e20_3800;
        const FDIV: u32 = 0x1e20_1800;
        const NEG: u32 = 0x1e21_4000;
        let (vn, vm) = (self.fp_in(wide, n, V + 1), self.fp_in(wide, m, V + 2));
        let word = match (code, op) {
            // The product is rounded before the sum.
            (0 | 1, _) => {
                // Both signs of the product: `VMLS` and `VNMLA` turn it.
                self.put(three(if op { NMUL } else { MUL } | ty, V + 1, vn, vm));
                let mut a = self.fp_in(wide, d, V + 3);
                if code == 1 {
                    self.put(two(NEG | ty, V + 3, a));
                    a = V + 3;
                }
                three(FADD | ty, 0, a, V + 1)
            }
            (2, _) => three(if op { NMUL } else { MUL } | ty, 0, vn, vm),
            (3, _) => three(if op { FSUB } else { FADD } | ty, 0, vn, vm),
            (4, false) => three(FDIV | ty, 0, vn, vm),
            (5 | 6, _) => {
                let word = match (code, op) {
                    (5, false) => 0x1f20_8000,
                    (5, true) => 0x1f20_0000,
                    (_, false) => 0x1f00_0000,
                    _ => 0x1f00_8000,
                };
                let a = self.fp_in(wide, d, V + 3);
                four(word | ty, 0, vn, vm, a)
            }
            _ => return self.push(Item::Undefined),
        };
        let to = self.fresh(wide, d);
        self.put(word | to as u32);
        self.fp_out(wide, d, to);
    }

    /// Operations with one operand, comparisons and conversions.
    fn scalar_other(&mut self, raw: u32, wide: bool, d: u8, m: u8) {
        let ty = if wide { DOUBLE } else { 0 };
        let e = bit(raw, 7);
        if !bit(raw, 6) {
            // A constant.
            let imm = bits(raw, 19, 16) << 4 | bits(raw, 3, 0);
            let to = self.fresh(wide, d);
            self.put(0x1e20_1000 | ty | imm << 13 | to as u32);
            return self.fp_out(wide, d, to);
        }
        // Numbers of registers with 32 bits, for conversions between both sizes.
        let (small_d, small_m) = (single(raw, 12, 22), single(raw, 0, 5));
        match bits(raw, 19, 16) {
            code @ (0 | 1) => {
                let vm = self.fp_in(wide, m, V + 2);
                let word = match (code, e) {
                    (0, false) => 0x1e20_4000,
                    (0, true) => 0x1e20_c000,
                    (_, false) => 0x1e21_4000,
                    _ => 0x1e21_c000,
                };
                let to = self.fresh(wide, d);
                self.put(two(word | ty, to, vm));
                self.fp_out(wide, d, to);
            }
            // Half precision in one half of a register.
            2 if !wide => {
                self.put(extract(1, V, small_m / 4, 2 * (small_m & 3) + e as u8));
                let to = self.fresh(false, small_d);
                self.put(two(0x1ee2_4000, to, V));
                self.s_out(small_d, to);
            }
            3 if !wide => {
                let vm = self.s_in(small_m, V + 2);
                self.put(two(0x1e23_c000, V, vm));
                self.put(insert(1, small_d / 4, 2 * (small_d & 3) + e as u8, V));
                self.copies.forget(small_d..small_d + 1);
            }
            code @ (4 | 5) => {
                let keeps = self.live != 0;
                if keeps {
                    self.put(read_system(T[3], sysreg::NZCV));
                }
                let vd = self.fp_in(wide, d, V + 1);
                let word = 0x1e20_2000 | ty | (e as u32) << 4;
                if code == 5 {
                    self.put(two(word | 8, 0, vd));
                } else {
                    let vm = self.fp_in(wide, m, V + 2);
                    self.put(three(word, 0, vd, vm));
                }
                self.put(read_system(FP_FLAGS, sysreg::NZCV));
                if keeps {
                    self.put(write_system(T[3], sysreg::NZCV));
                } else {
                    self.note_comparison();
                }
            }
            7 if e && wide => {
                let vm = self.d_in(m, V + 2);
                let to = self.fresh(false, small_d);
                self.put(two(0x1e62_4000, to, vm));
                self.s_out(small_d, to);
            }
            7 if e => {
                let vm = self.s_in(m, V + 2);
                let d = double(raw, 12, 22);
                let to = self.fresh(true, d);
                self.put(two(0x1e22_c000, to, vm));
                self.d_out(d, to);
            }
            8 => {
                let vm = self.s_in(small_m, V + 2);
                self.put(from_single(T[0], vm));
                let to = self.fresh(wide, d);
                self.put(two(if e { 0x1e22_0000 } else { 0x1e23_0000 } | ty, to, T[0]));
                self.fp_out(wide, d, to);
            }
            // The rounding of the control register, which arm64 cannot do in one step.
            12 | 13 if !e => self.push(Item::Rare(Rare::Arm32(Op::Vector(raw)))),
            code @ (12 | 13) => {
                let vm = self.fp_in(wide, m, V + 2);
                self.put(two(if code == 13 { 0x1e38_0000 } else { 0x1e39_0000 } | ty, T[0], vm));
                let to = self.fresh(false, small_d);
                self.put(to_single(to, T[0]));
                self.s_out(small_d, to);
            }
            code @ (10 | 11 | 14 | 15) => {
                let size = if e { 32 } else { 16 };
                let fraction = size - (bits(raw, 3, 0) << 1 | bits(raw, 5, 5)) as i32;
                if fraction < 0 {
                    return self.push(Item::Undefined);
                }
                self.fixed(wide, d, code >= 14, code & 1 != 0, size == 16, fraction as u32);
            }
            _ => self.push(Item::Undefined),
        }
    }

    /// Conversions between floating point numbers and integers with a fraction. The register is source and target.
    fn fixed(&mut self, wide: bool, d: u8, to: bool, unsigned: bool, short: bool, fraction: u32) {
        let ty = if wide { DOUBLE } else { 0 };
        let scale = |word: u32, plain: u32| {
            if fraction == 0 { plain } else { word | (64 - fraction) << 10 }
        };
        let v = self.fp_in(wide, d, V + 1);
        let sign = (unsigned as u32) << 16;
        if to {
            if short {
                // Twice, so that the result fits into 16 bits: first the exact number, then the nearest that fits.
                let most: u32 = if unsigned { 0xffff } else { 0x7fff };
                self.put(two(scale(0x1e18_0000 | sign, 0x1e38_0000 | sign) | ty, T[0], v));
                self.constant(T[1], most);
                self.put(to_single(V, T[0]));
                self.put(to_single(V + 1, T[1]));
                // `umin` or `smin`, and for numbers with a sign `smax`.
                self.put(three(0x0ea0_6c00 | (unsigned as u32) << 29, V, V, V + 1));
                if !unsigned {
                    self.constant(T[1], !most);
                    self.put(to_single(V + 1, T[1]));
                    self.put(three(0x0ea0_6400, V, V, V + 1));
                }
                self.put(from_single(T[0], V));
            } else {
                self.put(two(scale(0x1e18_0000 | sign, 0x1e38_0000 | sign) | ty, T[0], v));
            }
            if wide && !unsigned {
                self.put(sxtw(T[0], T[0]));
            }
            // `fmov d, x` clears nothing that counts, because the result goes to its half.
            self.put(two(if wide { 0x9e67_0000 } else { 0x1e27_0000 }, V, T[0]));
        } else {
            self.put(from_single(T[0], v));
            if short {
                let field = if unsigned { ubfx } else { sbfx };
                self.put(field(T[0], T[0], 0, 16));
            }
            self.put(two(scale(0x1e02_0000 | sign, 0x1e22_0000 | sign) | ty, V, T[0]));
        }
        self.fp_out(wide, d, V);
    }

    /// Moves between a general register and a part of a vector register, and the control register.
    fn transfer(&mut self, raw: u32) {
        let rt = bits(raw, 15, 12) as u8;
        let to_core = bit(raw, 20);
        if !bit(raw, 8) {
            return match bits(raw, 23, 21) {
                0 => {
                    let n = single(raw, 16, 7);
                    if to_core {
                        // `umov w, v.s[n]`.
                        self.put(two(0x0e04_3c00 | (n as u32 & 3) << 19, rt, n / 4));
                    } else {
                        self.put(two(0x4e04_1c00 | (n as u32 & 3) << 19, n / 4, rt));
                        self.copies.forget(n..n + 1);
                    }
                }
                7 if bits(raw, 19, 16) == 1 => self.control(rt, to_core),
                _ => self.push(Item::Undefined),
            };
        }
        let n = double(raw, 16, 7);
        if bit(raw, 23) && !to_core {
            // All lanes from a general register.
            let size = match (bit(raw, 22), bit(raw, 5)) {
                (true, false) => 0,
                (false, true) => 1,
                (false, false) => 2,
                _ => return self.push(Item::Undefined),
            };
            let word = 0x0e00_0c00 | 1 << (16 + size);
            if bit(raw, 21) {
                self.put(two(word | 1 << 30, n / 2, rt));
                self.copies.forget_all();
            } else {
                self.put(two(word, V, rt));
                self.d_out(n, V);
            }
            return;
        }
        // The size and the lane share four bits.
        let v = bits(raw, 22, 21) << 2 | bits(raw, 6, 5);
        let (size, lane) = match v {
            8.. => (0, v & 7),
            1 | 3 | 5 | 7 => (1, v >> 1),
            0 | 4 => (2, v >> 2),
            _ => return self.push(Item::Undefined),
        };
        let lane = lane + (n as u32 & 1) * (8 >> size);
        let imm5 = lane << (size + 1) | 1 << size;
        if !to_core {
            self.put(two(0x4e00_1c00 | imm5 << 16, n / 2, rt));
            self.copies.forget(2 * n..2 * n + 2);
        } else if bit(raw, 23) || size == 2 {
            self.put(two(0x0e00_3c00 | imm5 << 16, rt, n / 2));
        } else {
            self.put(two(0x0e00_2c00 | imm5 << 16, rt, n / 2));
        }
    }

    /// `VMRS` and `VMSR`. The bits for rounding and those for exceptions lie in two registers of arm64, at the same places.
    fn control(&mut self, rt: u8, read: bool) {
        const CONTROL: u32 = 0x07c0_0000;
        const STATUS: u32 = 0x0800_009f;
        if read && rt == 15 {
            if !self.has_comparison() {
                self.put(write_system(FP_FLAGS, sysreg::NZCV));
            }
        } else if read {
            self.put(read_system(T[0], sysreg::FPCR));
            self.put(read_system(T[1], sysreg::FPSR));
            self.put(three(ORR, T[0], T[0], T[1]));
            self.put(three(ORR, rt, T[0], FP_FLAGS));
        } else {
            self.put(logic_imm(AND, T[0], rt, CONTROL).unwrap_or(0));
            self.put(write_system(T[0], sysreg::FPCR));
            self.constant(T[1], STATUS);
            self.put(three(AND, T[1], T[1], rt));
            self.put(write_system(T[1], sysreg::FPSR));
            self.put(logic_imm(AND, FP_FLAGS, rt, 0xf000_0000).unwrap_or(0));
        }
    }

    /// Moves between two general registers and 64 bits of the vector unit.
    fn move_two(&mut self, raw: u32) {
        let (rt, rt2) = (bits(raw, 15, 12) as u8, bits(raw, 19, 16) as u8);
        let (to_core, wide) = (bit(raw, 20), bit(raw, 8));
        let m = if wide { 2 * double(raw, 0, 5) } else { single(raw, 0, 5) };
        for (r, s) in [(rt, m), (rt2, m + 1)] {
            let lane = (s as u32 & 3) << 19;
            if s >= 64 || r == 15 {
                return self.push(Item::Undefined);
            }
            if to_core {
                self.put(two(0x0e04_3c00 | lane, r, s / 4));
            } else {
                self.put(two(0x4e04_1c00 | lane, s / 4, r));
                self.copies.forget(s..s + 1);
            }
        }
    }

    /// Loads and stores of one or several registers.
    fn vector_memory(&mut self, raw: u32) {
        let (before, up, back, load) = (bit(raw, 24), bit(raw, 23), bit(raw, 21), bit(raw, 20));
        let (rn, wide) = (bits(raw, 19, 16) as u8, bit(raw, 8));
        let d = if wide { double(raw, 12, 22) } else { single(raw, 12, 22) };
        let size = 4 * bits(raw, 7, 0) as i32;
        if before && !back {
            let imm = if up { size } else { -size };
            let at = if rn == 15 {
                self.address_of(T[2], (self.line.here() & !3).wrapping_add(imm as u32));
                self.put(three(ADD | WIDE, T[2], reg::BASE, T[2]));
                T[2]
            } else {
                self.place(rn, imm)
            };
            return self.vector_move(load, wide, d, at, 0);
        }
        if before == up && back || rn == 15 && back {
            return self.push(Item::Undefined);
        }
        let count = if wide { size / 8 } else { size / 4 };
        if d as i32 + count > 32 {
            return self.push(Item::Undefined);
        }
        let start = if up { 0 } else { -size };
        let at = if rn == 15 {
            self.address_of(T[2], self.line.here() & !3);
            self.put(three(ADD | WIDE, T[2], reg::BASE, T[2]));
            T[2]
        } else {
            self.place(rn, start)
        };
        let mut i = 0;
        while i < count as u8 {
            let r = d + i;
            // Two halves, or four quarters, of one register go at once.
            let (step, whole) = if wide { (2, 8) } else { (4, 4) };
            if r % step == 0 && i + step <= count as u8 {
                self.put(mem_vector(4, load, r / step, at, i as i32 * whole).unwrap_or(0));
                if load {
                    self.copies.forget(4 * (r / step)..4 * (r / step) + 4);
                }
                i += step;
            } else {
                self.vector_move(load, wide, r, at, i as i32 * whole);
                i += 1;
            }
        }
        if back {
            self.add(rn, rn, if up { size } else { -size });
        }
    }

    /// Moves one register from or to memory.
    pub(super) fn vector_move(&mut self, load: bool, wide: bool, d: u8, at: u8, imm: i32) {
        let size = if wide { 3 } else { 2 };
        if load {
            let to = self.fresh(wide, d);
            self.put(mem_vector(size, true, to, at, imm).unwrap_or(0));
            self.fp_out(wide, d, to);
        } else {
            let v = self.fp_in(wide, d, V);
            self.put(mem_vector(size, false, v, at, imm).unwrap_or(0));
        }
    }
}
