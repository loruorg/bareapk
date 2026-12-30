//! What instructions read and write, with the kind of each value.

use bareapk_dex::{Dex, Insn};

use crate::Refused;

/// The kinds of values. DEX registers do not have one, but each instruction needs its operands in registers of the right kind.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
pub enum Bank {
    /// 32 bits: `int` and the smaller types, and references.
    Int = 0,
    Float = 1,
    /// 64 bits in two registers.
    Long = 2,
    Double = 3,
}
use Bank::*;

impl Bank {
    pub const ALL: [Bank; 4] = [Int, Float, Long, Double];

    pub fn of(letter: u8) -> Bank {
        match letter {
            b'F' => Float,
            b'J' => Long,
            b'D' => Double,
            _ => Int,
        }
    }

    pub fn is_wide(self) -> bool {
        matches!(self, Long | Double)
    }

    /// The other kind with the same number of bits.
    pub fn other(self) -> Bank {
        match self {
            Int => Float,
            Float => Int,
            Long => Double,
            Double => Long,
        }
    }

    pub fn bit(self) -> u8 {
        1 << self as u8
    }
}

/// An operand whose bits count, and whose kind the instruction does not tell.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Is(Bank),
    /// 32 or 64 bits of either kind.
    Any { wide: bool },
}

impl Kind {
    pub fn is_wide(self) -> bool {
        match self {
            Kind::Is(b) => b.is_wide(),
            Kind::Any { wide } => wide,
        }
    }
}

#[derive(Default)]
pub struct Operands {
    pub reads: Vec<(u16, Kind)>,
    pub writes: Option<(u16, Kind)>,
    /// The result has the kind that its readers want, and the operand gets the same.
    pub is_move: bool,
}

/// The letters of the arguments of a call with their registers, and of the result.
pub struct Signature {
    pub args: Vec<(u16, u8)>,
    pub result: u8,
}

fn damaged<E>(_: E) -> Refused {
    Refused::Damaged
}

/// The types of a call, from the names in the DEX file.
pub fn signature(dex: &Dex, insn: &Insn) -> Result<Signature, Refused> {
    let (proto, object) = match insn.code {
        0xfa | 0xfb => (insn.proto, true),
        0xfc | 0xfd => (dex.call_site_proto(insn.index).map_err(damaged)?, false),
        code => (dex.method(insn.index).map_err(damaged)?.proto, !matches!(code, 0x71 | 0x77)),
    };
    let shorty = dex.proto(proto).and_then(|p| dex.string(p.shorty)).map_err(damaged)?.as_bytes();
    let (result, params) = shorty.split_first().ok_or(Refused::Damaged)?;
    let registers: Vec<u16> = insn.args().collect();
    let mut at = 0;
    let mut args = Vec::with_capacity(params.len() + 1);
    for letter in object.then_some(&b'L').into_iter().chain(params) {
        args.push((*registers.get(at).ok_or(Refused::Damaged)?, *letter));
        at += 1 + usize::from(Bank::of(*letter).is_wide());
    }
    if at != registers.len() {
        return Err(Refused::Damaged);
    }
    Ok(Signature { args, result: *result })
}

fn field_letter(dex: &Dex, index: u32) -> Result<u8, Refused> {
    let ty = dex.field(index).map_err(damaged)?.ty;
    dex.type_name(ty).map_err(damaged)?.as_bytes().first().copied().ok_or(Refused::Damaged)
}

/// The kinds of the operands of an instruction. `call` is the last call before it, for `move-result`, and `result` is
/// the return type of the method.
pub fn operands(dex: &Dex, i: &Insn, call: Option<&Insn>, result: u8) -> Result<Operands, Refused> {
    let any = |wide| Kind::Any { wide };
    let (a, b, c) = (i.a, i.b, i.c);
    let made = |writes: Option<Bank>, reads: &[(u16, Bank)]| Operands {
        reads: reads.iter().map(|(r, b)| (*r, Kind::Is(*b))).collect(),
        writes: writes.map(|w| (a, Kind::Is(w))),
        is_move: false,
    };
    // For `x = x op y`.
    let twice = |to: Bank, from: Bank| made(Some(to), &[(a, to), (b, from)]);
    let three = |to: Bank, left: Bank, right: Bank| made(Some(to), &[(b, left), (c, right)]);
    Ok(match i.code {
        0x01..=0x06 => {
            let kind = any(matches!(i.code, 0x04..=0x06));
            Operands { reads: vec![(b, kind)], writes: Some((a, kind)), is_move: true }
        }
        0x07..=0x09 => made(Some(Int), &[(b, Int)]),
        0x0a | 0x0b => {
            let call = call.ok_or(Refused::Damaged)?;
            let bank = Bank::of(signature(dex, call)?.result);
            if bank.is_wide() != (i.code == 0x0b) {
                return Err(Refused::Damaged);
            }
            made(Some(bank), &[])
        }
        0x0c | 0x0d => made(Some(Int), &[]),
        0x0f..=0x11 => {
            if Bank::of(result).is_wide() != (i.code == 0x10) {
                return Err(Refused::Damaged);
            }
            made(None, &[(a, Bank::of(result))])
        }
        0x12..=0x15 => Operands { writes: Some((a, any(false))), ..Operands::default() },
        0x16..=0x19 => Operands { writes: Some((a, any(true))), ..Operands::default() },
        0x1a..=0x1c | 0x22 | 0xfe | 0xff => made(Some(Int), &[]),
        0x1d | 0x1e | 0x1f | 0x26 | 0x27 | 0x2b | 0x2c | 0x38..=0x3d => made(None, &[(a, Int)]),
        0x20 | 0x21 | 0x23 => made(Some(Int), &[(b, Int)]),
        0x24 | 0x25 => {
            let name = dex.type_name(i.index).map_err(damaged)?.as_bytes();
            let bank = Bank::of(name.get(1).copied().unwrap_or(b'I'));
            made(None, &i.args().map(|r| (r, bank)).collect::<Vec<_>>())
        }
        0x2d | 0x2e => three(Int, Float, Float),
        0x2f | 0x30 => three(Int, Double, Double),
        0x31 => three(Int, Long, Long),
        0x32..=0x37 => made(None, &[(a, Int), (b, Int)]),
        0x44 | 0x45 => Operands { writes: Some((a, any(i.code == 0x45))), ..three(Int, Int, Int) },
        0x46..=0x4a => three(Int, Int, Int),
        0x4b | 0x4c => {
            let mut o = made(None, &[(b, Int), (c, Int)]);
            o.reads.push((a, any(i.code == 0x4c)));
            o
        }
        0x4d..=0x51 => made(None, &[(b, Int), (c, Int), (a, Int)]),
        0x52..=0x58 => made(Some(access_bank(dex, i, 0x52)?), &[(b, Int)]),
        0x59..=0x5f => made(None, &[(b, Int), (a, access_bank(dex, i, 0x59)?)]),
        0x60..=0x66 => made(Some(access_bank(dex, i, 0x60)?), &[]),
        0x67..=0x6d => made(None, &[(a, access_bank(dex, i, 0x67)?)]),
        0x6e..=0x72 | 0x74..=0x78 | 0xfa..=0xfd => {
            let s = signature(dex, i)?;
            made(None, &s.args.iter().map(|(r, l)| (*r, Bank::of(*l))).collect::<Vec<_>>())
        }
        0x7b | 0x7c | 0x8d..=0x8f => made(Some(Int), &[(b, Int)]),
        0x7d | 0x7e => made(Some(Long), &[(b, Long)]),
        0x7f => made(Some(Float), &[(b, Float)]),
        0x80 => made(Some(Double), &[(b, Double)]),
        0x81 => made(Some(Long), &[(b, Int)]),
        0x82 => made(Some(Float), &[(b, Int)]),
        0x83 => made(Some(Double), &[(b, Int)]),
        0x84 => made(Some(Int), &[(b, Long)]),
        0x85 => made(Some(Float), &[(b, Long)]),
        0x86 => made(Some(Double), &[(b, Long)]),
        0x87 => made(Some(Int), &[(b, Float)]),
        0x88 => made(Some(Long), &[(b, Float)]),
        0x89 => made(Some(Double), &[(b, Float)]),
        0x8a => made(Some(Int), &[(b, Double)]),
        0x8b => made(Some(Long), &[(b, Double)]),
        0x8c => made(Some(Float), &[(b, Double)]),
        0x90..=0x9a => three(Int, Int, Int),
        0x9b..=0xa2 => three(Long, Long, Long),
        0xa3..=0xa5 => three(Long, Long, Int),
        0xa6..=0xaa => three(Float, Float, Float),
        0xab..=0xaf => three(Double, Double, Double),
        0xb0..=0xba => twice(Int, Int),
        0xbb..=0xc2 => twice(Long, Long),
        0xc3..=0xc5 => twice(Long, Int),
        0xc6..=0xca => twice(Float, Float),
        0xcb..=0xcf => twice(Double, Double),
        0xd0..=0xe2 => made(Some(Int), &[(b, Int)]),
        _ => Operands::default(),
    })
}

/// The kind of the value of a field access. `first` is the instruction for 32 bits of the same family.
fn access_bank(dex: &Dex, i: &Insn, first: u8) -> Result<Bank, Refused> {
    match i.code - first {
        0 => Ok(if field_letter(dex, i.index)? == b'F' { Float } else { Int }),
        1 => Ok(if field_letter(dex, i.index)? == b'D' { Double } else { Long }),
        _ => Ok(Int),
    }
}
