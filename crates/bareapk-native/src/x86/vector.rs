//! The vector unit: SSE to SSE4.2, AES and CRC32, on whole registers of arm64.
//!
//! An operation of arm64 on one number clears the rest of the register, and x86 keeps it. So such results are computed in a
//! register of their own and then put into their place.

use super::decode::{Map, Prefix, Rm};
use super::expand::{Expand, reg::T, reg::V};
use super::flags::{C, P, Z};
use super::mmx::is_mmx;
use crate::a64::inst::{Shift, sysreg};
use crate::front::vectors::*;
use crate::front::words::*;

/// Kinds of numbers in a vector or alone.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Kind {
    double: bool,
    alone: bool,
}

impl Kind {
    /// The usual meaning of the prefixes.
    fn of(p: Prefix) -> Kind {
        Kind { double: matches!(p, Prefix::P66 | Prefix::F2), alone: matches!(p, Prefix::F2 | Prefix::F3) }
    }

    /// The logarithm of the bytes of an operand in memory.
    fn size(self) -> u8 {
        match (self.alone, self.double) {
            (false, _) => 4,
            (_, true) => 3,
            _ => 2,
        }
    }

    /// The logarithm of the bytes of a number.
    fn lane(self) -> u8 {
        2 + self.double as u8
    }
}

const ZERO: u8 = V + 7;

/// Operations of one instruction on lanes, for which it makes no difference how many there are.
pub(super) fn lanes(code: u8, d: u8, s: u8) -> Option<u32> {
    // The lowest bits of most numbers are the size of the lanes.
    let low = code & 3;
    Some(match code {
        0x60..=0x62 => zip(false, low, d, d, s),
        0x68..=0x6a => zip(true, low, d, d, s),
        0x64..=0x66 => same(false, low, CMGT, d, d, s),
        0x74..=0x76 => same(true, low, CMEQ, d, d, s),
        0xd4 => same(false, 3, VADD, d, d, s),
        0xfc..=0xfe => same(false, low, VADD, d, d, s),
        0xf8..=0xfb => same(true, low, VADD, d, d, s),
        0xd5 => same(false, 1, VMUL, d, d, s),
        0xd8 | 0xd9 => same(true, low, SUB_LIMIT, d, d, s),
        0xe8 | 0xe9 => same(false, low, SUB_LIMIT, d, d, s),
        0xdc | 0xdd => same(true, low, ADD_LIMIT, d, d, s),
        0xec | 0xed => same(false, low, ADD_LIMIT, d, d, s),
        0xda => same(true, 0, VMIN, d, d, s),
        0xde => same(true, 0, VMAX, d, d, s),
        0xea => same(false, 1, VMIN, d, d, s),
        0xee => same(false, 1, VMAX, d, d, s),
        0xdb => three(V_AND, d, d, s),
        0xdf => three(V_BIC, d, s, d),
        0xeb => three(V_ORR, d, d, s),
        0xef => three(V_EOR, d, d, s),
        0xe0 => same(true, 0, MIDDLE, d, d, s),
        0xe3 => same(true, 1, MIDDLE, d, d, s),
        _ => return None,
    })
}

impl Expand {
    // Operands.

    pub(super) fn load_vector(&mut self, size: u8, vt: u8, m: super::decode::Mem) {
        self.touch();
        let at = self.place(m);
        self.plain(
            at,
            size,
            |b, v| mem_vector(size, true, vt, b, v),
            |b, x, s| vector_index(size, true, vt, b, x, s),
        );
    }

    pub(super) fn store_vector(&mut self, size: u8, vt: u8, m: super::decode::Mem) {
        self.touch();
        let at = self.place(m);
        self.plain(
            at,
            size,
            |b, v| mem_vector(size, false, vt, b, v),
            |b, x, s| vector_index(size, false, vt, b, x, s),
        );
    }

    /// An operand for reading. One in memory comes into `free`, with zeros above its size.
    pub(super) fn source(&mut self, size: u8, free: u8) -> u8 {
        match self.line.rm {
            Rm::Reg(r) => r,
            Rm::Mem(m) => {
                self.load_vector(size, free, m);
                free
            }
        }
    }

    /// Puts the lowest number of a register into the result, or all of it.
    fn finish(&mut self, k: Kind, from: u8) {
        let d = self.line.reg;
        self.put(if k.alone { insert(k.lane(), d, 0, from, 0) } else { copy(d, from) });
    }

    fn zero(&mut self) -> u8 {
        self.put(clear(ZERO));
        ZERO
    }

    pub(super) fn vector(&mut self) {
        if is_mmx(&self.line) {
            return self.mmx();
        }
        match self.line.map {
            Map::Two => self.vector_two(),
            Map::Three38 => self.vector_38(),
            Map::Three3a => self.vector_3a(),
            Map::One => self.undefined(),
        }
    }

    fn vector_two(&mut self) {
        let i = self.line;
        let (p, d) = (i.prefix(), i.reg);
        let k = Kind::of(p);
        match i.code {
            0x10 | 0x11 | 0x28 | 0x29 | 0x2b | 0x6f | 0x7f | 0xe7 | 0xf0 => self.move_whole(k),
            0x12 | 0x13 | 0x16 | 0x17 => self.move_half(),
            0x14 | 0x15 if !k.alone => {
                let s = self.source(4, V);
                self.put(zip(i.code & 1 != 0, k.lane(), d, d, s));
            }
            0x2a if k.alone => {
                let r = self.value(i.size().max(2), i.rm, T[0]);
                self.put(from_int(i.wide, k.double, V, r));
                self.finish(k, V);
            }
            0x2c | 0x2d if k.alone => self.cut_one(k, i.code == 0x2c),
            0x2e | 0x2f if !k.alone => {
                let s = self.source(k.lane(), V);
                if self.live != 0 {
                    self.put(compare(k.double, i.code & 1 != 0, d, s));
                }
                self.set_float_form();
            }
            0x50 if !k.alone => self.signs(k.double),
            0x51 => self.one_operand(k, |k, d, s| square_root(k.double, k.alone, d, s)),
            // Estimates with full precision, so that every host has the same ones.
            0x52 | 0x53 if !k.double => {
                let mut s = self.source(k.size(), V);
                if i.code == 0x52 {
                    self.put(square_root(false, false, V, s));
                    s = V;
                }
                self.put(ones(V + 1));
                self.put(float(FDIV, false, V, V + 1, s));
                self.finish(k, V);
            }
            0x54..=0x57 if !k.alone => {
                let s = self.source(4, V);
                let (op, n, m) = match i.code {
                    0x54 => (V_AND, d, s),
                    0x55 => (V_BIC, s, d),
                    0x56 => (V_ORR, d, s),
                    _ => (V_EOR, d, s),
                };
                self.put(three(op, d, n, m));
            }
            0x58 => self.arithmetic(k, FADD),
            0x59 => self.arithmetic(k, FMUL),
            0x5c => self.arithmetic(k, FSUB),
            0x5e => self.arithmetic(k, FDIV),
            0x5d | 0x5f => {
                let s = self.source(k.size(), V);
                // The first operand only when the comparison is true, so the second one for a NaN and for two zeros.
                let (a, b) = if i.code == 0x5d { (s, d) } else { (d, s) };
                self.put(float(FCMGT, k.double, V + 1, a, b));
                self.put(three(V_BSL, V + 1, d, s));
                self.finish(k, V + 1);
            }
            0x5a => self.change_precision(p),
            0x5b => match p {
                Prefix::None => {
                    let s = self.source(4, V);
                    self.put(int_to_float(false, d, s));
                }
                Prefix::P66 | Prefix::F3 => {
                    let s = self.source(4, V);
                    self.cut_four(p == Prefix::F3, s);
                }
                Prefix::F2 => self.undefined(),
            },
            0x7e if p == Prefix::F3 => match i.rm {
                Rm::Reg(s) => self.put(low_half(d, s)),
                Rm::Mem(m) => self.load_vector(3, d, m),
            },
            0x70 => self.shuffle(p),
            0x7c | 0x7d if matches!(p, Prefix::P66 | Prefix::F2) => {
                let double = p == Prefix::P66;
                let s = self.source(4, V);
                if i.code == 0x7c {
                    return self.put(float(FADDP, double, d, d, s));
                }
                self.put(unzip(false, 2 + double as u8, V + 1, d, s));
                self.put(unzip(true, 2 + double as u8, V + 2, d, s));
                self.put(float(FSUB, double, d, V + 1, V + 2));
            }
            0xc2 => self.compare_floats(k),
            0xc6 if !k.alone => self.shuffle_floats(k.double),
            0xd0 if matches!(p, Prefix::P66 | Prefix::F2) => {
                let double = p == Prefix::P66;
                let s = self.source(4, V);
                self.put(float(FSUB, double, V + 1, d, s));
                self.put(float(FADD, double, V + 2, d, s));
                // Even places have the difference, odd ones the sum.
                for lane in 0..if double { 1 } else { 2 } {
                    let size = 2 + double as u8;
                    self.put(insert(size, V + 1, 2 * lane + 1, V + 2, 2 * lane + 1));
                }
                self.put(copy(d, V + 1));
            }
            0xe6 => match p {
                Prefix::F3 => {
                    let s = self.source(3, V);
                    self.put(widen(true, 2, false, V, s));
                    self.put(int_to_float(true, d, V));
                }
                Prefix::P66 | Prefix::F2 => {
                    let s = self.source(4, V);
                    self.cut_doubles(p == Prefix::P66, s);
                }
                Prefix::None => self.undefined(),
            },
            0x60..=0xfe if p == Prefix::P66 => self.integers(),
            _ => self.undefined(),
        }
    }

    // Moves.

    fn move_whole(&mut self, k: Kind) {
        let i = self.line;
        // Only the first two numbers have forms for one number, and `lddqu`.
        let first = matches!(i.code, 0x10 | 0x11);
        let size = if first { k.size() } else { 4 };
        let to_memory = matches!(i.code, 0x11 | 0x29 | 0x2b | 0x7f | 0xe7);
        match (i.rm, to_memory) {
            (Rm::Mem(m), true) => self.store_vector(size, i.reg, m),
            (Rm::Mem(m), false) => self.load_vector(size, i.reg, m),
            (Rm::Reg(r), _) => {
                let (d, s) = if to_memory { (r, i.reg) } else { (i.reg, r) };
                self.put(if size == 4 { copy(d, s) } else { insert(size, d, 0, s, 0) });
            }
        }
    }

    fn move_half(&mut self) {
        let i = self.line;
        let (p, d) = (i.prefix(), i.reg);
        let high = i.code & 4 != 0;
        match (i.code & 1 != 0, p) {
            (true, Prefix::None | Prefix::P66) => {
                let Rm::Mem(m) = i.rm else { return self.undefined() };
                let mut from = d;
                if high {
                    self.put(pick(3, V, d, 1));
                    from = V;
                }
                self.store_vector(3, from, m);
            }
            (false, Prefix::F2) if !high => {
                let s = self.source(3, V);
                self.put(repeat(3, d, s, 0));
            }
            (false, Prefix::F3) => {
                let s = self.source(4, V);
                self.put(transpose(high, 2, d, s, s));
            }
            (false, Prefix::None | Prefix::P66) => {
                let from = match i.rm {
                    // A register gives its other half.
                    Rm::Reg(s) => (s, !high as u8),
                    Rm::Mem(m) => {
                        self.load_vector(3, V, m);
                        (V, 0)
                    }
                };
                self.put(insert(3, d, high as u8, from.0, from.1));
            }
            _ => self.undefined(),
        }
    }

    // Numbers with a point.

    fn one_operand(&mut self, k: Kind, f: impl Fn(Kind, u8, u8) -> u32) {
        let s = self.source(k.size(), V);
        if !k.alone {
            return self.put(f(k, self.line.reg, s));
        }
        self.put(f(k, V, s));
        self.finish(k, V);
    }

    fn arithmetic(&mut self, k: Kind, op: u32) {
        let d = self.line.reg;
        let s = self.source(k.size(), V);
        if !k.alone {
            return self.put(float(op, k.double, d, d, s));
        }
        self.put(float_alone(op, k.double, V, d, s));
        self.finish(k, V);
    }

    /// The sign of each number as a bit.
    fn signs(&mut self, double: bool) {
        let i = self.line;
        let Rm::Reg(s) = i.rm else { return self.undefined() };
        let size = 2 + double as u8;
        self.put(shift_right(false, size, V, s, (8 << size) - 1));
        if !double {
            // The second bit of each half comes behind the first.
            self.put(shift_right_add(3, V, V, 31));
        }
        self.put(to_general(3, T[0], V, 0));
        self.put(to_general(3, T[1], V, 1));
        let by = if double { 1 } else { 2 };
        self.put(logic_imm(AND, T[0], T[0], (1 << by) - 1).unwrap_or(0));
        self.put(logic_imm(AND, T[1], T[1], (1 << by) - 1).unwrap_or(0));
        self.put(shifted(ORR, i.reg, T[0], T[1], Shift::Lsl, by));
    }

    fn change_precision(&mut self, p: Prefix) {
        let d = self.line.reg;
        match p {
            Prefix::None => {
                let s = self.source(3, V);
                self.put(longer(d, s));
            }
            Prefix::P66 => {
                let s = self.source(4, V);
                self.put(shorter(d, s));
            }
            _ => {
                let double = p == Prefix::F2;
                let s = self.source(2 + double as u8, V);
                self.put(change_alone(double, V, s));
                self.put(insert(3 - double as u8, d, 0, V, 0));
            }
        }
    }

    /// Lets the flags that somebody reads later live through some instructions that use them.
    fn keep_flags(&mut self, f: impl FnOnce(&mut Expand)) {
        if self.live == 0 {
            return f(self);
        }
        self.settle(self.live);
        self.put(read_system(T[3], sysreg::NZCV));
        f(self);
        self.put(write_system(T[3], sysreg::NZCV));
    }

    /// One number as an integer. What does not fit gives the smallest one.
    fn cut_one(&mut self, k: Kind, cut: bool) {
        let i = self.line;
        let mut s = self.source(k.size(), V);
        if !cut {
            self.put(round_alone(k.double, 4, V, s));
            s = V;
        }
        const EQ: u8 = 0;
        const VS: u8 = 6;
        self.keep_flags(|e| {
            e.put(to_int_alone(true, k.double, T[0], s));
            if i.wide {
                e.constant(T[1], 1 << 63);
                // The largest number is no result of a conversion that fits.
                e.put(sum_imm(ADD | WIDE, T[2], T[0], 1).unwrap_or(0));
                e.put(three(SUBS | WIDE, ZR, T[2], T[1]));
                e.put(csel(T[0], T[1], T[0], EQ) | WIDE);
            } else {
                e.constant(T[1], 1 << 31);
                e.put(compare_signed(T[0], T[0]));
                e.put(csel(T[0], T[0], T[1], EQ));
            }
            e.put(compare(k.double, false, s, s));
            let w = if i.wide { WIDE } else { 0 };
            e.put(csel(i.reg, T[1], T[0], VS) | w);
        });
    }

    /// Four numbers as integers.
    pub(super) fn cut_four(&mut self, cut: bool, mut s: u8) {
        let d = self.line.reg;
        if !cut {
            self.put(round(false, 4, V, s));
            s = V;
        }
        // Ones where the number is below 2 to the power of 31, and not where it is none.
        self.put(high_byte(V + 1, 0x4f));
        self.put(float(FCMGT, false, V + 1, V + 1, s));
        self.put(to_int_vector(false, V + 2, s));
        self.put(high_byte(V + 3, 0x80));
        self.put(three(V_BSL, V + 1, V + 2, V + 3));
        self.put(copy(d, V + 1));
    }

    /// Two numbers of 64 bits as integers of 32, with zeros above.
    pub(super) fn cut_doubles(&mut self, cut: bool, mut s: u8) {
        let d = self.line.reg;
        if !cut {
            self.put(round(true, 4, V, s));
            s = V;
        }
        self.put(to_int_vector(true, V + 1, s));
        self.put(narrow(2, V + 2, V + 1));
        self.put(widen(true, 2, false, V + 3, V + 2));
        // Right when the number is one, and when the lower half has all of the result.
        self.put(same(true, 3, CMEQ, V + 3, V + 3, V + 1));
        self.put(float(FCMEQ, true, V + 4, s, s));
        self.put(three(V_AND, V + 3, V + 3, V + 4));
        self.put(narrow(2, V + 3, V + 3));
        self.put(high_byte(V + 4, 0x80));
        self.put(three(V_BSL, V + 3, V + 2, V + 4));
        self.put(low_half(d, V + 3));
    }

    fn compare_floats(&mut self, k: Kind) {
        let i = self.line;
        let d = i.reg;
        let s = self.source(k.size(), V);
        let r = V + 1;
        match i.imm & 3 {
            0 => self.put(float(FCMEQ, k.double, r, d, s)),
            1 => self.put(float(FCMGT, k.double, r, s, d)),
            2 => self.put(float(FCMGE, k.double, r, s, d)),
            // Both can be compared, turned around.
            _ => {
                self.put(float(FCMEQ, k.double, r, d, d));
                self.put(float(FCMEQ, k.double, V + 2, s, s));
                self.put(three(V_AND, r, r, V + 2));
                self.put(invert(r, r));
            }
        }
        if i.imm & 4 != 0 {
            self.put(invert(r, r));
        }
        self.finish(k, r);
    }

    // Places.

    fn shuffle_floats(&mut self, double: bool) {
        let i = self.line;
        let (d, order) = (i.reg, i.imm as u8);
        let s = self.source(4, V + 1);
        if double {
            self.put(repeat(3, V, d, order & 1));
            self.put(insert(3, V, 1, s, order >> 1 & 1));
        } else {
            self.put(repeat(2, V, d, order & 3));
            for lane in 1..4 {
                let from = if lane < 2 { d } else { s };
                if (from, order >> (2 * lane) & 3) != (d, order & 3) {
                    self.put(insert(2, V, lane, from, order >> (2 * lane) & 3));
                }
            }
        }
        self.put(copy(d, V));
    }

    fn shuffle(&mut self, p: Prefix) {
        let i = self.line;
        let (d, order) = (i.reg, i.imm as u8);
        let s = self.source(4, V + 1);
        let from = |lane: u8| order >> (2 * lane) & 3;
        match p {
            Prefix::P66 => {
                self.put(repeat(2, V, s, from(0)));
                for lane in (1..4).filter(|l| from(*l) != from(0)) {
                    self.put(insert(2, V, lane, s, from(lane)));
                }
                self.put(copy(d, V));
            }
            _ => {
                let first = if p == Prefix::F3 { 4 } else { 0 };
                self.put(copy(V, s));
                for lane in (0..4).filter(|l| from(*l) != *l) {
                    self.put(insert(1, V, first + lane, s, first + from(lane)));
                }
                self.put(copy(d, V));
            }
        }
    }

    // Integers.

    pub(super) fn integers(&mut self) {
        let i = self.line;
        let (code, d) = (i.code, i.reg);
        match code {
            0x6e => {
                let size = 2 + i.wide as u8;
                return match i.rm {
                    Rm::Reg(r) => self.put(to_vector(i.wide, d, r)),
                    Rm::Mem(m) => self.load_vector(size, d, m),
                };
            }
            0x7e => {
                return match i.rm {
                    Rm::Reg(r) => self.put(from_vector(i.wide, r, d)),
                    Rm::Mem(m) => self.store_vector(2 + i.wide as u8, d, m),
                };
            }
            0xd6 => {
                return match i.rm {
                    Rm::Reg(r) => self.put(low_half(r, d)),
                    Rm::Mem(m) => self.store_vector(3, d, m),
                };
            }
            0x71..=0x73 => return self.shift_by_constant(),
            0xc4 => {
                let r = self.value(1, i.rm, T[0]);
                return self.put(from_general(1, d, i.imm as u8 & 7, r));
            }
            0xc5 => {
                let Rm::Reg(s) = i.rm else { return self.undefined() };
                return self.put(to_general(1, d, s, i.imm as u8 & 7));
            }
            0xd7 => return self.masks(),
            0xf7 => return self.rare(),
            _ => {}
        }
        let s = self.source(4, V);
        if let Some(word) = lanes(code, d, s) {
            return self.put(word);
        }
        let word = match code {
            0x6c => zip(false, 3, d, d, s),
            0x6d => zip(true, 3, d, d, s),
            0x63 | 0x67 | 0x6b => return self.pack(code == 0x67, (code == 0x6b) as u8, s),
            0xd1..=0xd3 | 0xe1 | 0xe2 | 0xf1..=0xf3 => return self.shift_by_vector(s),
            0xe4 | 0xe5 => {
                let signed = code == 0xe5;
                self.put(product(signed, 1, false, V + 1, d, s));
                self.put(product(signed, 1, true, V + 2, d, s));
                unzip(true, 1, d, V + 1, V + 2)
            }
            0xf4 => return self.product_of_even(false, s),
            0xf5 => {
                self.put(product(true, 1, false, V + 1, d, s));
                self.put(product(true, 1, true, V + 2, d, s));
                same(false, 2, ADD_PAIRS, d, V + 1, V + 2)
            }
            0xf6 => return self.sum_of_distances(s),
            _ => return self.undefined(),
        };
        self.put(word);
    }

    pub(super) fn sum_of_distances(&mut self, s: u8) {
        let d = self.line.reg;
        self.put(same(true, 0, DISTANCE, V + 1, d, s));
        self.put(sum_of_pairs(0, V + 1, V + 1));
        self.put(sum_of_pairs(1, V + 1, V + 1));
        self.put(sum_of_pairs(2, d, V + 1));
    }

    /// Products of the lower halves of numbers with 64 bits.
    fn product_of_even(&mut self, signed: bool, s: u8) {
        let d = self.line.reg;
        self.put(unzip(false, 2, V + 1, d, d));
        self.put(unzip(false, 2, V + 2, s, s));
        self.put(product(signed, 2, false, d, V + 1, V + 2));
    }

    /// Makes numbers of half the size, with the nearest one that fits. `size` is that of the results.
    fn pack(&mut self, unsigned: bool, size: u8, s: u8) {
        let d = self.line.reg;
        self.put(narrow_limit(unsigned, size, false, V + 1, d));
        self.put(narrow_limit(unsigned, size, true, V + 1, s));
        self.put(copy(d, V + 1));
    }

    fn shift_by_constant(&mut self) {
        let i = self.line;
        let Rm::Reg(d) = i.rm else { return self.undefined() };
        let (size, n) = (i.code & 3, i.imm as u8);
        let all = 8 << size;
        match i.group() {
            _ if n == 0 => {}
            // Whole registers by bytes.
            3 | 7 if size == 3 => {
                if n > 15 {
                    return self.put(clear(d));
                }
                let z = self.zero();
                self.put(if i.group() == 3 { join(d, d, z, n) } else { join(d, z, d, 16 - n) });
            }
            2 | 6 if n >= all => self.put(clear(d)),
            2 => self.put(shift_right(false, size, d, d, n)),
            4 if size < 3 => self.put(shift_right(true, size, d, d, n.min(all - 1))),
            6 => self.put(shift_left(size, d, d, n)),
            _ => self.undefined(),
        }
    }

    /// The distance is the lower half of a register. From the size of a lane on, zeros or copies of the sign are left.
    pub(super) fn shift_by_vector(&mut self, s: u8) {
        let i = self.line;
        let (d, size) = (i.reg, i.code & 3);
        let n = V + 1;
        // A distance above 127 becomes 127, which is as good.
        self.put(narrow_limit_unsigned(2, n, s));
        self.put(narrow_limit_unsigned(1, n, n));
        self.put(narrow_limit_unsigned(0, n, n));
        self.put(all_bytes(V + 2, 127));
        self.put(same(true, 0, VMIN, n, n, V + 2));
        if i.code < 0xf0 {
            self.put(negate(0, n, n));
        }
        self.put(repeat(0, n, n, 0));
        self.put(same(i.code & 0xf0 != 0xe0, size, SHIFT_BY, d, d, n));
    }

    /// The highest bit of each byte as a number.
    fn masks(&mut self) {
        let i = self.line;
        let Rm::Reg(s) = i.rm else { return self.undefined() };
        self.put(shift_right(false, 0, V, s, 7));
        for (size, by) in [(1, 7), (2, 14), (3, 28)] {
            self.put(shift_right_add(size, V, V, by));
        }
        self.put(to_general(0, T[0], V, 0));
        self.put(to_general(0, T[1], V, 8));
        self.put(shifted(ORR, i.reg, T[0], T[1], Shift::Lsl, 8));
    }

    fn vector_38(&mut self) {
        let i = self.line;
        let (p, d) = (i.prefix(), i.reg);
        if i.repeat == Prefix::F2 && matches!(i.code, 0xf0 | 0xf1) {
            let size = if i.code == 0xf0 { 0 } else { i.size() };
            let v = self.value(size, i.rm, T[0]);
            return self.put(checksum(size, d, d, v));
        }
        if p != Prefix::P66 {
            return self.undefined();
        }
        // Loads that become wider take less from memory.
        if let 0x20..=0x25 | 0x30..=0x35 = i.code {
            let (from, times) = [(0, 1), (0, 2), (0, 3), (1, 1), (1, 2), (2, 1)][(i.code & 7) as usize];
            let mut s = self.source(4 - times, V);
            for k in 0..times {
                self.put(widen(i.code < 0x30, from + k, false, V, s));
                s = V;
            }
            return self.put(copy(d, V));
        }
        if matches!(i.code, 0x2a) {
            let Rm::Mem(m) = i.rm else { return self.undefined() };
            return self.load_vector(4, d, m);
        }
        let s = self.source(4, V);
        let low = i.code & 3;
        let word = match i.code {
            0x00 => {
                self.put(all_bytes(V + 1, 0x8f));
                self.put(three(V_AND, V + 1, V + 1, s));
                look_up(d, d, V + 1)
            }
            0x01 | 0x02 => same(false, low, ADD_PAIRS, d, d, s),
            0x03 | 0x05..=0x07 => return self.join_pairs(s, |word| word),
            0x04 => {
                for (high, to) in [(false, V + 1), (true, V + 2)] {
                    self.put(widen(false, 0, high, to, d));
                    self.put(widen(true, 0, high, V + 3, s));
                    self.put(same(false, 1, VMUL, to, to, V + 3));
                }
                self.put(unzip(false, 1, V + 3, V + 1, V + 2));
                self.put(unzip(true, 1, V + 4, V + 1, V + 2));
                same(false, 1, ADD_LIMIT, d, V + 3, V + 4)
            }
            0x08..=0x0a => return self.take_signs(low, s),
            0x0b => {
                self.put(product(true, 1, false, V + 1, d, s));
                self.put(product(true, 1, true, V + 2, d, s));
                self.put(narrow_rounded(V + 3, V + 1, false));
                self.put(narrow_rounded(V + 3, V + 2, true));
                copy(d, V + 3)
            }
            0x10 | 0x14 | 0x15 => {
                let size = if i.code == 0x10 { 0 } else { 2 + (i.code & 1) };
                self.put(shift_right(true, size, V + 1, 0, (8 << size) - 1));
                self.put(three(V_BSL, V + 1, s, d));
                copy(d, V + 1)
            }
            0x17 => return self.test_bits(s),
            0x1c..=0x1e => absolute(low, d, s),
            0x28 => return self.product_of_even(true, s),
            0x29 => same(true, 3, CMEQ, d, d, s),
            0x2b => return self.pack(true, 1, s),
            0x37 => same(false, 3, CMGT, d, d, s),
            0x38..=0x3f => {
                let size = [0, 2, 1, 2][low as usize];
                let op = if i.code & 4 == 0 { VMIN } else { VMAX };
                same(i.code & 2 != 0, size, op, d, d, s)
            }
            0x40 => same(false, 2, VMUL, d, d, s),
            0x41 => return self.rare(),
            0xdb => two(AESIMC, d, s),
            0xdc..=0xdf => {
                let z = self.zero();
                let back = i.code >= 0xde;
                self.put(copy(V + 1, d));
                self.put(two(if back { AESD } else { AESE }, V + 1, z));
                if i.code & 1 == 0 {
                    self.put(two(if back { AESIMC } else { AESMC }, V + 1, V + 1));
                }
                three(V_EOR, d, V + 1, s)
            }
            _ => return self.undefined(),
        };
        self.put(word);
    }

    /// Sums that stop at the limits, and differences, of two lanes next to each other. `fit` gives the instructions the size
    /// of the registers.
    pub(super) fn join_pairs(&mut self, s: u8, fit: fn(u32) -> u32) {
        let i = self.line;
        let (d, size) = (i.reg, if i.code == 6 { 2 } else { 1 });
        self.put(fit(unzip(false, size, V + 1, d, s)));
        self.put(fit(unzip(true, size, V + 2, d, s)));
        self.put(fit(match i.code {
            0x03 => same(false, 1, ADD_LIMIT, d, V + 1, V + 2),
            0x07 => same(false, 1, SUB_LIMIT, d, V + 1, V + 2),
            _ => same(true, size, VADD, d, V + 1, V + 2),
        }));
    }

    /// Turns numbers around where those of `s` are negative, and clears them where those are zero.
    pub(super) fn take_signs(&mut self, size: u8, s: u8) {
        let d = self.line.reg;
        self.put(is_negative(size, V + 1, s));
        self.put(negate(size, V + 2, d));
        self.put(three(V_BSL, V + 1, V + 2, d));
        self.put(is_zero(size, V + 2, s));
        self.put(three(V_BIC, d, V + 1, V + 2));
    }

    /// `palignr`: bytes from a place in both operands on, which are registers of `size` bytes. `fit` as in `join_pairs`.
    pub(super) fn align(&mut self, size: u8, s: u8, fit: fn(u32) -> u32) {
        let (d, n) = (self.line.reg, self.line.imm as u8);
        if n < size {
            self.put(fit(join(d, s, d, n)));
        } else if n < 2 * size {
            let z = self.zero();
            self.put(fit(join(d, d, z, n - size)));
        } else {
            self.put(clear(d));
        }
    }

    /// `ptest`: zero when both have no bit in common, carry when the second has none that the first lacks.
    fn test_bits(&mut self, s: u8) {
        let d = self.line.reg;
        let any = |e: &mut Expand, op: u32, to: u8, n: u8, m: u8| {
            e.put(three(op, V + 1, n, m));
            e.put(same(true, 2, MAX_PAIRS, V + 1, V + 1, V + 1));
            e.put(from_vector(true, to, V + 1));
        };
        self.settle(0);
        if self.live & Z != 0 {
            any(self, V_AND, T[0], d, s);
        }
        if self.live & C != 0 {
            any(self, V_BIC, T[1], s, d);
        }
        const EQ: u8 = 0;
        const NE: u8 = 1;
        match (self.live & Z != 0, self.live & C != 0) {
            (_, false) => self.put(three(SUBS | WIDE, ZR, if self.live & Z != 0 { T[0] } else { ZR }, ZR)),
            (false, true) => self.put(sum_imm(SUBS | WIDE, ZR, T[1], 1).unwrap_or(0)),
            (true, true) => {
                self.put(three(SUBS | WIDE, ZR, T[0], ZR));
                self.put(cset(T[0], EQ));
                self.put(three(SUBS | WIDE, ZR, T[1], ZR));
                self.put(cset(T[1], NE));
                self.put(shifted(ORR, T[0], T[1], T[0], Shift::Lsl, 1));
                self.put(shifted(ORR, T[0], ZR, T[0], Shift::Lsl, 29));
                self.put(write_system(T[0], sysreg::NZCV));
            }
        }
        if self.live & P != 0 {
            self.constant(super::expand::reg::PARITY, 1);
        }
    }

    fn vector_3a(&mut self) {
        let i = self.line;
        let (d, imm) = (i.reg, i.imm as u8);
        if i.prefix() != Prefix::P66 {
            return self.undefined();
        }
        match i.code {
            0x08..=0x0b => {
                let k = Kind { double: i.code & 1 != 0, alone: i.code >= 0x0a };
                let how = if imm & 4 != 0 { 4 } else { imm & 3 };
                self.one_operand(k, |k, d, s| {
                    if k.alone { round_alone(k.double, how, d, s) } else { round(k.double, how, d, s) }
                });
            }
            0x0c..=0x0e => {
                let s = self.source(4, V);
                let size = [2, 3, 1][(i.code - 0x0c) as usize];
                for lane in (0..16 >> size).filter(|l| imm >> l & 1 != 0 && s != d) {
                    self.put(insert(size, d, lane, s, lane));
                }
            }
            0x0f => {
                let s = self.source(4, V);
                self.align(16, s, |word| word);
            }
            0x14..=0x17 => {
                let size = match i.code {
                    0x14 => 0,
                    0x15 => 1,
                    _ => 2 + (i.wide && i.code == 0x16) as u8,
                };
                self.put(to_general(size, T[0], d, imm & ((16 >> size) - 1)));
                match i.rm {
                    Rm::Reg(r) => self.put(mov_wide(r, T[0])),
                    Rm::Mem(m) => {
                        self.touch();
                        let at = self.place(m);
                        self.store(size, T[0], at);
                    }
                }
            }
            0x20 | 0x22 => {
                let size = if i.code == 0x20 { 0 } else { 2 + i.wide as u8 };
                // A byte comes from the lowest part of the register, whatever its number.
                let r = match i.rm {
                    Rm::Reg(r) => r,
                    rm => self.value(size, rm, T[0]),
                };
                self.put(from_general(size, d, imm & ((16 >> size) - 1), r));
            }
            0x21 => {
                let (s, from) = match i.rm {
                    Rm::Reg(r) => (r, imm >> 6),
                    Rm::Mem(m) => {
                        self.load_vector(2, V, m);
                        (V, 0)
                    }
                };
                self.put(insert(2, d, imm >> 4 & 3, s, from));
                for lane in (0..4).filter(|l| imm >> l & 1 != 0) {
                    self.put(from_general(2, d, lane, ZR));
                }
            }
            0x44 => {
                let s = self.source(4, V);
                self.put(pick(3, V + 1, d, imm & 1));
                self.put(pick(3, V + 2, s, imm >> 4 & 1));
                self.put(three(PMULL, d, V + 1, V + 2));
            }
            0x40..=0x42 | 0x60..=0x63 | 0xdf => self.rare(),
            _ => self.undefined(),
        }
    }
}
