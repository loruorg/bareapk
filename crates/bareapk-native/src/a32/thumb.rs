//! From the 16 or 32 bits of a T32 instruction to an [`Op`].

use super::arm::{self, shifted};
use super::op::*;

const fn bits(raw: u32, hi: u32, lo: u32) -> u32 {
    (raw >> lo) & ((1 << (hi - lo + 1)) - 1)
}

const fn bit(raw: u32, at: u32) -> bool {
    raw >> at & 1 != 0
}

const fn reg(raw: u32, lo: u32) -> u8 {
    (raw >> lo & 15) as u8
}

const fn low(raw: u32, lo: u32) -> u8 {
    (raw >> lo & 7) as u8
}

const fn signed(raw: u32, count: u32) -> i32 {
    (raw << (32 - count)) as i32 >> (32 - count)
}

const fn plain(rm: u8) -> Operand {
    Operand::Reg { rm, shift: Shift::Lsl, amount: 0 }
}

/// The conditions of the instructions behind an `IT`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Then(u8);

impl Then {
    /// From the bits that the processor has in its status register.
    pub fn new(bits: u8) -> Then {
        Then(bits)
    }

    /// The condition of the next instruction, and whether it is under an `IT` at all.
    fn next(&mut self) -> (u8, bool) {
        if self.0 & 15 == 0 {
            return (14, false);
        }
        let cond = self.0 >> 4;
        self.0 = if self.0 & 7 == 0 { 0 } else { self.0 & 0xe0 | self.0 << 1 & 0x1f };
        (cond, true)
    }
}

/// True when the instruction that begins with this half word has 32 bits.
pub const fn is_long(first: u16) -> bool {
    first >> 11 >= 0x1d
}

/// The instruction at `pc`, whose lowest bit is set. The second half word counts only for one with 32 bits.
pub fn decode(first: u16, second: u16, pc: u32, then: &mut Then) -> Line {
    let before = then.0;
    let (cond, inside) = then.next();
    if !is_long(first) {
        let raw = first as u32;
        if raw & 0xff00 == 0xbf00 && raw & 15 != 0 {
            *then = Then(raw as u8);
            return Line { pc, len: 2, cond: 14, then: (0, then.0), op: Op::Nop };
        }
        let (own, op) = short(raw, pc, !inside);
        return Line { pc, len: 2, cond: own.unwrap_or(cond), then: (before, then.0), op };
    }
    let raw = (first as u32) << 16 | second as u32;
    let (own, op) = long(raw, pc);
    Line { pc, len: 4, cond: own.unwrap_or(cond), then: (before, then.0), op }
}

/// `s` is true when the operations of 16 bits set the flags. A branch has a condition of its own.
fn short(raw: u32, pc: u32, s: bool) -> (Option<u8>, Op) {
    let here = pc.wrapping_add(3);
    let data = |op: Alu, rd: u8, rn: u8, b: Operand| Op::Data { op, s, rd, rn, b };
    let imm = |v: u32| Operand::Imm(v, None);
    let mem = |load: bool, unit: Unit, rt: u8, rn: u8, offset: Offset| Op::Mem {
        load,
        unit,
        rt,
        rn,
        offset,
        mode: Mode::Offset,
    };
    let (d, n, m) = (low(raw, 0), low(raw, 3), low(raw, 6));
    let imm8 = raw & 0xff;
    let op = match raw >> 11 {
        // A shift by 0 to the left is a copy.
        0..3 => data(Alu::Mov, d, 0, shifted(n, raw >> 11, bits(raw, 10, 6))),
        3 => {
            let op = if bit(raw, 9) { Alu::Sub } else { Alu::Add };
            data(op, d, n, if bit(raw, 10) { imm(m as u32) } else { plain(m) })
        }
        4 => data(Alu::Mov, low(raw, 8), 0, imm(imm8)),
        5 => Op::Data { op: Alu::Cmp, s: true, rd: 0, rn: low(raw, 8), b: imm(imm8) },
        6 => data(Alu::Add, low(raw, 8), low(raw, 8), imm(imm8)),
        7 => data(Alu::Sub, low(raw, 8), low(raw, 8), imm(imm8)),
        8 if !bit(raw, 10) => registers(raw, s),
        8 => {
            let (rm, rd) = (reg(raw, 3), low(raw, 0) | (bit(raw, 7) as u8) << 3);
            match bits(raw, 9, 8) {
                0 => Op::Data { op: Alu::Add, s: false, rd, rn: rd, b: plain(rm) },
                1 => Op::Data { op: Alu::Cmp, s: true, rd: 0, rn: rd, b: plain(rm) },
                2 => Op::Data { op: Alu::Mov, s: false, rd, rn: 0, b: plain(rm) },
                _ => Op::BranchReg { rm, link: bit(raw, 7).then_some(pc.wrapping_add(2)) },
            }
        }
        9 => mem(true, Unit::Word, low(raw, 8), 15, Offset::Imm(imm8 as i32 * 4)),
        10 | 11 => {
            let offset = Offset::Reg { rm: m, shift: Shift::Lsl, amount: 0, minus: false };
            let (load, unit) = [
                (false, Unit::Word),
                (false, Unit::Half),
                (false, Unit::Byte),
                (true, Unit::SignedByte),
                (true, Unit::Word),
                (true, Unit::Half),
                (true, Unit::Byte),
                (true, Unit::SignedHalf),
            ][bits(raw, 11, 9) as usize];
            mem(load, unit, d, n, offset)
        }
        c @ 12..18 => {
            let (unit, scale) = [(Unit::Word, 4), (Unit::Byte, 1), (Unit::Half, 2)][(c as usize - 12) / 2];
            mem(c & 1 != 0, unit, d, n, Offset::Imm(bits(raw, 10, 6) as i32 * scale))
        }
        18 | 19 => mem(bit(raw, 11), Unit::Word, low(raw, 8), 13, Offset::Imm(imm8 as i32 * 4)),
        20 => Op::Address { rd: low(raw, 8), v: (here & !3).wrapping_add(imm8 * 4) },
        21 => Op::Data { op: Alu::Add, s: false, rd: low(raw, 8), rn: 13, b: imm(imm8 * 4) },
        22 | 23 => return various(raw, pc),
        24 | 25 => {
            let (rn, load) = (low(raw, 8), bit(raw, 11));
            // A base that is loaded too keeps the loaded value.
            let back = !(load && imm8 >> rn & 1 != 0);
            Op::Many { load, rn, list: imm8 as u16, up: true, before: false, back }
        }
        26 | 27 => match bits(raw, 11, 8) as u8 {
            // The word that Linux has for a breakpoint.
            14 if raw & 0xff == 1 => Op::Breakpoint,
            14 => Op::Undefined,
            15 => Op::Service,
            cond => {
                let to = here.wrapping_add((signed(raw, 8) * 2) as u32) | 1;
                return (Some(cond), Op::Branch { to, link: None });
            }
        },
        _ => Op::Branch { to: here.wrapping_add((signed(raw, 11) * 2) as u32) | 1, link: None },
    };
    (None, op)
}

/// Operations of 16 bits with two registers.
fn registers(raw: u32, s: bool) -> Op {
    let (d, m) = (low(raw, 0), low(raw, 3));
    let by =
        |shift: Shift| Op::Data { op: Alu::Mov, s, rd: d, rn: 0, b: Operand::ByReg { rm: d, shift, rs: m } };
    let data = |op: Alu| Op::Data { op, s: s || op.is_compare(), rd: d, rn: d, b: plain(m) };
    match bits(raw, 9, 6) {
        0 => data(Alu::And),
        1 => data(Alu::Eor),
        2 => by(Shift::Lsl),
        3 => by(Shift::Lsr),
        4 => by(Shift::Asr),
        5 => data(Alu::Adc),
        6 => data(Alu::Sbc),
        7 => by(Shift::Ror),
        8 => data(Alu::Tst),
        9 => Op::Data { op: Alu::Rsb, s, rd: d, rn: m, b: Operand::Imm(0, None) },
        10 => data(Alu::Cmp),
        11 => data(Alu::Cmn),
        12 => data(Alu::Orr),
        13 => Op::Mul { s, sub: false, rd: d, rn: m, rm: d, ra: 15 },
        14 => data(Alu::Bic),
        _ => data(Alu::Mvn),
    }
}

fn various(raw: u32, pc: u32) -> (Option<u8>, Op) {
    let (d, m) = (low(raw, 0), low(raw, 3));
    let op = match bits(raw, 11, 8) {
        0 => {
            let v = bits(raw, 6, 0) * 4;
            let op = if bit(raw, 7) { Alu::Sub } else { Alu::Add };
            Op::Data { op, s: false, rd: 13, rn: 13, b: Operand::Imm(v, None) }
        }
        2 => {
            let (signed, bits) = [(true, 16), (true, 8), (false, 16), (false, 8)][bits(raw, 7, 6) as usize];
            Op::Extend { signed, bits, rd: d, rn: 15, rm: m, rotate: 0 }
        }
        // `CBZ` and `CBNZ` have no condition of their own, but never stand behind an `IT`.
        n @ (1 | 3 | 9 | 11) => {
            let distance = (bit(raw, 9) as u32) << 6 | bits(raw, 7, 3) << 1;
            let to = pc.wrapping_add(3).wrapping_add(distance) | 1;
            Op::BranchZero { rn: d, nonzero: n >= 8, to }
        }
        4 | 5 => {
            let list = raw as u16 & 0xff | (bit(raw, 8) as u16) << 14;
            Op::Many { load: false, rn: 13, list, up: false, before: true, back: true }
        }
        12 | 13 => {
            let list = raw as u16 & 0xff | (bit(raw, 8) as u16) << 15;
            Op::Many { load: true, rn: 13, list, up: true, before: false, back: true }
        }
        10 => match bits(raw, 7, 6) {
            0 => Op::Unary { op: Unary::Rev, rd: d, rm: m },
            1 => Op::Unary { op: Unary::Rev16, rd: d, rm: m },
            3 => Op::Unary { op: Unary::Revsh, rd: d, rm: m },
            _ => Op::Undefined,
        },
        14 => return (Some(14), Op::Breakpoint),
        15 => {
            if raw & 0xf0 == 0x10 {
                Op::Yield
            } else {
                Op::Nop
            }
        }
        _ => Op::Undefined,
    };
    (None, op)
}

/// The constant of 12 bits in an instruction of 32: a byte that is repeated, or one with its highest bit set and turned.
fn constant(raw: u32) -> Operand {
    let v = (bit(raw, 26) as u32) << 11 | bits(raw, 14, 12) << 8 | raw & 0xff;
    let b = v & 0xff;
    match v >> 8 {
        0 => Operand::Imm(b, None),
        1 => Operand::Imm(b << 16 | b, None),
        2 => Operand::Imm(b << 24 | b << 8, None),
        3 => Operand::Imm(b << 24 | b << 16 | b << 8 | b, None),
        _ => {
            let v = (b & 0x7f | 0x80).rotate_right(v >> 7);
            Operand::Imm(v, Some(v >> 31 != 0))
        }
    }
}

/// The operation with number `n`. Without a target or a source, some become others.
fn operation(n: u32, s: bool, rd: u8, rn: u8, b: Operand) -> Op {
    let (op, compare) = match n {
        0 => (Alu::And, Some(Alu::Tst)),
        1 => (Alu::Bic, None),
        2 if rn == 15 => (Alu::Mov, None),
        2 => (Alu::Orr, None),
        3 if rn == 15 => (Alu::Mvn, None),
        3 => (Alu::Orn, None),
        4 => (Alu::Eor, Some(Alu::Teq)),
        8 => (Alu::Add, Some(Alu::Cmn)),
        10 => (Alu::Adc, None),
        11 => (Alu::Sbc, None),
        13 => (Alu::Sub, Some(Alu::Cmp)),
        14 => (Alu::Rsb, None),
        _ => return Op::Undefined,
    };
    match compare {
        Some(c) if rd == 15 && s => Op::Data { op: c, s: true, rd: 0, rn, b },
        _ => Op::Data { op, s, rd, rn, b },
    }
}

fn long(raw: u32, pc: u32) -> (Option<u8>, Op) {
    let (rn, rd, rm) = (reg(raw, 16), reg(raw, 8), reg(raw, 0));
    let op1 = bits(raw, 26, 20);
    let op = match bits(raw, 28, 27) {
        1 => match op1 {
            _ if op1 & 0x64 == 0 => many(raw),
            _ if op1 & 0x64 == 4 => dual(raw),
            _ if op1 & 0x60 == 0x20 => {
                let b = shifted(rm, raw >> 4, bits(raw, 14, 12) << 2 | bits(raw, 7, 6));
                match bits(raw, 24, 21) {
                    6 => {
                        let n = (bits(raw, 14, 12) << 2 | bits(raw, 7, 6)) as u8;
                        let top = bit(raw, 5);
                        Op::Pack { rd, rn, rm, amount: if top && n == 0 { 32 } else { n }, top }
                    }
                    n => operation(n, bit(raw, 20), rd, rn, b),
                }
            }
            _ => vector(raw),
        },
        2 if !bit(raw, 15) && !bit(raw, 25) => {
            operation(bits(raw, 24, 21), bit(raw, 20), rd, rn, constant(raw))
        }
        2 if !bit(raw, 15) => binary(raw, pc),
        2 => return branch(raw, pc),
        _ if op1 & 0x71 == 0 || op1 & 0x67 == 1 || op1 & 0x67 == 3 || op1 & 0x67 == 5 => single(raw),
        _ if op1 & 0x71 == 0x10 => vector(raw),
        _ if op1 & 0x70 == 0x20 => register(raw),
        _ if op1 & 0x78 == 0x30 => multiply(raw),
        _ if op1 & 0x78 == 0x38 => multiply_long(raw),
        _ if op1 & 0x40 != 0 => vector(raw),
        _ => Op::Undefined,
    };
    (None, op)
}

fn many(raw: u32) -> Op {
    let (rn, list) = (reg(raw, 16), raw as u16);
    let (up, before) = match bits(raw, 24, 23) {
        1 => (true, false),
        2 => (false, true),
        _ => return Op::Undefined,
    };
    if list == 0 {
        return Op::Undefined;
    }
    Op::Many { load: bit(raw, 20), rn, list, up, before, back: bit(raw, 21) }
}

/// Pairs of words, exclusive accesses, and jumps through a table.
fn dual(raw: u32) -> Op {
    let (rn, rt, rt2, rd) = (reg(raw, 16), reg(raw, 12), reg(raw, 8), reg(raw, 0));
    let load = bit(raw, 20);
    if bit(raw, 24) || bit(raw, 21) {
        let v = (raw & 0xff) as i32 * 4;
        let offset = Offset::Imm(if bit(raw, 23) { v } else { -v });
        let mode = match (bit(raw, 24), bit(raw, 21)) {
            (true, false) => Mode::Offset,
            (true, true) => Mode::Pre,
            _ => Mode::Post,
        };
        return Op::Dual { load, rt, rt2, rn, offset, mode };
    }
    if !bit(raw, 23) {
        let imm = (raw & 0xff) as u16 * 4;
        return if load {
            Op::LoadExclusive { size: 2, rt, rt2: 15, rn, imm }
        } else {
            Op::StoreExclusive { size: 2, rd: rt2, rt, rt2: 15, rn, imm }
        };
    }
    match bits(raw, 7, 4) {
        n @ (0 | 1) if load => Op::Table { half: n == 1, rn, rm: rd },
        n @ (4 | 5 | 7) => {
            let size = [0, 1, 0, 3][n as usize - 4];
            if load {
                Op::LoadExclusive { size, rt, rt2, rn, imm: 0 }
            } else {
                Op::StoreExclusive { size, rd, rt, rt2, rn, imm: 0 }
            }
        }
        _ => Op::Undefined,
    }
}

/// Operations with plain constants, and fields of bits.
fn binary(raw: u32, pc: u32) -> Op {
    let (rn, rd) = (reg(raw, 16), reg(raw, 8));
    let imm12 = (bit(raw, 26) as u32) << 11 | bits(raw, 14, 12) << 8 | raw & 0xff;
    let imm16 = bits(raw, 19, 16) << 12 | imm12;
    let lsb = (bits(raw, 14, 12) << 2 | bits(raw, 7, 6)) as u8;
    let last = (raw & 31) as u8;
    let sum = |op: Alu| Op::Data { op, s: false, rd, rn, b: Operand::Imm(imm12, None) };
    let here = pc.wrapping_add(3) & !3;
    match bits(raw, 24, 20) {
        0 if rn == 15 => Op::Address { rd, v: here.wrapping_add(imm12) },
        10 if rn == 15 => Op::Address { rd, v: here.wrapping_sub(imm12) },
        0 => sum(Alu::Add),
        10 => sum(Alu::Sub),
        4 => Op::Const { rd, v: imm16 },
        12 => Op::MoveTop { rd, imm: imm16 as u16 },
        n @ (16 | 18 | 24 | 26) => {
            let (signed, right) = (n < 24, n & 2 != 0);
            let bits = last + signed as u8;
            if right && lsb == 0 {
                return Op::SaturateHalves { signed, bits, rd, rn };
            }
            Op::Saturate { signed, bits, rd, rn, right, amount: lsb }
        }
        n @ (20 | 28) if lsb + last < 32 => Op::Field { signed: n == 20, rd, rn, lsb, width: last + 1 },
        22 if last >= lsb => Op::Insert { rd, rn, lsb, width: last + 1 - lsb },
        _ => Op::Undefined,
    }
}

/// Jumps, and what is between them.
fn branch(raw: u32, pc: u32) -> (Option<u8>, Op) {
    let s = bit(raw, 26) as u32;
    let (j1, j2) = (bit(raw, 13) as u32, bit(raw, 11) as u32);
    let here = pc.wrapping_add(3);
    if bit(raw, 14) || bit(raw, 12) {
        // Far jumps: both bits are turned when the sign is not set.
        let (i1, i2) = (1 ^ j1 ^ s, 1 ^ j2 ^ s);
        let v = s << 24 | i1 << 23 | i2 << 22 | bits(raw, 25, 16) << 12 | bits(raw, 10, 0) << 1;
        let distance = signed(v, 25) as u32;
        let link = bit(raw, 14).then_some(pc.wrapping_add(4));
        let op = if bit(raw, 12) {
            Op::Branch { to: here.wrapping_add(distance) | 1, link }
        } else if bit(raw, 0) {
            Op::Undefined
        } else {
            // The code there is A32.
            Op::Branch { to: (here & !3).wrapping_add(distance) & !3, link }
        };
        return (None, op);
    }
    let cond = bits(raw, 25, 22) as u8;
    if cond < 14 {
        let v = s << 20 | j2 << 19 | j1 << 18 | bits(raw, 21, 16) << 12 | bits(raw, 10, 0) << 1;
        let to = here.wrapping_add(signed(v, 21) as u32) | 1;
        return (Some(cond), Op::Branch { to, link: None });
    }
    let op = match bits(raw, 26, 20) {
        0x38 | 0x39 => {
            let b = Operand::Reg { rm: reg(raw, 16), shift: Shift::Lsl, amount: 0 };
            Op::WriteFlags { b, parts: bits(raw, 11, 10) as u8 }
        }
        0x3a if raw & 0xff == 1 => Op::Yield,
        0x3a => Op::Nop,
        0x3b => match bits(raw, 7, 4) {
            2 => Op::Clrex,
            4 | 5 => Op::Barrier,
            6 => Op::BarrierCode,
            _ => Op::Undefined,
        },
        0x3e | 0x3f => Op::ReadFlags { rd: reg(raw, 8) },
        _ => Op::Undefined,
    };
    (None, op)
}

fn single(raw: u32) -> Op {
    let (rn, rt) = (reg(raw, 16), reg(raw, 12));
    let (load, sign) = (bit(raw, 20), bit(raw, 24));
    let unit = match (bits(raw, 22, 21), sign) {
        (0, false) => Unit::Byte,
        (1, false) => Unit::Half,
        (2, false) => Unit::Word,
        (0, true) if load => Unit::SignedByte,
        (1, true) if load => Unit::SignedHalf,
        _ => return Op::Undefined,
    };
    let imm12 = bits(raw, 11, 0) as i32;
    let (offset, mode) = if rn == 15 {
        (Offset::Imm(if bit(raw, 23) { imm12 } else { -imm12 }), Mode::Offset)
    } else if bit(raw, 23) {
        (Offset::Imm(imm12), Mode::Offset)
    } else if bit(raw, 11) {
        let v = (raw & 0xff) as i32;
        let mode = match (bit(raw, 10), bit(raw, 8)) {
            (true, false) => Mode::Offset,
            (true, true) => Mode::Pre,
            (false, true) => Mode::Post,
            _ => return Op::Undefined,
        };
        (Offset::Imm(if bit(raw, 9) { v } else { -v }), mode)
    } else if bits(raw, 10, 6) == 0 {
        let amount = bits(raw, 5, 4) as u8;
        (Offset::Reg { rm: reg(raw, 0), shift: Shift::Lsl, amount, minus: false }, Mode::Offset)
    } else {
        return Op::Undefined;
    };
    // A load of less than a word into `r15` is a hint that the data are needed soon.
    if load && rt == 15 && unit != Unit::Word {
        return Op::Nop;
    }
    Op::Mem { load, unit, rt, rn, offset, mode }
}

/// Operations with registers: shifts, extensions, bytes and half words in parallel.
fn register(raw: u32) -> Op {
    let (rn, rd, rm) = (reg(raw, 16), reg(raw, 8), reg(raw, 0));
    let (op1, op2) = (bits(raw, 23, 20), bits(raw, 7, 4));
    if bits(raw, 15, 12) != 15 {
        return Op::Undefined;
    }
    if op1 < 8 && op2 == 0 {
        let shift = [Shift::Lsl, Shift::Lsr, Shift::Asr, Shift::Ror][op1 as usize / 2];
        let b = Operand::ByReg { rm: rn, shift, rs: rm };
        return Op::Data { op: Alu::Mov, s: op1 & 1 != 0, rd, rn: 0, b };
    }
    if op1 < 6 && (8..12).contains(&op2) {
        let (signed, bits) =
            [(true, 16), (false, 16), (true, 0), (false, 0), (true, 8), (false, 8)][op1 as usize];
        return Op::Extend { signed, bits, rd, rn, rm, rotate: (op2 as u8 & 3) * 8 };
    }
    if op1 >= 8 && op2 < 8 {
        let fit = [1, 2, 3, 0, 5, 6, 7, 0][op2 as usize];
        let kind = [4, 0, 1, 8, 7, 3, 2, 8][op1 as usize - 8];
        return match arm::parallel(fit, kind) {
            Some((fit, op)) if kind < 8 => Op::Parallel { fit, op, rd, rn, rm },
            _ => Op::Undefined,
        };
    }
    match (op1, op2) {
        (8, n @ 8..12) => Op::AddSaturate { double: n & 1 != 0, sub: n & 2 != 0, rd, rn: rm, rm: rn },
        (9, 8) => Op::Unary { op: Unary::Rev, rd, rm },
        (9, 9) => Op::Unary { op: Unary::Rev16, rd, rm },
        (9, 10) => Op::Unary { op: Unary::Rbit, rd, rm },
        (9, 11) => Op::Unary { op: Unary::Revsh, rd, rm },
        (10, 8) => Op::Select { rd, rn, rm },
        (11, 8) => Op::Unary { op: Unary::Clz, rd, rm },
        _ => Op::Undefined,
    }
}

fn multiply(raw: u32) -> Op {
    let (rn, ra, rd, rm) = (reg(raw, 16), reg(raw, 12), reg(raw, 8), reg(raw, 0));
    let op2 = bits(raw, 7, 4);
    let (first, second) = (op2 & 1 != 0, op2 & 2 != 0);
    match bits(raw, 22, 20) {
        0 if op2 < 2 => Op::Mul { s: false, sub: first, rd, rn, rm, ra },
        1 if op2 < 4 => {
            let op = if ra == 15 { Half::Mul } else { Half::Add };
            Op::MulHalf { op, rd, ra, rn, rm, n_top: second, m_top: first }
        }
        2 if op2 < 2 => Op::MulDual { rd, ra, rn, rm, cross: first, sub: false, long: false },
        3 if op2 < 2 => {
            let op = if ra == 15 { Half::Wide } else { Half::WideAdd };
            Op::MulHalf { op, rd, ra, rn, rm, n_top: false, m_top: first }
        }
        4 if op2 < 2 => Op::MulDual { rd, ra, rn, rm, cross: first, sub: true, long: false },
        5 if op2 < 2 => Op::MulHigh { rd, ra, rn, rm, sub: false, round: first },
        6 if op2 < 2 => Op::MulHigh { rd, ra, rn, rm, sub: true, round: first },
        7 if op2 == 0 => Op::Differences { rd, rn, rm, ra },
        _ => Op::Undefined,
    }
}

fn multiply_long(raw: u32) -> Op {
    let (rn, lo, hi, rm) = (reg(raw, 16), reg(raw, 12), reg(raw, 8), reg(raw, 0));
    let op2 = bits(raw, 7, 4);
    let mul = |signed: bool, add: bool| Op::MulLong { s: false, signed, add, lo, hi, rn, rm };
    match (bits(raw, 22, 20), op2) {
        (0, 0) => mul(true, false),
        (1, 15) => Op::Div { signed: true, rd: hi, rn, rm },
        (2, 0) => mul(false, false),
        (3, 15) => Op::Div { signed: false, rd: hi, rn, rm },
        (4, 0) => mul(true, true),
        (4, 8..12) => {
            let (n_top, m_top) = (op2 & 2 != 0, op2 & 1 != 0);
            Op::MulHalf { op: Half::AddLong, rd: hi, ra: lo, rn, rm, n_top, m_top }
        }
        (4 | 5, 12 | 13) => {
            let (sub, cross) = (bit(raw, 20), op2 & 1 != 0);
            Op::MulDual { rd: lo, ra: hi, rn, rm, cross, sub, long: true }
        }
        (6, 0) => mul(false, true),
        (6, 6) => Op::MulAddAdd { lo, hi, rn, rm },
        _ => Op::Undefined,
    }
}

/// Instructions of the vector unit and of coprocessors. Except for a few bits, they are those of A32.
fn vector(raw: u32) -> Op {
    match raw >> 24 {
        // Operations of the vector unit: the bit for "without a sign" moves.
        0xef | 0xff => Op::Vector(0xf200_0000 | (bit(raw, 28) as u32) << 24 | raw & 0x00ff_ffff),
        0xf9 if !bit(raw, 20) => Op::Vector(0xf400_0000 | raw & 0x00ff_ffff),
        0xec | 0xed => arm::coprocessor_move(raw),
        0xee => arm::coprocessor(raw),
        _ => Op::Undefined,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(first: u16, second: u16) -> Line {
        decode(first, second, 0x1001, &mut Then::default())
    }

    #[test]
    fn some_instructions() {
        // `movs r0, #5`, `adds r1, r2, #3`, `lsls r0, r1, #0` as a copy
        let b = Operand::Imm(5, None);
        assert_eq!(one(0x2005, 0).op, Op::Data { op: Alu::Mov, s: true, rd: 0, rn: 0, b });
        let b = Operand::Imm(3, None);
        assert_eq!(one(0x1cd1, 0).op, Op::Data { op: Alu::Add, s: true, rd: 1, rn: 2, b });
        // `push {r4, lr}`, `pop {r4, pc}`
        let push = Op::Many { load: false, rn: 13, list: 0x4010, up: false, before: true, back: true };
        assert_eq!(one(0xb510, 0).op, push);
        let pop = Op::Many { load: true, rn: 13, list: 0x8010, up: true, before: false, back: true };
        assert_eq!((one(0xbd10, 0).op, pop.ends_block()), (pop, true));
        // `bl .` and `blx` to A32, `b.w .`
        assert_eq!(one(0xf7ff, 0xfffe).op, Op::Branch { to: 0x1001, link: Some(0x1005) });
        assert_eq!(one(0xf000, 0xe800).op, Op::Branch { to: 0x1004, link: Some(0x1005) });
        assert_eq!(one(0xf7ff, 0xbffe).op, Op::Branch { to: 0x1001, link: None });
        // `cbz r1, +4`, `beq .`
        assert_eq!(one(0xb111, 0).op, Op::BranchZero { rn: 1, nonzero: false, to: 0x1009 });
        assert_eq!((one(0xd0fe, 0).cond, one(0xd0fe, 0).op), (0, Op::Branch { to: 0x1001, link: None }));
        // `ldr.w r0, [r1, #-4]!`, `ldrd r2, r3, [sp, #16]`
        let want =
            Op::Mem { load: true, unit: Unit::Word, rt: 0, rn: 1, offset: Offset::Imm(-4), mode: Mode::Pre };
        assert_eq!(one(0xf851, 0x0d04).op, want);
        let offset = Offset::Imm(16);
        let want = Op::Dual { load: true, rt: 2, rt2: 3, rn: 13, offset, mode: Mode::Offset };
        assert_eq!(one(0xe9dd, 0x2304).op, want);
        // `mov.w r0, #0x00ff00ff`, `cmp.w r1, #0x80000000`
        let b = Operand::Imm(0x00ff_00ff, None);
        assert_eq!(one(0xf04f, 0x10ff).op, Op::Data { op: Alu::Mov, s: false, rd: 0, rn: 15, b });
        let b = Operand::Imm(0x8000_0000, Some(true));
        assert_eq!(one(0xf1b1, 0x4f00).op, Op::Data { op: Alu::Cmp, s: true, rd: 0, rn: 1, b });
        // `udiv r0, r1, r2`, `mrc p15, 0, r3, c13, c0, 3`, `vadd.i32 q0, q1, q2`
        assert_eq!(one(0xfbb1, 0xf0f2).op, Op::Div { signed: false, rd: 0, rn: 1, rm: 2 });
        assert_eq!(one(0xee1d, 0x3f70).op, Op::ReadThread { rt: 3 });
        assert_eq!(one(0xef22, 0x0844).op, Op::Vector(0xf222_0844));
        assert_eq!(
            one(0xf021, 0x0003).op,
            Op::Data { op: Alu::Bic, s: false, rd: 0, rn: 1, b: Operand::Imm(3, None) }
        );
    }

    #[test]
    fn conditions_come_from_the_instruction_before() {
        let mut then = Then::default();
        // `ittee eq`, and then four times `movs r0, #1`.
        assert_eq!(decode(0xbf07, 0, 1, &mut then).op, Op::Nop);
        for want in [0, 0, 1, 1] {
            let l = decode(0x2001, 0, 1, &mut then);
            assert_eq!(l.cond, want);
            assert!(matches!(l.op, Op::Data { s: false, .. }));
        }
        assert_eq!(then, Then(0));
        assert_eq!(decode(0x2001, 0, 1, &mut then).cond, 14);
    }
}
