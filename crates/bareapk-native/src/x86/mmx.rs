//! MMX: vectors of 8 bytes in the registers of the older unit for floating point numbers, and the ways between them and those
//! of SSE.
//!
//! Each of these registers is the lower half of one of arm64, and the upper half is always zero. So an operation on a whole
//! register is right when it makes zeros from zeros. For the others, arm64 has forms that take only the lower halves and
//! clear the rest.

use super::decode::{Inst, Map, Prefix, Rm};
use super::expand::{
    Expand,
    reg::{MM, V},
};
use super::vector::lanes;
use crate::front::vectors::*;
use crate::front::words::three;

/// The same operation on the lower halves of registers.
const fn half(word: u32) -> u32 {
    word & !(1 << 30)
}

/// The register of arm64 for one with a number from an instruction. There are eight, and a `REX` does not count.
pub(super) const fn place(r: u8) -> u8 {
    MM + (r & 7)
}

/// True for an instruction that works on these registers.
pub(super) fn is_mmx(i: &Inst) -> bool {
    match (i.map, i.prefix()) {
        (Map::Two, Prefix::None) => matches!(
            i.code,
            0x2a | 0x2c | 0x2d | 0x60..=0x6b | 0x6e..=0x77 | 0x7e | 0x7f | 0xc4 | 0xc5 | 0xd1..=0xd5
                | 0xd7..=0xe5 | 0xe7..=0xef | 0xf1..=0xfe
        ),
        (Map::Two, Prefix::P66) => matches!(i.code, 0x2a | 0x2c | 0x2d),
        (Map::Two, _) => i.code == 0xd6,
        (Map::Three38, Prefix::None) => matches!(i.code, 0x00..=0x0b | 0x1c..=0x1e),
        (Map::Three3a, Prefix::None) => i.code == 0x0f,
        _ => false,
    }
}

impl Expand {
    pub(super) fn mmx(&mut self) {
        let i = self.line;
        let (first, second) = (place(i.reg), if let Rm::Reg(r) = i.rm { Rm::Reg(place(r)) } else { i.rm });
        // The other operand of some is a vector of SSE or a general register.
        match (i.map, i.code) {
            (Map::Two, 0x2a) => self.line.rm = second,
            (Map::Two, 0x2c | 0x2d | 0x6e | 0x7e | 0xc4) => self.line.reg = first,
            (Map::Two, 0xc5 | 0xd7) => self.line.rm = second,
            // This one runs from the instruction as it is.
            (Map::Two, 0xf7) => return self.rare(),
            (Map::Two, 0xd6) => {
                let Rm::Reg(r) = i.rm else { return self.undefined() };
                let (d, s) = if i.repeat == Prefix::F2 { (first, r) } else { (i.reg, place(r)) };
                return self.put(low_half(d, s));
            }
            _ => (self.line.reg, self.line.rm) = (first, second),
        }
        match i.map {
            Map::Two => self.mmx_two(),
            Map::Three38 => self.mmx_38(),
            _ => {
                let s = self.source(3, V);
                self.align(8, s, half);
            }
        }
    }

    fn mmx_two(&mut self) {
        let i = self.line;
        let d = i.reg;
        match i.code {
            0x2a => {
                let s = self.source(3, V);
                if i.prefix() == Prefix::P66 {
                    self.put(widen(true, 2, false, V, s));
                    return self.put(int_to_float(true, d, V));
                }
                self.put(int_to_float(false, V, s));
                return self.put(insert(3, d, 0, V, 0));
            }
            0x2c | 0x2d if i.prefix() == Prefix::P66 => {
                let s = self.source(4, V);
                return self.cut_doubles(i.code == 0x2c, s);
            }
            0x2c | 0x2d => {
                // What is above the two numbers must leave no note about an error.
                match i.rm {
                    Rm::Reg(s) => self.put(low_half(V, s)),
                    Rm::Mem(m) => self.load_vector(3, V, m),
                }
                return self.cut_four(i.code == 0x2c, V);
            }
            0x6f => {
                return match i.rm {
                    Rm::Reg(s) => self.put(copy(d, s)),
                    Rm::Mem(m) => self.load_vector(3, d, m),
                };
            }
            0x7f | 0xe7 => {
                return match i.rm {
                    Rm::Reg(to) if i.code == 0x7f => self.put(copy(to, d)),
                    Rm::Reg(_) => self.undefined(),
                    Rm::Mem(m) => self.store_vector(3, d, m),
                };
            }
            // Shifts by bytes are for whole registers of SSE.
            0x73 if i.group() & 1 != 0 => return self.undefined(),
            0x6e | 0x7e | 0x71..=0x73 | 0xd7 => return self.integers(),
            0xc4 | 0xc5 => {
                self.line.imm &= 3;
                return self.integers();
            }
            // It marks the registers as empty for numbers with a point, and nothing here reads that mark.
            0x77 => return,
            _ => {}
        }
        let s = self.source(3, V);
        if let Some(word) = lanes(i.code, d, s) {
            // One lane of 64 bits has no form for the lower half.
            return self.put(if matches!(i.code, 0xd4 | 0xfb) { word } else { half(word) });
        }
        match i.code {
            0x63 | 0x67 | 0x6b => {
                self.put(zip(false, 3, V, d, s));
                self.put(narrow_limit(i.code == 0x67, (i.code == 0x6b) as u8, false, d, V));
            }
            0x70 => {
                let from = |lane: u8| i.imm as u8 >> (2 * lane) & 3;
                self.put(half(repeat(1, V + 1, s, from(0))));
                for lane in (1..4).filter(|l| from(*l) != from(0)) {
                    self.put(insert(1, V + 1, lane, s, from(lane)));
                }
                self.put(copy(d, V + 1));
            }
            0xd1..=0xd3 | 0xe1 | 0xe2 | 0xf1..=0xf3 => self.shift_by_vector(s),
            0xe4 | 0xe5 => {
                self.put(product(i.code == 0xe5, 1, false, V, d, s));
                self.put(shift_right(false, 2, V, V, 16));
                self.put(narrow(1, d, V));
            }
            0xf4 => {
                self.put(product(false, 2, false, V, d, s));
                self.put(low_half(d, V));
            }
            0xf5 => {
                self.put(product(true, 1, false, V, d, s));
                self.put(same(false, 2, ADD_PAIRS, V, V, V));
                self.put(low_half(d, V));
            }
            0xf6 => self.sum_of_distances(s),
            _ => self.undefined(),
        }
    }

    fn mmx_38(&mut self) {
        let i = self.line;
        let (d, low) = (i.reg, i.code & 3);
        let s = self.source(3, V);
        match i.code {
            0x00 => {
                self.put(all_bytes(V + 1, 0x87));
                self.put(three(V_AND, V + 1, V + 1, s));
                self.put(half(look_up(d, d, V + 1)));
            }
            0x01 | 0x02 => self.put(half(same(false, low, ADD_PAIRS, d, d, s))),
            0x03 | 0x05..=0x07 => self.join_pairs(s, half),
            0x04 => {
                self.put(widen(false, 0, false, V + 1, d));
                self.put(widen(true, 0, false, V + 2, s));
                self.put(same(false, 1, VMUL, V + 1, V + 1, V + 2));
                self.put(unzip(false, 1, V + 2, V + 1, V + 1));
                self.put(unzip(true, 1, V + 3, V + 1, V + 1));
                self.put(half(same(false, 1, ADD_LIMIT, d, V + 2, V + 3)));
            }
            0x08..=0x0a => self.take_signs(low, s),
            0x0b => {
                self.put(product(true, 1, false, V, d, s));
                self.put(narrow_rounded(d, V, false));
            }
            _ => self.put(absolute(low, d, s)),
        }
    }
}
