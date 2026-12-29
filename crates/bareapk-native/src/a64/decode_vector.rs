//! The vector part of the decoder.

use super::decode::{bit, bits, fp_immediate};
use super::inst::*;

/// The signed or the unsigned form.
fn pick<T>(unsigned: bool, a: T, b: T) -> T {
    if unsigned { b } else { a }
}

/// Bit 31 is 0. Bit 28 with bit 30 marks the scalar forms.
pub(super) fn vector(raw: u32, rd: u8, rn: u8, rm: u8) -> Option<Inst> {
    if bit(raw, 31) {
        return None;
    }
    let scalar = bit(raw, 28);
    if scalar && !bit(raw, 30) {
        return None;
    }
    let (q, u, size) = (bit(raw, 30) || scalar, bit(raw, 29), bits(raw, 23, 22) as u8);
    if bit(raw, 24) {
        return if bit(raw, 10) && !bit(raw, 23) {
            shift_immediate(raw, scalar, q, u, rd, rn)
        } else if !bit(raw, 10) {
            indexed(raw, scalar, q, u, size, rd, rn)
        } else {
            None
        };
    }
    if bit(raw, 21) {
        if bit(raw, 10) {
            return three_same(bits(raw, 15, 11), scalar, q, u, size, rd, rn, rm);
        }
        if !bit(raw, 11) {
            return three_wide(bits(raw, 15, 12), scalar, q, u, size, rd, rn, rm);
        }
        let opcode = bits(raw, 16, 12);
        return match bits(raw, 20, 17) {
            0 => two_misc(opcode, scalar, q, u, size, rd, rn),
            8 if scalar => pairwise(opcode, u, size, rd, rn),
            8 => across(opcode, q, u, size, rd, rn),
            _ => None,
        };
    }
    if bit(raw, 15) {
        if !bit(raw, 10) {
            return None;
        }
        // Three registers, additions of later versions of the architecture.
        return match (bits(raw, 14, 11), u) {
            (0, true) if size == 1 || size == 2 => {
                Some(Inst::V3 { op: V3::Sqrdmlah, q, scalar, size, rd, rn, rm })
            }
            (1, true) if size == 1 || size == 2 => {
                Some(Inst::V3 { op: V3::Sqrdmlsh, q, scalar, size, rd, rn, rm })
            }
            (2, _) if size == 2 && !scalar => Some(Inst::Dot { unsigned: u, q, rd, rn, rm }),
            _ => None,
        };
    }
    if u && !bit(raw, 10) && !scalar {
        let at = bits(raw, 14, 11) as u8;
        return (size == 0 && (q || at < 8)).then_some(Inst::Ext { q, rd, rn, rm, at });
    }
    if bit(raw, 10) {
        return copy(raw, scalar, q, u, rd, rn);
    }
    if scalar || u {
        return None;
    }
    if !bit(raw, 11) {
        return (size == 0).then_some(Inst::Table {
            q,
            keep: bit(raw, 12),
            regs: bits(raw, 14, 13) as u8 + 1,
            rd,
            rn,
            rm,
        });
    }
    let op = match bits(raw, 14, 12) {
        1 => Permute::Uzp1,
        2 => Permute::Trn1,
        3 => Permute::Zip1,
        5 => Permute::Uzp2,
        6 => Permute::Trn2,
        7 => Permute::Zip2,
        _ => return None,
    };
    (size != 3 || q).then_some(Inst::Permute { op, q, size, rd, rn, rm })
}

fn copy(raw: u32, scalar: bool, q: bool, u: bool, rd: u8, rn: u8) -> Option<Inst> {
    let (imm5, imm4) = (bits(raw, 20, 16) as u8, bits(raw, 14, 11) as u8);
    if bits(raw, 23, 22) != 0 || imm5 & 15 == 0 {
        return None;
    }
    let size = imm5.trailing_zeros() as u8;
    let lane = imm5 >> (size + 1);
    if scalar {
        return (!u && imm4 == 0).then_some(Inst::Dup { q: true, scalar: true, size, rd, rn, lane });
    }
    if u {
        return q.then_some(Inst::Ins { size, rd, rn, to: lane, from: imm4 >> size });
    }
    match imm4 {
        0 if size < 3 || q => Some(Inst::Dup { q, scalar: false, size, rd, rn, lane }),
        1 if size < 3 || q => Some(Inst::DupGeneral { q, size, rd, rn }),
        3 if q => Some(Inst::InsGeneral { size, rd, rn, lane }),
        5 if size < 2 || (size == 2 && q) => Some(Inst::MovLane { sf: q, signed: true, size, rd, rn, lane }),
        7 if (size == 3) == q => Some(Inst::MovLane { sf: q, signed: false, size, rd, rn, lane }),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn three_same(opcode: u32, scalar: bool, q: bool, u: bool, size: u8, rd: u8, rn: u8, rm: u8) -> Option<Inst> {
    if opcode >= 0b11000 {
        let double = size & 1 != 0;
        let op = match (opcode, u, size & 2 != 0) {
            (0b11000, false, false) => V3Fp::MaxNm,
            (0b11001, false, false) => V3Fp::Mla,
            (0b11010, false, false) => V3Fp::Add,
            (0b11011, false, false) => V3Fp::Mulx,
            (0b11100, false, false) => V3Fp::CmEq,
            (0b11110, false, false) => V3Fp::Max,
            (0b11111, false, false) => V3Fp::Recps,
            (0b11000, false, true) => V3Fp::MinNm,
            (0b11001, false, true) => V3Fp::Mls,
            (0b11010, false, true) => V3Fp::Sub,
            (0b11110, false, true) => V3Fp::Min,
            (0b11111, false, true) => V3Fp::Rsqrts,
            (0b11000, true, false) => V3Fp::MaxNmp,
            (0b11010, true, false) => V3Fp::Addp,
            (0b11011, true, false) => V3Fp::Mul,
            (0b11100, true, false) => V3Fp::CmGe,
            (0b11101, true, false) => V3Fp::AcGe,
            (0b11110, true, false) => V3Fp::Maxp,
            (0b11111, true, false) => V3Fp::Div,
            (0b11000, true, true) => V3Fp::MinNmp,
            (0b11010, true, true) => V3Fp::Abd,
            (0b11100, true, true) => V3Fp::CmGt,
            (0b11101, true, true) => V3Fp::AcGt,
            (0b11110, true, true) => V3Fp::Minp,
            _ => return None,
        };
        use V3Fp::*;
        if scalar && !matches!(op, Mulx | CmEq | Recps | Rsqrts | CmGe | AcGe | Abd | CmGt | AcGt) {
            return None;
        }
        return (q || !double).then_some(Inst::V3Fp { op, q, scalar, double, rd, rn, rm });
    }
    let op = match opcode {
        0 => pick(u, V3::Shadd, V3::Uhadd),
        1 => pick(u, V3::Sqadd, V3::Uqadd),
        2 => pick(u, V3::Srhadd, V3::Urhadd),
        3 => {
            let all = [V3::And, V3::Bic, V3::Orr, V3::Orn, V3::Eor, V3::Bsl, V3::Bit, V3::Bif];
            let op = all[(u as usize) << 2 | size as usize];
            return (!scalar).then_some(Inst::V3 { op, q, scalar, size: 0, rd, rn, rm });
        }
        4 => pick(u, V3::Shsub, V3::Uhsub),
        5 => pick(u, V3::Sqsub, V3::Uqsub),
        6 => pick(u, V3::Cmgt, V3::Cmhi),
        7 => pick(u, V3::Cmge, V3::Cmhs),
        8 => pick(u, V3::Sshl, V3::Ushl),
        9 => pick(u, V3::Sqshl, V3::Uqshl),
        10 => pick(u, V3::Srshl, V3::Urshl),
        11 => pick(u, V3::Sqrshl, V3::Uqrshl),
        12 => pick(u, V3::Smax, V3::Umax),
        13 => pick(u, V3::Smin, V3::Umin),
        14 => pick(u, V3::Sabd, V3::Uabd),
        15 => pick(u, V3::Saba, V3::Uaba),
        16 => pick(u, V3::Add, V3::Sub),
        17 => pick(u, V3::Cmtst, V3::Cmeq),
        18 => pick(u, V3::Mla, V3::Mls),
        19 => pick(u, V3::Mul, V3::Pmul),
        20 => pick(u, V3::Smaxp, V3::Umaxp),
        21 => pick(u, V3::Sminp, V3::Uminp),
        22 => pick(u, V3::Sqdmulh, V3::Sqrdmulh),
        23 if !u => V3::Addp,
        _ => return None,
    };
    use V3::*;
    let ok = match op {
        // These have forms for one lane of any size.
        Sqadd | Uqadd | Sqsub | Uqsub | Sqshl | Uqshl | Sqrshl | Uqrshl => true,
        Cmgt | Cmhi | Cmge | Cmhs | Sshl | Ushl | Srshl | Urshl | Add | Sub | Cmtst | Cmeq => {
            !scalar || size == 3
        }
        Addp => !scalar,
        Sqdmulh | Sqrdmulh => size == 1 || size == 2,
        Pmul => !scalar && size == 0,
        _ => !scalar && size != 3,
    };
    (ok && (q || size != 3)).then_some(Inst::V3 { op, q, scalar, size, rd, rn, rm })
}

#[allow(clippy::too_many_arguments)]
fn three_wide(opcode: u32, scalar: bool, q: bool, u: bool, size: u8, rd: u8, rn: u8, rm: u8) -> Option<Inst> {
    let op = match opcode {
        0 => pick(u, V3Wide::Saddl, V3Wide::Uaddl),
        1 => pick(u, V3Wide::Saddw, V3Wide::Uaddw),
        2 => pick(u, V3Wide::Ssubl, V3Wide::Usubl),
        3 => pick(u, V3Wide::Ssubw, V3Wide::Usubw),
        4 => pick(u, V3Wide::Addhn, V3Wide::Raddhn),
        5 => pick(u, V3Wide::Sabal, V3Wide::Uabal),
        6 => pick(u, V3Wide::Subhn, V3Wide::Rsubhn),
        7 => pick(u, V3Wide::Sabdl, V3Wide::Uabdl),
        8 => pick(u, V3Wide::Smlal, V3Wide::Umlal),
        9 if !u => V3Wide::Sqdmlal,
        10 => pick(u, V3Wide::Smlsl, V3Wide::Umlsl),
        11 if !u => V3Wide::Sqdmlsl,
        12 => pick(u, V3Wide::Smull, V3Wide::Umull),
        13 if !u => V3Wide::Sqdmull,
        14 if !u => V3Wide::Pmull,
        _ => return None,
    };
    let doubling = matches!(op, V3Wide::Sqdmlal | V3Wide::Sqdmlsl | V3Wide::Sqdmull);
    let ok = match op {
        // 64 bits times 64 bits belongs to the AES extension.
        V3Wide::Pmull => !scalar && (size == 0 || size == 3),
        _ if doubling => size == 1 || size == 2,
        _ => !scalar && size != 3,
    };
    ok.then_some(Inst::V3Wide { op, q: q && !scalar, scalar, size, rd, rn, rm })
}

fn two_misc(opcode: u32, scalar: bool, q: bool, u: bool, size: u8, rd: u8, rn: u8) -> Option<Inst> {
    let high = size & 2 != 0;
    let double = size & 1 != 0;
    let fp = match (opcode, u, high) {
        (0b10110, false, false) => Some(V2Fp::Cvtn),
        (0b10110, true, false) if double => Some(V2Fp::Cvtxn),
        (0b10111, false, false) => Some(V2Fp::Cvtl),
        (0b11000, false, false) => Some(V2Fp::Rint(Round::Nearest)),
        (0b11000, true, false) => Some(V2Fp::Rint(Round::Away)),
        (0b11000, false, true) => Some(V2Fp::Rint(Round::Up)),
        (0b11001, false, false) => Some(V2Fp::Rint(Round::Down)),
        (0b11001, true, false) => Some(V2Fp::RintCurrent { exact: true }),
        (0b11001, false, true) => Some(V2Fp::Rint(Round::Zero)),
        (0b11001, true, true) => Some(V2Fp::RintCurrent { exact: false }),
        (0b11010, _, false) => Some(V2Fp::ToInt { round: Round::Nearest, unsigned: u }),
        (0b11010, _, true) => Some(V2Fp::ToInt { round: Round::Up, unsigned: u }),
        (0b11011, _, false) => Some(V2Fp::ToInt { round: Round::Down, unsigned: u }),
        (0b11011, _, true) => Some(V2Fp::ToInt { round: Round::Zero, unsigned: u }),
        (0b11100, _, false) => Some(V2Fp::ToInt { round: Round::Away, unsigned: u }),
        (0b11101, _, false) => Some(V2Fp::FromInt { unsigned: u }),
        (0b11101, false, true) => Some(V2Fp::Recpe),
        (0b11101, true, true) => Some(V2Fp::Rsqrte),
        (0b01100, _, true) => Some(pick(u, V2Fp::CmGt0, V2Fp::CmGe0)),
        (0b01101, _, true) => Some(pick(u, V2Fp::CmEq0, V2Fp::CmLe0)),
        (0b01110, false, true) => Some(V2Fp::CmLt0),
        (0b01111, _, true) => Some(pick(u, V2Fp::Abs, V2Fp::Neg)),
        (0b11111, true, true) => Some(V2Fp::Sqrt),
        (0b11111, false, true) if scalar => Some(V2Fp::Recpx),
        _ => None,
    };
    if let Some(op) = fp {
        let narrow = matches!(op, V2Fp::Cvtn | V2Fp::Cvtl | V2Fp::Cvtxn);
        use V2Fp::*;
        let one = matches!(
            op,
            Cvtxn
                | ToInt { .. }
                | FromInt { .. }
                | CmGt0
                | CmGe0
                | CmEq0
                | CmLe0
                | CmLt0
                | Recpe
                | Rsqrte
                | Recpx
        );
        if (scalar && !one) || (double && !q && !narrow) {
            return None;
        }
        return Some(Inst::V2Fp { op, q: q && !(scalar && narrow), scalar, double, rd, rn });
    }
    let op = match (opcode, u) {
        (0, false) if size < 3 => V2::Rev64,
        (0, true) if size < 2 => V2::Rev32,
        (1, false) if size == 0 => V2::Rev16,
        (2, _) if size < 3 => pick(u, V2::Saddlp, V2::Uaddlp),
        (3, _) => pick(u, V2::Suqadd, V2::Usqadd),
        (4, _) if size < 3 => pick(u, V2::Cls, V2::Clz),
        (5, false) if size == 0 => V2::Cnt,
        (5, true) if size == 0 => V2::Not,
        (5, true) if size == 1 => {
            return (!scalar).then_some(Inst::V2 { op: V2::Rbit, q, scalar, size: 0, rd, rn });
        }
        (6, _) if size < 3 => pick(u, V2::Sadalp, V2::Uadalp),
        (7, _) => pick(u, V2::Sqabs, V2::Sqneg),
        (8, _) => pick(u, V2::Cmgt0, V2::Cmge0),
        (9, _) => pick(u, V2::Cmeq0, V2::Cmle0),
        (10, false) => V2::Cmlt0,
        (11, _) => pick(u, V2::Abs, V2::Neg),
        (18, _) if size < 3 => pick(u, V2::Xtn, V2::Sqxtun),
        (19, true) if size < 3 => V2::Shll,
        (20, _) if size < 3 => pick(u, V2::Sqxtn, V2::Uqxtn),
        (28, _) if size == 2 => pick(u, V2::Urecpe, V2::Ursqrte),
        _ => return None,
    };
    use V2::*;
    let narrows = matches!(op, Xtn | Sqxtun | Sqxtn | Uqxtn | Shll);
    if scalar {
        let ok = match op {
            Suqadd | Usqadd | Sqabs | Sqneg | Sqxtun | Sqxtn | Uqxtn => true,
            Cmgt0 | Cmge0 | Cmeq0 | Cmle0 | Cmlt0 | Abs | Neg => size == 3,
            _ => false,
        };
        return ok.then_some(Inst::V2 { op, q: !narrows, scalar, size, rd, rn });
    }
    (q || size != 3).then_some(Inst::V2 { op, q, scalar, size, rd, rn })
}

fn across(opcode: u32, q: bool, u: bool, size: u8, rd: u8, rn: u8) -> Option<Inst> {
    let op = match (opcode, u) {
        (0b00011, false) => Across::Saddlv,
        (0b00011, true) => Across::Uaddlv,
        (0b01010, false) => Across::Smaxv,
        (0b01010, true) => Across::Umaxv,
        (0b11010, false) => Across::Sminv,
        (0b11010, true) => Across::Uminv,
        (0b11011, false) => Across::Addv,
        // Four single lanes only.
        (0b01100 | 0b01111, true) if q && size & 1 == 0 => {
            let op = match (opcode, size) {
                (0b01100, 0) => Across::FmaxNmv,
                (0b01100, _) => Across::FminNmv,
                (_, 0) => Across::Fmaxv,
                _ => Across::Fminv,
            };
            return Some(Inst::Across { op, q, size: 2, rd, rn });
        }
        _ => return None,
    };
    (size < 2 || (size == 2 && q)).then_some(Inst::Across { op, q, size, rd, rn })
}

fn pairwise(opcode: u32, u: bool, size: u8, rd: u8, rn: u8) -> Option<Inst> {
    if !u {
        return (opcode == 0b11011 && size == 3).then_some(Inst::AddPair { rd, rn });
    }
    let op = match (opcode, size & 2 != 0) {
        (0b01100, false) => V3Fp::MaxNmp,
        (0b01100, true) => V3Fp::MinNmp,
        (0b01101, false) => V3Fp::Addp,
        (0b01111, false) => V3Fp::Maxp,
        (0b01111, true) => V3Fp::Minp,
        _ => return None,
    };
    Some(Inst::FpPair { op, double: size & 1 != 0, rd, rn })
}

fn indexed(raw: u32, scalar: bool, q: bool, u: bool, size: u8, rd: u8, rn: u8) -> Option<Inst> {
    let (l, m, h) = (bits(raw, 21, 21) as u8, bits(raw, 20, 20) as u8, bits(raw, 11, 11) as u8);
    let low = bits(raw, 19, 16) as u8;
    let opcode = bits(raw, 15, 12);
    let op = match (opcode, u) {
        (0, true) => VIndexed::Same(V3::Mla),
        (4, true) => VIndexed::Same(V3::Mls),
        (8, false) => VIndexed::Same(V3::Mul),
        (2, _) => VIndexed::Wide(pick(u, V3Wide::Smlal, V3Wide::Umlal)),
        (3, false) => VIndexed::Wide(V3Wide::Sqdmlal),
        (6, _) => VIndexed::Wide(pick(u, V3Wide::Smlsl, V3Wide::Umlsl)),
        (7, false) => VIndexed::Wide(V3Wide::Sqdmlsl),
        (10, _) => VIndexed::Wide(pick(u, V3Wide::Smull, V3Wide::Umull)),
        (11, false) => VIndexed::Wide(V3Wide::Sqdmull),
        (12, false) => VIndexed::Same(V3::Sqdmulh),
        (13, _) => VIndexed::Same(pick(u, V3::Sqrdmulh, V3::Sqrdmlah)),
        (15, true) => VIndexed::Same(V3::Sqrdmlsh),
        (14, _) => VIndexed::Dot { unsigned: u },
        (1, false) => VIndexed::Fp(V3Fp::Mla),
        (5, false) => VIndexed::Fp(V3Fp::Mls),
        (9, _) => VIndexed::Fp(pick(u, V3Fp::Mul, V3Fp::Mulx)),
        _ => return None,
    };
    let (rm, lane) = match (&op, size) {
        (VIndexed::Fp(_), 2) => (m << 4 | low, h << 1 | l),
        (VIndexed::Fp(_), 3) if l == 0 && q => (m << 4 | low, h),
        (VIndexed::Fp(_), _) => return None,
        (_, 1) if !matches!(op, VIndexed::Dot { .. }) => (low, h << 2 | l << 1 | m),
        (_, 2) => (m << 4 | low, h << 1 | l),
        _ => return None,
    };
    if scalar {
        let ok = match op {
            VIndexed::Fp(_) => true,
            VIndexed::Wide(w) => matches!(w, V3Wide::Sqdmlal | V3Wide::Sqdmlsl | V3Wide::Sqdmull),
            VIndexed::Same(s) => matches!(s, V3::Sqdmulh | V3::Sqrdmulh | V3::Sqrdmlah | V3::Sqrdmlsh),
            VIndexed::Dot { .. } => false,
        };
        if !ok {
            return None;
        }
    }
    let q = q && !(scalar && matches!(op, VIndexed::Wide(_)));
    Some(Inst::VIndexed { op, q, scalar, size, rd, rn, rm, lane })
}

/// The constant of `MOVI` and its relatives, for `cmode` and `op`.
fn vector_immediate(cmode: u32, op: bool, imm8: u64) -> u64 {
    let twice = |n: u64| n | n << 32;
    let four = |n: u64| twice(n | n << 16);
    match cmode >> 1 {
        0..=3 => twice(imm8 << (8 * (cmode >> 1))),
        4 | 5 => four(imm8 << (8 * (cmode >> 1 & 1))),
        6 => twice(if cmode & 1 == 0 { imm8 << 8 | 0xff } else { imm8 << 16 | 0xffff }),
        _ if cmode & 1 == 0 && !op => four(imm8 | imm8 << 8),
        _ if cmode & 1 == 0 => (0..8).map(|i| if imm8 >> i & 1 != 0 { 0xff << (8 * i) } else { 0 }).sum(),
        _ if !op => twice(fp_immediate(imm8 as u32, 0)),
        _ => fp_immediate(imm8 as u32, 1),
    }
}

fn shift_immediate(raw: u32, scalar: bool, q: bool, u: bool, rd: u8, rn: u8) -> Option<Inst> {
    let (immh, immb, opcode) = (bits(raw, 22, 19), bits(raw, 18, 16), bits(raw, 15, 11));
    if immh == 0 {
        if scalar || bit(raw, 11) {
            return None;
        }
        let cmode = bits(raw, 15, 12);
        let imm8 = (immb << 5 | bits(raw, 9, 5)) as u64;
        if cmode == 15 && u && !q {
            return None;
        }
        let imm = vector_immediate(cmode, u, imm8);
        let or_form = cmode < 12 && cmode & 1 != 0;
        let op = match (or_form, u) {
            (true, false) => VImmediate::Orr,
            (true, true) => VImmediate::Bic,
            _ => VImmediate::Mov,
        };
        // `MVNI` is a move of the inverted constant. For the last two values of `cmode`, `op` selects another constant.
        let imm = if op == VImmediate::Mov && u && cmode < 14 { !imm } else { imm };
        return Some(Inst::VImm { op, q, rd, imm });
    }
    let size = 31 - immh.leading_zeros();
    let both = immh << 3 | immb;
    let width = 8 << size;
    let (right, left) = ((2 * width - both) as u8, (both - width) as u8);
    let size = size as u8;
    let (op, amount) = match (opcode, u) {
        (0b00000, _) => (pick(u, VShift::Sshr, VShift::Ushr), right),
        (0b00010, _) => (pick(u, VShift::Ssra, VShift::Usra), right),
        (0b00100, _) => (pick(u, VShift::Srshr, VShift::Urshr), right),
        (0b00110, _) => (pick(u, VShift::Srsra, VShift::Ursra), right),
        (0b01000, true) => (VShift::Sri, right),
        (0b01010, _) => (pick(u, VShift::Shl, VShift::Sli), left),
        (0b01100, true) => (VShift::Sqshlu, left),
        (0b01110, _) => (pick(u, VShift::Sqshl, VShift::Uqshl), left),
        (0b10000, _) => (pick(u, VShift::Shrn, VShift::Sqshrun), right),
        (0b10001, _) => (pick(u, VShift::Rshrn, VShift::Sqrshrun), right),
        (0b10010, _) => (pick(u, VShift::Sqshrn, VShift::Uqshrn), right),
        (0b10011, _) => (pick(u, VShift::Sqrshrn, VShift::Uqrshrn), right),
        (0b10100, _) => (pick(u, VShift::Sshll, VShift::Ushll), left),
        (0b11100, _) if size >= 2 => (pick(u, VShift::Scvtf, VShift::Ucvtf), right),
        (0b11111, _) if size >= 2 => (pick(u, VShift::Fcvtzs, VShift::Fcvtzu), right),
        _ => return None,
    };
    use VShift::*;
    let narrow = matches!(op, Shrn | Rshrn | Sqshrn | Uqshrn | Sqrshrn | Uqrshrn | Sqshrun | Sqrshrun);
    let wide = matches!(op, Sshll | Ushll);
    if (narrow || wide) && size == 3 {
        return None;
    }
    if scalar {
        let ok = match op {
            Sqshlu | Sqshl | Uqshl | Sqshrn | Uqshrn | Sqrshrn | Uqrshrn | Sqshrun | Sqrshrun => true,
            Scvtf | Ucvtf | Fcvtzs | Fcvtzu => true,
            Shrn | Rshrn | Sshll | Ushll => false,
            _ => size == 3,
        };
        return ok.then_some(Inst::VShift { op, q: !narrow, scalar, size, rd, rn, amount });
    }
    (q || size != 3).then_some(Inst::VShift { op, q, scalar, size, rd, rn, amount })
}
