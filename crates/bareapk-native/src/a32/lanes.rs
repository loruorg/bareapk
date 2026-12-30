//! Operations on the lanes of vectors.
//!
//! The vector unit of 32-bit Arm always clears numbers that are too small to be normal, and has only one NaN as a result. The
//! code here follows the control register in both, as the floating point unit does. Programs do not depend on the
//! difference, which is below 2^-126.

use super::expand::{Expand, reg};
use super::vector::{bit, bits, double, extract, insert};
use crate::front::Item;
use crate::front::words::*;
use reg::{BASE, T, V};

/// All 128 bits of the registers.
const Q: u32 = 1 << 30;

/// How an operation uses its target.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Old {
    Lost,
    Used,
}

/// The size and the second bit of a shift by a constant are the same on both.
const fn shift(op: u32, unsigned: bool, imm7: u32) -> u32 {
    0x0f00_0400 | (unsigned as u32) << 29 | imm7 << 16 | op << 11
}

const fn same(op: u32, unsigned: bool, size: u32) -> u32 {
    0x0e20_0400 | (unsigned as u32) << 29 | size << 22 | op << 11
}

const fn misc(op: u32, unsigned: bool, size: u32) -> u32 {
    0x0e20_0800 | (unsigned as u32) << 29 | size << 22 | op << 12
}

const fn long(op: u32, unsigned: bool, size: u32) -> u32 {
    0x0e20_0000 | (unsigned as u32) << 29 | size << 22 | op << 12
}

const MOVE: u32 = 0x0ea0_1c00;

/// A half register has one lane of 64 bits, and arm64 has operations on one number for that.
const fn one_lane(word: u32) -> u32 {
    word | 0x5000_0000
}

impl Expand {
    pub(super) fn lanes(&mut self, raw: u32) {
        let (d, n, m) = (double(raw, 12, 22), double(raw, 16, 7), double(raw, 0, 5));
        let (u, q) = (bit(raw, 24), bit(raw, 6));
        if !bit(raw, 23) {
            return self.same_length(raw, u, q, d, n, m);
        }
        if bit(raw, 4) {
            if bits(raw, 21, 19) == 0 && !bit(raw, 7) {
                return self.modified(raw, u, q, d);
            }
            return self.shift_constant(raw, u, q, d, m);
        }
        let size = bits(raw, 21, 20);
        if size != 3 {
            return if q { self.by_lane(raw, u, d, n) } else { self.lengths(raw, u, size, d, n, m) };
        }
        if !u {
            // `EXT` with the same constant.
            let at = bits(raw, 11, 8);
            return self.apply3(q, 0x2e00_0000 | at << 11, Old::Lost, d, n, m);
        }
        if !bit(raw, 11) {
            return self.two_registers(raw, q, d, m);
        }
        match bits(raw, 11, 7) {
            16..24 => self.look_up(raw, d, n, m),
            24 => {
                let imm = bits(raw, 19, 16);
                let size = imm.trailing_zeros();
                if size > 2 {
                    return self.push(Item::Undefined);
                }
                let lane = (imm >> (size + 1)) + (m as u32 & 1) * (8 >> size);
                let word = 0x0e00_0400 | (lane << (size + 1) | 1 << size) << 16;
                if q {
                    self.put(two(word | Q, d / 2, m / 2));
                } else {
                    self.put(two(word, V, m / 2));
                    self.d_out(d, V);
                }
            }
            _ => self.push(Item::Undefined),
        }
    }

    /// An operation with two operands on whole registers, or on halves.
    fn apply3(&mut self, q: bool, word: u32, old: Old, d: u8, n: u8, m: u8) {
        if q {
            if (d | n | m) & 1 != 0 {
                return self.push(Item::Undefined);
            }
            return self.put(three(word | Q, d / 2, n / 2, m / 2));
        }
        let (vn, vm) = (self.d_in(n, V + 1), self.d_in(m, V + 2));
        if old == Old::Used {
            self.put(extract(3, V, d / 2, d & 1));
        }
        self.put(three(word, V, vn, vm));
        self.d_out(d, V);
    }

    fn apply2(&mut self, q: bool, word: u32, old: Old, d: u8, m: u8) {
        if q {
            if (d | m) & 1 != 0 {
                return self.push(Item::Undefined);
            }
            return self.put(two(word | Q, d / 2, m / 2));
        }
        let vm = self.d_in(m, V + 2);
        if old == Old::Used {
            self.put(extract(3, V, d / 2, d & 1));
        }
        self.put(two(word, V, vm));
        self.d_out(d, V);
    }

    fn same_length(&mut self, raw: u32, u: bool, q: bool, d: u8, n: u8, m: u8) {
        let (size, code) = (bits(raw, 21, 20), bits(raw, 11, 8) << 1 | bits(raw, 4, 4));
        // Whole numbers have the same order of operations on arm64.
        let integer = |op: u32| same(op, u, size);
        // The upper bit of the size chooses between two operations with floating point numbers. The lower one is half
        // precision, which these processors do not have.
        let high = size >> 1;
        let float = |op: u32, unsigned: bool| same(op, unsigned, high << 1);
        if code >= 0x18 && size & 1 != 0 {
            return self.push(Item::Undefined);
        }
        let (word, old) = match code {
            0..=2 => (integer(code), Old::Lost),
            // Logical operations. Those that choose bits use the target.
            3 => (integer(3), if u && size != 0 { Old::Used } else { Old::Lost }),
            4..=7 => (integer(code), Old::Lost),
            // The number and the amount have changed places.
            8..=11 => {
                let word = if size == 3 && !q { one_lane(integer(code)) } else { integer(code) };
                return self.apply3(q, word, Old::Lost, d, m, n);
            }
            12..=14 => (integer(code), Old::Lost),
            15 | 18 => (integer(code), Old::Used),
            16 | 17 | 19 => (integer(code), Old::Lost),
            20 | 21 | 23 if !q => (integer(code), Old::Lost),
            22 => (integer(22), Old::Lost),
            0x19 if !u => (float(0x19, false), Old::Used),
            0x1a => (float(0x1a, u), Old::Lost),
            0x1b if u && high == 0 => (float(0x1b, true), Old::Lost),
            0x1b if !u => return self.sum_of_product(q, high != 0, d, n, m),
            0x1c if u || high == 0 => (float(0x1c, u), Old::Lost),
            0x1d if u => (float(0x1d, true), Old::Lost),
            0x1e => (float(0x1e, u), Old::Lost),
            0x1f if !u => return self.step(q, high != 0, d, n, m),
            _ => return self.push(Item::Undefined),
        };
        let word = if size == 3 && !q && code < 0x18 && code != 3 { one_lane(word) } else { word };
        self.apply3(q, word, old, d, n, m);
    }

    /// Registers of arm64 for the operands of an operation in several steps.
    fn sources(&mut self, q: bool, n: u8, m: u8) -> (u8, u8, u32) {
        if q { (n / 2, m / 2, Q) } else { (self.d_in(n, V + 1), self.d_in(m, V + 2), 0) }
    }

    fn result(&mut self, q: bool, d: u8, from: u8) {
        if q { self.put(three(MOVE | Q, d / 2, from, from)) } else { self.d_out(d, from) }
    }

    /// A sum with a product that is rounded first.
    fn sum_of_product(&mut self, q: bool, sub: bool, d: u8, n: u8, m: u8) {
        if q && (d | n | m) & 1 != 0 {
            return self.push(Item::Undefined);
        }
        let (vn, vm, all) = self.sources(q, n, m);
        self.put(three(same(0x1b, true, 0) | all, V, vn, vm));
        let a = if q { d / 2 } else { self.d_in(d, V + 3) };
        self.put(three(same(0x1a, false, (sub as u32) << 1) | all, V, a, V));
        self.result(q, d, V);
    }

    /// Steps to a reciprocal, or to that of a square root. The product is rounded here, and not on arm64.
    fn step(&mut self, q: bool, root: bool, d: u8, n: u8, m: u8) {
        if q && (d | n | m) & 1 != 0 {
            return self.push(Item::Undefined);
        }
        let (vn, vm, all) = self.sources(q, n, m);
        // `2 - n * m`, or `(3 - n * m) / 2`.
        self.put(three(same(0x1b, true, 0) | all, V, vn, vm));
        self.put(two(if root { 0x0f00_f500 } else { 0x0f00_f400 } | all, V + 3, 0));
        self.put(three(same(0x1a, false, 2) | all, V + 3, V + 3, V));
        if root {
            // A half as a constant, and its product.
            self.put(0x0f03_f400 | all | (V as u32 + 4));
            self.put(three(same(0x1b, true, 0) | all, V + 3, V + 3, V + 4));
        }
        // Infinity times zero has a result of its own, which the step of arm64 knows.
        self.put(three(same(0x1f, false, (root as u32) << 1) | all, V + 4, vn, vm));
        self.put(three(same(0x1c, false, 0) | all, V, V, V));
        self.put(three(same(3, true, 1) | all, V, V + 3, V + 4));
        self.result(q, d, V);
    }

    fn modified(&mut self, raw: u32, i: bool, q: bool, d: u8) {
        let (mode, op) = (bits(raw, 11, 8), bit(raw, 5));
        if op && mode == 15 || q && d & 1 != 0 {
            return self.push(Item::Undefined);
        }
        let imm = (i as u32) << 7 | bits(raw, 18, 16) << 4 | bits(raw, 3, 0);
        let word = 0x0f00_0400 | (op as u32) << 29 | (imm >> 5) << 16 | mode << 12 | (imm & 31) << 5;
        if q {
            return self.put(word | Q | (d as u32 / 2));
        }
        // Some of them change bits of the old value.
        if mode & 1 != 0 && mode < 12 {
            self.put(extract(3, V, d / 2, d & 1));
        }
        self.put(word | V as u32);
        self.d_out(d, V);
    }

    fn shift_constant(&mut self, raw: u32, u: bool, q: bool, d: u8, m: u8) {
        let imm7 = bits(raw, 7, 7) << 6 | bits(raw, 21, 16);
        match bits(raw, 11, 8) {
            code @ 0..8 => {
                let used = matches!(code, 1 | 3 | 4) || code == 5 && u;
                if code == 4 && !u || code == 6 && !u {
                    return self.push(Item::Undefined);
                }
                let word = shift(code << 1, u, imm7);
                let word = if imm7 >= 64 && !q { one_lane(word) } else { word };
                self.apply2(q, word, if used { Old::Used } else { Old::Lost }, d, m);
            }
            // Narrower results.
            code @ (8 | 9) if m & 1 == 0 && imm7 < 64 => {
                self.put(two(shift(code << 1 | q as u32, u, imm7), V, m / 2));
                self.d_out(d, V);
            }
            10 if !q && d & 1 == 0 && imm7 < 64 => {
                let vm = self.d_in(m, V + 2);
                self.put(two(shift(0x14, u, imm7), d / 2, vm));
            }
            14 if (32..64).contains(&imm7) => self.apply2(q, shift(0x1c, u, imm7), Old::Lost, d, m),
            15 if (32..64).contains(&imm7) => self.apply2(q, shift(0x1f, u, imm7), Old::Lost, d, m),
            _ => self.push(Item::Undefined),
        }
    }

    /// Operations whose operands and result have lanes of different sizes.
    fn lengths(&mut self, raw: u32, u: bool, size: u32, d: u8, n: u8, m: u8) {
        let code = bits(raw, 11, 8);
        let word = long(code, u, size);
        match code {
            4 | 6 => {
                if (n | m) & 1 != 0 {
                    return self.push(Item::Undefined);
                }
                self.put(three(word, V, n / 2, m / 2));
                self.d_out(d, V);
            }
            15 => self.push(Item::Undefined),
            _ if d & 1 != 0 || matches!(code, 1 | 3) && n & 1 != 0 => self.push(Item::Undefined),
            _ => {
                let vn = if matches!(code, 1 | 3) { n / 2 } else { self.d_in(n, V + 1) };
                let vm = self.d_in(m, V + 2);
                self.put(three(word, d / 2, vn, vm));
            }
        }
    }

    /// Operations of all lanes with one lane. The highest bit is the size of the registers, or "without a sign" where the
    /// result is longer.
    fn by_lane(&mut self, raw: u32, high: bool, d: u8, n: u8) {
        let (size, code) = (bits(raw, 21, 20), bits(raw, 11, 8));
        let (m, lane) = match size {
            1 => (bits(raw, 2, 0) as u8, bits(raw, 5, 5) << 1 | bits(raw, 3, 3)),
            2 => (bits(raw, 3, 0) as u8, bits(raw, 5, 5)),
            _ => return self.push(Item::Undefined),
        };
        let lane = lane + (m as u32 & 1) * (4 >> (size - 1));
        // The number of the lane lies in three places.
        let at = if size == 1 {
            (lane >> 2) << 11 | (lane >> 1 & 1) << 21 | (lane & 1) << 20
        } else {
            (lane >> 1) << 11 | (lane & 1) << 21
        };
        let word = |op: u32, u: bool| 0x0f00_0000 | (u as u32) << 29 | size << 22 | op << 12 | at;
        let is_long = matches!(code, 2 | 3 | 6 | 7 | 10 | 11);
        if is_long {
            if d & 1 != 0 {
                return self.push(Item::Undefined);
            }
            let vn = self.d_in(n, V + 1);
            return self.put(three(word(code, high && code & 1 == 0), d / 2, vn, m / 2));
        }
        let q = high;
        if q && (d | n) & 1 != 0 {
            return self.push(Item::Undefined);
        }
        let all = if q { Q } else { 0 };
        let vn = if q { n / 2 } else { self.d_in(n, V + 1) };
        match code {
            0 | 4 => {
                let a = if q {
                    d / 2
                } else {
                    self.put(extract(3, V, d / 2, d & 1));
                    V
                };
                self.put(three(word(code, true) | all, a, vn, m / 2));
                if !q {
                    self.d_out(d, V);
                }
            }
            1 | 5 | 9 if size == 2 => {
                self.put(three(word(9, false) | all, V, vn, m / 2));
                if code != 9 {
                    let a = if q { d / 2 } else { self.d_in(d, V + 3) };
                    self.put(three(same(0x1a, false, if code == 5 { 2 } else { 0 }) | all, V, a, V));
                }
                self.result(q, d, V);
            }
            8 | 12 | 13 => {
                self.put(three(word(code, false) | all, V, vn, m / 2));
                self.result(q, d, V);
            }
            _ => self.push(Item::Undefined),
        }
    }

    fn two_registers(&mut self, raw: u32, q: bool, d: u8, m: u8) {
        let (size, code) = (bits(raw, 19, 18), bits(raw, 10, 7));
        let float = code & 8 != 0;
        let mut old = Old::Lost;
        let word = match (bits(raw, 17, 16), code) {
            (0, 0) => misc(0, false, size),
            (0, 1) => misc(0, true, size),
            (0, 2) => misc(1, false, size),
            (0, 4 | 5) => misc(2, code & 1 != 0, size),
            (0, 12 | 13) => {
                old = Old::Used;
                misc(6, code & 1 != 0, size)
            }
            (0, 8) => misc(4, false, size),
            (0, 9) => misc(4, true, size),
            (0, 10) => misc(5, false, 0),
            (0, 11) => misc(5, true, 0),
            (0, 14) => misc(7, false, size),
            (0, 15) => misc(7, true, size),
            // Comparisons with zero, the absolute value, the other sign.
            (1, _) if float && size != 2 => return self.push(Item::Undefined),
            (1, _) => {
                let base = if float { 4 } else { 0 };
                match code & 7 {
                    0 => misc(8 + base, false, size),
                    1 => misc(8 + base, true, size),
                    2 => misc(9 + base, false, size),
                    3 => misc(9 + base, true, size),
                    4 => misc(10 + base, false, size),
                    6 => misc(11 + base, false, size),
                    7 => misc(11 + base, true, size),
                    _ => return self.push(Item::Undefined),
                }
            }
            (2, 0..4) => return self.exchange(code, size, q, d, m),
            (2, 4 | 5) => {
                if m & 1 != 0 || size == 3 {
                    return self.push(Item::Undefined);
                }
                let (op, u) = if code == 4 { (0x12, q) } else { (0x14, q) };
                self.put(two(misc(op, u, size), V, m / 2));
                return self.d_out(d, V);
            }
            (2, 6) if !q && d & 1 == 0 && size != 3 => {
                let vm = self.d_in(m, V + 2);
                return self.put(two(misc(0x13, true, size), d / 2, vm));
            }
            (2, 12) if !q && m & 1 == 0 && size == 1 => {
                self.put(two(misc(0x16, false, 0), V, m / 2));
                return self.d_out(d, V);
            }
            (2, 14) if !q && d & 1 == 0 && size == 1 => {
                let vm = self.d_in(m, V + 2);
                return self.put(two(misc(0x17, false, 0), d / 2, vm));
            }
            (3, _) if size != 2 => return self.push(Item::Undefined),
            (3, 8) => misc(0x1c, false, 2),
            (3, 9) => misc(0x1c, true, 2),
            (3, 10) => misc(0x1d, false, 2),
            (3, 11) => misc(0x1d, true, 2),
            (3, 12) => misc(0x1d, false, 0),
            (3, 13) => misc(0x1d, true, 0),
            (3, 14) => misc(0x1b, false, 2),
            (3, 15) => misc(0x1b, true, 2),
            _ => return self.push(Item::Undefined),
        };
        self.apply2(q, word, old, d, m);
    }

    /// Operations that change both registers: exchange, transpose, and two ways to put lanes into another order.
    fn exchange(&mut self, code: u32, size: u32, q: bool, d: u8, m: u8) {
        if q && (d | m) & 1 != 0 || size == 3 && code != 0 {
            return self.push(Item::Undefined);
        }
        if d == m {
            // An exchange with itself changes nothing, and the others have no defined result.
            return;
        }
        let (vd, vm, all) = self.sources(q, d, m);
        // Halves with two lanes of 32 bits have only one other order.
        let (first, second) = match code {
            0 => {
                self.put(three(MOVE | all, V, vm, vm));
                self.put(three(MOVE | all, V + 3, vd, vd));
                self.result(q, d, V);
                return self.result(q, m, V + 3);
            }
            1 => (0x2800, 0x6800),
            _ if !q && size == 2 => (0x2800, 0x6800),
            2 => (0x1800, 0x5800),
            _ => (0x3800, 0x7800),
        };
        self.put(three(0x0e00_0000 | all | size << 22 | first, V, vd, vm));
        self.put(three(0x0e00_0000 | all | size << 22 | second, V + 3, vd, vm));
        self.result(q, d, V);
        self.result(q, m, V + 3);
    }

    /// Bytes from a table of up to four halves.
    fn look_up(&mut self, raw: u32, d: u8, n: u8, m: u8) {
        let (count, keep) = (bits(raw, 9, 8) as u8 + 1, bit(raw, 6));
        if n + count > 32 {
            return self.push(Item::Undefined);
        }
        // The table begins at a whole register, and has zeros where it ends inside of one.
        for i in 0..count {
            let (r, to) = (n + i, V + 4 + i / 2);
            if i & 1 == 0 {
                self.put(extract(3, to, r / 2, r & 1));
            } else {
                let from = self.d_in(r, V + 3);
                self.put(insert(3, to, 1, from));
            }
        }
        let vm = self.d_in(m, V + 2);
        self.put(three(0x0e00_0000 | (count as u32).div_ceil(2).saturating_sub(1) << 13, V, V + 4, vm));
        if keep {
            // Only bytes whose number lies in the table change: `movi`, `cmhi`, `bsl`.
            let most = 8 * count as u32;
            self.put(0x0f00_e400 | (most >> 5) << 16 | (most & 31) << 5 | (V as u32 + 3));
            self.put(three(same(6, true, 0), V + 3, V + 3, vm));
            let a = self.d_in(d, V + 1);
            self.put(three(same(3, true, 1), V + 3, V, a));
            return self.d_out(d, V + 3);
        }
        self.d_out(d, V);
    }

    /// Loads and stores of structures: lanes that lie beside each other in memory go to different registers.
    pub(super) fn structures(&mut self, raw: u32) {
        let (rn, rm, load) = (bits(raw, 19, 16) as u8, bits(raw, 3, 0) as u8, bit(raw, 21));
        let d = double(raw, 12, 22);
        if rn == 15 {
            return self.push(Item::Undefined);
        }
        self.put(three(ADD | WIDE, T[2], BASE, rn));
        let size = if !bit(raw, 23) {
            self.whole_structures(raw, load, d)
        } else {
            self.one_structure(raw, load, d)
        };
        let Some(size) = size else { return self.push(Item::Undefined) };
        match rm {
            15 => {}
            13 => self.add(rn, rn, size),
            _ => self.put(three(ADD, rn, rn, rm)),
        }
    }

    /// Moves whole registers. Returns the number of bytes.
    fn whole_structures(&mut self, raw: u32, load: bool, d: u8) -> Option<i32> {
        let size = bits(raw, 7, 6);
        // Elements of a structure, distance of their registers, and how many such groups.
        let (elements, step, groups) = match bits(raw, 11, 8) {
            7 => (1, 1, 1),
            10 => (1, 1, 2),
            6 => (1, 1, 3),
            2 => (1, 1, 4),
            8 => (2, 1, 1),
            9 => (2, 2, 1),
            3 => (2, 2, 2),
            4 => (3, 1, 1),
            5 => (3, 2, 1),
            0 => (4, 1, 1),
            1 => (4, 2, 1),
            _ => return None,
        };
        if d + (elements - 1) * step + groups > 32 || elements > 1 && size == 3 {
            return None;
        }
        if elements == 1 {
            let mut i = 0;
            while i < groups {
                let r = d + i;
                if r & 1 == 0 && i + 1 < groups {
                    self.put(mem_vector(4, load, r / 2, T[2], 8 * i as i32)?);
                    i += 2;
                } else {
                    self.vector_move(load, true, r, T[2], 8 * i as i32);
                    i += 1;
                }
            }
            return Some(8 * groups as i32);
        }
        let code = [0, 0, 8, 4, 0][elements as usize];
        let word = 0x0c00_0000 | (load as u32) << 22 | code << 12 | size << 10;
        for g in 0..groups {
            let mut at = T[2];
            if g > 0 {
                at = T[3];
                self.put(sum_imm(ADD, at, T[2], 8 * elements as u32 * g as u32)? | WIDE);
            }
            if !load {
                for e in 0..elements {
                    let r = d + g + e * step;
                    self.put(extract(3, V + e, r / 2, r & 1));
                }
            }
            self.put(two(word, V, at));
            if load {
                for e in 0..elements {
                    self.d_out(d + g + e * step, V + e);
                }
            }
        }
        Some(8 * elements as i32 * groups as i32)
    }

    /// Moves one lane of some registers, or one value to all lanes. Returns the number of bytes.
    fn one_structure(&mut self, raw: u32, load: bool, d: u8) -> Option<i32> {
        let elements = bits(raw, 9, 8) as u8 + 1;
        let size = bits(raw, 11, 10);
        if size == 3 {
            let size = bits(raw, 7, 6).min(2);
            let two_halves = bit(raw, 5);
            let step = 1 + two_halves as u8;
            if !load || d + (elements - 1) * step >= 32 {
                return None;
            }
            for e in 0..elements {
                let at = self.element(e, size)?;
                // `ld1r`.
                self.put(two(0x0d40_c000 | size << 10, V, at));
                self.d_out(d + e * step, V);
                if elements == 1 && two_halves {
                    self.d_out((d + 1) & 31, V);
                }
            }
            return Some((elements as i32) << size);
        }
        let lane = bits(raw, 7, 5) >> size;
        let step = match size {
            1 => 1 + bit(raw, 5) as u8,
            2 => 1 + bit(raw, 6) as u8,
            _ => 1,
        };
        if d + (elements - 1) * step >= 32 {
            return None;
        }
        for e in 0..elements {
            let at = self.element(e, size)?;
            let r = d + e * step;
            let lane = lane + (r as u32 & 1) * (8 >> size);
            // The number of the lane, in units of the size, fills the bits from the highest one on.
            let place = lane << size;
            let (q, s, low) = (place >> 3, place >> 2 & 1, place & 3);
            let code = [0, 2, 4][size as usize];
            let word = 0x0d00_0000 | q << 30 | (load as u32) << 22 | code << 13 | s << 12 | low << 10;
            self.put(two(word, r / 2, at));
        }
        Some((elements as i32) << size)
    }

    /// The place of an element of a structure.
    fn element(&mut self, e: u8, size: u32) -> Option<u8> {
        if e == 0 {
            return Some(T[2]);
        }
        self.put(sum_imm(ADD, T[3], T[2], (e as u32) << size)? | WIDE);
        Some(T[3])
    }
}
