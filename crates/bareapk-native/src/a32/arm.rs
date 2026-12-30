//! From the 32 bits of an A32 instruction to an [`Op`].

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

const fn signed(raw: u32, count: u32) -> i32 {
    (raw << (32 - count)) as i32 >> (32 - count)
}

/// A constant of 8 bits, turned by an even number.
pub fn turned(raw: u32) -> Operand {
    let (v, by) = (raw & 0xff, 2 * bits(raw, 11, 8));
    let v = v.rotate_right(by);
    Operand::Imm(v, (by != 0).then_some(v >> 31 != 0))
}

/// The second operand with a constant shift, whose number and kind are apart. Zero stands for 32, or for the shift through
/// the carry.
pub fn shifted(rm: u8, kind: u32, amount: u32) -> Operand {
    let amount = amount as u8;
    match (kind & 3, amount) {
        (0, n) => Operand::Reg { rm, shift: Shift::Lsl, amount: n },
        (1, n) => Operand::Reg { rm, shift: Shift::Lsr, amount: if n == 0 { 32 } else { n } },
        (2, n) => Operand::Reg { rm, shift: Shift::Asr, amount: if n == 0 { 32 } else { n } },
        (_, 0) => Operand::Rrx(rm),
        (_, n) => Operand::Reg { rm, shift: Shift::Ror, amount: n },
    }
}

const fn kind(n: u32) -> Shift {
    match n & 3 {
        0 => Shift::Lsl,
        1 => Shift::Lsr,
        2 => Shift::Asr,
        _ => Shift::Ror,
    }
}

const fn mode(raw: u32) -> Mode {
    match (bit(raw, 24), bit(raw, 21)) {
        (true, false) => Mode::Offset,
        (true, true) => Mode::Pre,
        _ => Mode::Post,
    }
}

/// The instruction at `pc`.
pub fn decode(raw: u32, pc: u32) -> Line {
    let cond = (raw >> 28) as u8;
    let line = |cond: u8, op: Op| Line { pc, len: 4, cond, then: (0, 0), op };
    if cond == 15 {
        return line(14, always(raw, pc));
    }
    let op = match bits(raw, 27, 25) {
        0 | 1 => data(raw, pc),
        2 => single(raw),
        3 if !bit(raw, 4) => single(raw),
        3 => media(raw),
        4 => many(raw),
        5 => {
            let to = pc.wrapping_add(8).wrapping_add((signed(raw, 24) << 2) as u32);
            Op::Branch { to, link: bit(raw, 24).then_some(pc.wrapping_add(4)) }
        }
        6 => coprocessor_move(raw),
        _ if bit(raw, 24) => Op::Service,
        _ => coprocessor(raw),
    };
    line(cond, op)
}

/// Instructions without a condition.
fn always(raw: u32, pc: u32) -> Op {
    if bits(raw, 27, 25) == 1 || bits(raw, 27, 24) == 4 && !bit(raw, 20) {
        return Op::Vector(raw);
    }
    if bits(raw, 27, 25) == 5 {
        let to = pc.wrapping_add(8).wrapping_add((signed(raw, 24) << 2) as u32);
        let to = to.wrapping_add((bit(raw, 24) as u32) << 1) | 1;
        return Op::Branch { to, link: Some(pc.wrapping_add(4)) };
    }
    match (bits(raw, 27, 20), bits(raw, 7, 4)) {
        // Hints that data are needed soon.
        (0x41 | 0x45 | 0x49 | 0x4d | 0x51 | 0x55 | 0x59 | 0x5d | 0x61 | 0x65 | 0x69 | 0x6d, _) => Op::Nop,
        (0x71 | 0x75 | 0x79 | 0x7d, _) => Op::Nop,
        (0x57, 1) => Op::Clrex,
        (0x57, 4 | 5) => Op::Barrier,
        (0x57, 6) => Op::BarrierCode,
        _ => Op::Undefined,
    }
}

fn data(raw: u32, pc: u32) -> Op {
    let (rd, rn, rm) = (reg(raw, 12), reg(raw, 16), reg(raw, 0));
    let imm = bit(raw, 25);
    if !imm && bit(raw, 4) && bit(raw, 7) {
        return if bits(raw, 6, 5) == 0 && !bit(raw, 24) {
            product(raw)
        } else if bits(raw, 6, 5) == 0 {
            exclusive(raw)
        } else {
            extra(raw)
        };
    }
    let (code, s) = (bits(raw, 24, 21), bit(raw, 20));
    if (8..12).contains(&code) && !s {
        return if imm { hints(raw) } else { various(raw, pc) };
    }
    let b = if imm {
        turned(raw)
    } else if bit(raw, 4) {
        Operand::ByReg { rm, shift: kind(raw >> 5), rs: reg(raw, 8) }
    } else {
        shifted(rm, raw >> 5, bits(raw, 11, 7))
    };
    let op = Alu::ALL[code as usize];
    Op::Data { op, s: s || op.is_compare(), rd, rn, b }
}

/// `MOVW`, `MOVT`, `MSR` with a constant, and hints.
fn hints(raw: u32) -> Op {
    let (rd, imm) = (reg(raw, 12), bits(raw, 19, 16) << 12 | bits(raw, 11, 0));
    match bits(raw, 22, 21) {
        0 => Op::Const { rd, v: imm },
        2 => Op::MoveTop { rd, imm: imm as u16 },
        1 if bits(raw, 19, 16) == 0 => match raw & 0xff {
            1 => Op::Yield,
            _ => Op::Nop,
        },
        1 => Op::WriteFlags { b: turned(raw), parts: bits(raw, 19, 18) as u8 },
        _ => Op::Undefined,
    }
}

fn various(raw: u32, pc: u32) -> Op {
    let (rd, rn, rm, rs) = (reg(raw, 12), reg(raw, 16), reg(raw, 0), reg(raw, 8));
    let code = bits(raw, 22, 21);
    if bit(raw, 7) {
        // Products of half words.
        let (n_top, m_top) = (bit(raw, 5), bit(raw, 6));
        let op = match code {
            0 => Half::Add,
            1 if n_top => Half::Wide,
            1 => Half::WideAdd,
            2 => Half::AddLong,
            _ => Half::Mul,
        };
        // Here the result is in the place that `rn` has elsewhere.
        return Op::MulHalf { op, rd: rn, ra: rd, rn: rm, rm: rs, n_top: n_top && code != 1, m_top };
    }
    match (bits(raw, 6, 4), code) {
        (0, 0) => Op::ReadFlags { rd },
        (0, 1) => Op::WriteFlags {
            b: Operand::Reg { rm, shift: Shift::Lsl, amount: 0 },
            parts: bits(raw, 19, 18) as u8,
        },
        (1 | 2, 1) => Op::BranchReg { rm, link: None },
        (1, 3) => Op::Unary { op: Unary::Clz, rd, rm },
        (3, 1) => Op::BranchReg { rm, link: Some(pc.wrapping_add(4)) },
        (5, _) => Op::AddSaturate { sub: code & 1 != 0, double: code & 2 != 0, rd, rn: rm, rm: rn },
        (7, 1) => Op::Breakpoint,
        _ => Op::Undefined,
    }
}

fn product(raw: u32) -> Op {
    let (rd, ra, rm, rn) = (reg(raw, 16), reg(raw, 12), reg(raw, 8), reg(raw, 0));
    let s = bit(raw, 20);
    match bits(raw, 23, 21) {
        0 => Op::Mul { s, sub: false, rd, rn, rm, ra: 15 },
        1 => Op::Mul { s, sub: false, rd, rn, rm, ra },
        2 if !s => Op::MulAddAdd { lo: ra, hi: rd, rn, rm },
        3 if !s => Op::Mul { s, sub: true, rd, rn, rm, ra },
        n @ 4.. => Op::MulLong { s, signed: n & 2 != 0, add: n & 1 != 0, lo: ra, hi: rd, rn, rm },
        _ => Op::Undefined,
    }
}

fn exclusive(raw: u32) -> Op {
    let (rn, rd, rt) = (reg(raw, 16), reg(raw, 12), reg(raw, 0));
    if !bit(raw, 23) {
        return Op::Swap { byte: bit(raw, 22), rt: rd, rt2: rt, rn };
    }
    // The forms with an order between accesses belong to newer processors.
    if bits(raw, 9, 8) != 3 {
        return Op::Undefined;
    }
    let size = [2, 3, 0, 1][bits(raw, 22, 21) as usize];
    if bit(raw, 20) {
        Op::LoadExclusive { size, rt: rd, rt2: (rd + 1) & 15, rn, imm: 0 }
    } else {
        Op::StoreExclusive { size, rd, rt, rt2: (rt + 1) & 15, rn, imm: 0 }
    }
}

/// Half words, bytes with a sign, and pairs of words.
fn extra(raw: u32) -> Op {
    let (rn, rt, up) = (reg(raw, 16), reg(raw, 12), bit(raw, 23));
    let offset = if bit(raw, 22) {
        let v = (bits(raw, 11, 8) << 4 | bits(raw, 3, 0)) as i32;
        Offset::Imm(if up { v } else { -v })
    } else {
        Offset::Reg { rm: reg(raw, 0), shift: Shift::Lsl, amount: 0, minus: !up }
    };
    let mode = mode(raw);
    match (bit(raw, 20), bits(raw, 6, 5)) {
        (false, 1) => Op::Mem { load: false, unit: Unit::Half, rt, rn, offset, mode },
        (false, n) => Op::Dual { load: n == 2, rt, rt2: (rt + 1) & 15, rn, offset, mode },
        (true, 1) => Op::Mem { load: true, unit: Unit::Half, rt, rn, offset, mode },
        (true, 2) => Op::Mem { load: true, unit: Unit::SignedByte, rt, rn, offset, mode },
        (true, _) => Op::Mem { load: true, unit: Unit::SignedHalf, rt, rn, offset, mode },
    }
}

/// Words and bytes.
fn single(raw: u32) -> Op {
    let (rn, rt, up) = (reg(raw, 16), reg(raw, 12), bit(raw, 23));
    let offset = if bit(raw, 25) {
        match shifted(reg(raw, 0), raw >> 5, bits(raw, 11, 7)) {
            Operand::Reg { rm, shift, amount } => Offset::Reg { rm, shift, amount, minus: !up },
            // An index that is turned through the carry. No compiler makes it.
            _ => return Op::Undefined,
        }
    } else {
        let v = bits(raw, 11, 0) as i32;
        Offset::Imm(if up { v } else { -v })
    };
    let unit = if bit(raw, 22) { Unit::Byte } else { Unit::Word };
    Op::Mem { load: bit(raw, 20), unit, rt, rn, offset, mode: mode(raw) }
}

fn media(raw: u32) -> Op {
    // The word that Linux has for a breakpoint.
    if raw & 0x0fff_ffff == 0x07f0_01f0 {
        return Op::Breakpoint;
    }
    let (rn, rd, rm) = (reg(raw, 16), reg(raw, 12), reg(raw, 0));
    let (op1, op2) = (bits(raw, 24, 20), bits(raw, 7, 5));
    match op1 {
        0..8 => parallel(op1, op2).map_or(Op::Undefined, |(fit, op)| Op::Parallel { fit, op, rd, rn, rm }),
        8 if op2 & 1 == 0 => {
            // The operand is shifted to the left, or by a sign to the right, where 0 is 32.
            let (n, top) = (bits(raw, 11, 7) as u8, bit(raw, 6));
            Op::Pack { rd, rn, rm, amount: if top && n == 0 { 32 } else { n }, top }
        }
        8 if op2 == 5 => Op::Select { rd, rn, rm },
        10 | 11 | 14 | 15 if op2 & 1 == 0 => {
            let (n, right, signed) = (bits(raw, 11, 7) as u8, bit(raw, 6), op1 < 12);
            let bits = bits(raw, 20, 16) as u8 + signed as u8;
            Op::Saturate { signed, bits, rd, rn: rm, right, amount: if right && n == 0 { 32 } else { n } }
        }
        10 | 14 if op2 == 1 => {
            let signed = op1 == 10;
            Op::SaturateHalves { signed, bits: rn + signed as u8, rd, rn: rm }
        }
        8..16 if op2 == 3 => {
            let bits = [0, 255, 8, 16][op1 as usize & 3];
            if bits == 255 {
                return Op::Undefined;
            }
            Op::Extend { signed: op1 < 12, bits, rd, rn, rm, rotate: 8 * bits_of(raw, 11, 10) }
        }
        11 if op2 == 1 => Op::Unary { op: Unary::Rev, rd, rm },
        11 if op2 == 5 => Op::Unary { op: Unary::Rev16, rd, rm },
        15 if op2 == 1 => Op::Unary { op: Unary::Rbit, rd, rm },
        15 if op2 == 5 => Op::Unary { op: Unary::Revsh, rd, rm },
        16.. => multiply(raw, op1, op2),
        _ => Op::Undefined,
    }
}

const fn bits_of(raw: u32, hi: u32, lo: u32) -> u8 {
    bits(raw, hi, lo) as u8
}

/// The parts of an operation on bytes or half words. Both instruction sets have the same numbers for them.
pub fn parallel(fit: u32, op: u32) -> Option<(Fit, Parallel)> {
    let fit = match fit & 7 {
        1 => Fit::Signed,
        2 => Fit::Saturate,
        3 => Fit::Halve,
        5 => Fit::Unsigned,
        6 => Fit::SaturateUnsigned,
        7 => Fit::HalveUnsigned,
        _ => return None,
    };
    let op = match op & 7 {
        0 => Parallel::Add16,
        1 => Parallel::AddSub,
        2 => Parallel::SubAdd,
        3 => Parallel::Sub16,
        4 => Parallel::Add8,
        7 => Parallel::Sub8,
        _ => return None,
    };
    Some((fit, op))
}

/// Products of half words in pairs, upper halves of products, divisions, and fields of bits.
fn multiply(raw: u32, op1: u32, op2: u32) -> Op {
    let (rd, ra, rm, rn) = (reg(raw, 16), reg(raw, 12), reg(raw, 8), reg(raw, 0));
    let (cross, sub) = (op2 & 1 != 0, op2 & 2 != 0);
    match (op1, op2) {
        (16, 0..4) => Op::MulDual { rd, ra, rn, rm, cross, sub, long: false },
        (17, 0) => Op::Div { signed: true, rd, rn, rm },
        (19, 0) => Op::Div { signed: false, rd, rn, rm },
        (20, 0..4) => Op::MulDual { rd: ra, ra: rd, rn, rm, cross, sub, long: true },
        (21, 0 | 1) => Op::MulHigh { rd, ra, rn, rm, sub: false, round: cross },
        (21, 6 | 7) => Op::MulHigh { rd, ra, rn, rm, sub: true, round: cross },
        (24, 0) => Op::Differences { rd, rn, rm, ra },
        (26 | 27 | 30 | 31, _) if op2 & 3 == 2 => {
            let (lsb, width) = (bits(raw, 11, 7) as u8, bits(raw, 20, 16) as u8 + 1);
            if lsb + width > 32 {
                return Op::Undefined;
            }
            Op::Field { signed: op1 < 28, rd: ra, rn, lsb, width }
        }
        (28 | 29, _) if op2 & 3 == 0 => {
            let (lsb, msb) = (bits(raw, 11, 7) as u8, bits(raw, 20, 16) as u8);
            if msb < lsb {
                return Op::Undefined;
            }
            Op::Insert { rd: ra, rn, lsb, width: msb + 1 - lsb }
        }
        _ => Op::Undefined,
    }
}

fn many(raw: u32) -> Op {
    let (rn, list) = (reg(raw, 16), raw as u16);
    if bit(raw, 22) || list == 0 {
        return Op::Undefined;
    }
    Op::Many { load: bit(raw, 20), rn, list, up: bit(raw, 23), before: bit(raw, 24), back: bit(raw, 21) }
}

/// Loads and stores of the vector unit, and moves of two registers.
pub fn coprocessor_move(raw: u32) -> Op {
    if bits(raw, 11, 9) == 5 {
        return Op::Vector(raw);
    }
    // `MRRC p15, 1, rt, rt2, c14`: the counter of the system timer.
    if raw & 0x0ff0_0fff == 0x0c50_0f1e {
        return Op::ReadCounter { rt: reg(raw, 12), rt2: reg(raw, 16) };
    }
    Op::Undefined
}

pub fn coprocessor(raw: u32) -> Op {
    if bits(raw, 11, 9) == 5 {
        return Op::Vector(raw);
    }
    match raw & 0x0fff_0fff {
        // The thread register that programs may read.
        0x0e1d_0f70 => Op::ReadThread { rt: reg(raw, 12) },
        // Barriers of the processors before this one.
        0x0e07_0fba | 0x0e07_0f9a => Op::Barrier,
        0x0e07_0f95 => Op::BarrierCode,
        _ => Op::Undefined,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(raw: u32) -> Op {
        decode(raw, 0x1000).op
    }

    #[test]
    fn some_instructions() {
        // `adds r1, r2, r3, lsl #4`
        let b = Operand::Reg { rm: 3, shift: Shift::Lsl, amount: 4 };
        assert_eq!(op(0xe092_1203), Op::Data { op: Alu::Add, s: true, rd: 1, rn: 2, b });
        // `bl #-8`: to itself.
        assert_eq!(op(0xebff_fffe), Op::Branch { to: 0x1000, link: Some(0x1004) });
        // `blx #0`
        assert_eq!(op(0xfa00_0000), Op::Branch { to: 0x1009, link: Some(0x1004) });
        // `push {r4, lr}`
        let push = Op::Many { load: false, rn: 13, list: 0x4010, up: false, before: true, back: true };
        assert_eq!(op(0xe92d_4010), push);
        // `ldrd r2, r3, [r1, #8]`
        let offset = Offset::Imm(8);
        let want = Op::Dual { load: true, rt: 2, rt2: 3, rn: 1, offset, mode: Mode::Offset };
        assert_eq!(op(0xe1c1_20d8), want);
        // `ldrex r0, [r1]`, `strex r2, r0, [r1]`
        assert_eq!(op(0xe191_0f9f), Op::LoadExclusive { size: 2, rt: 0, rt2: 1, rn: 1, imm: 0 });
        assert_eq!(op(0xe181_2f90), Op::StoreExclusive { size: 2, rd: 2, rt: 0, rt2: 1, rn: 1, imm: 0 });
        // `ubfx r0, r1, #4, #8`, `bfi r0, r1, #8, #4`
        assert_eq!(op(0xe7e7_0251), Op::Field { signed: false, rd: 0, rn: 1, lsb: 4, width: 8 });
        assert_eq!(op(0xe7cb_0411), Op::Insert { rd: 0, rn: 1, lsb: 8, width: 4 });
        // `uxtab r0, r1, r2, ror #8`, `mrc p15, 0, r3, c13, c0, 3`, `dmb ish`
        let want = Op::Extend { signed: false, bits: 8, rd: 0, rn: 1, rm: 2, rotate: 8 };
        assert_eq!(op(0xe6e1_0472), want);
        assert_eq!((op(0xee1d_3f70), op(0xf57f_f05b)), (Op::ReadThread { rt: 3 }, Op::Barrier));
        // `smlabt r0, r1, r2, r3`
        let want = Op::MulHalf { op: Half::Add, rd: 0, ra: 3, rn: 1, rm: 2, n_top: false, m_top: true };
        assert_eq!(op(0xe100_32c1), want);
    }
}
