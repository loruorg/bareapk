use crate::error::{Error, Result};
use crate::opcode::{Format, Opcode};

/// One decoded instruction. Operands that the format lacks are zero.
#[derive(Clone, Copy, Debug)]
pub struct Insn {
    pub code: u8,
    pub op: &'static Opcode,
    pub a: u16,
    pub b: u16,
    pub c: u16,
    pub literal: i64,
    /// An index into the table that `op.index` names.
    pub index: u32,
    /// The prototype of `invoke-polymorphic`.
    pub proto: u32,
    /// A branch or payload, counted from this instruction.
    pub offset: i32,
    /// Registers of the 35c and 45cc formats.
    list: [u8; 5],
    /// Number of argument registers.
    pub arg_count: u16,
}

/// Data between instructions.
#[derive(Clone, Copy, Debug)]
pub enum Payload<'a> {
    PackedSwitch { first_key: i32, targets: &'a [u16] },
    SparseSwitch { keys: &'a [u16], targets: &'a [u16] },
    ArrayData { width: u16, count: u32, data: &'a [u16] },
}

fn pair(units: &[u16], i: usize) -> i32 {
    (u32::from(units[i]) | u32::from(units[i + 1]) << 16) as i32
}

impl Insn {
    /// Decodes the instruction at `pc`.
    pub fn decode(insns: &[u16], pc: usize) -> Result<Insn> {
        let at = |what| Error::Invalid { what, offset: pc };
        let rest = insns.get(pc..).filter(|r| !r.is_empty()).ok_or(at("code that runs past its end"))?;
        let code = rest[0] as u8;
        let op = Opcode::get(code).ok_or(at("unknown instruction"))?;
        let u = rest.get(..op.format.units()).ok_or(at("instruction that is cut off"))?;
        let high = u[0] >> 8;
        let (nibble_a, nibble_b) = (high & 0xf, high >> 4);
        let mut i = Insn {
            code,
            op,
            a: 0,
            b: 0,
            c: 0,
            literal: 0,
            index: 0,
            proto: 0,
            offset: 0,
            list: [0; 5],
            arg_count: 0,
        };
        match op.format {
            Format::F10x => {}
            Format::F12x => (i.a, i.b) = (nibble_a, nibble_b),
            Format::F11n => (i.a, i.literal) = (nibble_a, i64::from((u[0] as i16) >> 12)),
            Format::F11x => i.a = high,
            Format::F10t => i.offset = i32::from((u[0] as i16) >> 8),
            Format::F20t => i.offset = i32::from(u[1] as i16),
            Format::F22x => (i.a, i.b) = (high, u[1]),
            Format::F21t => (i.a, i.offset) = (high, i32::from(u[1] as i16)),
            Format::F21s => (i.a, i.literal) = (high, i64::from(u[1] as i16)),
            Format::F21h => {
                i.a = high;
                i.literal = if op.registers == "A" {
                    i64::from(u[1] as i16) << 48
                } else {
                    i64::from(i32::from(u[1] as i16) << 16)
                };
            }
            Format::F21c => (i.a, i.index) = (high, u32::from(u[1])),
            Format::F23x => (i.a, i.b, i.c) = (high, u[1] & 0xff, u[1] >> 8),
            Format::F22b => (i.a, i.b, i.literal) = (high, u[1] & 0xff, i64::from((u[1] as i16) >> 8)),
            Format::F22t => (i.a, i.b, i.offset) = (nibble_a, nibble_b, i32::from(u[1] as i16)),
            Format::F22s => (i.a, i.b, i.literal) = (nibble_a, nibble_b, i64::from(u[1] as i16)),
            Format::F22c => (i.a, i.b, i.index) = (nibble_a, nibble_b, u32::from(u[1])),
            Format::F30t => i.offset = pair(u, 1),
            Format::F32x => (i.a, i.b) = (u[1], u[2]),
            Format::F31i => (i.a, i.literal) = (high, i64::from(pair(u, 1))),
            Format::F31t => (i.a, i.offset) = (high, pair(u, 1)),
            Format::F31c => (i.a, i.index) = (high, pair(u, 1) as u32),
            Format::F35c | Format::F45cc => {
                i.arg_count = nibble_b;
                i.index = u32::from(u[1]);
                let r = u[2];
                i.list = [r & 0xf, r >> 4 & 0xf, r >> 8 & 0xf, r >> 12, nibble_a].map(|r| r as u8);
                if i.arg_count > 5 {
                    return Err(at("instruction with more than five arguments"));
                }
            }
            Format::F3rc | Format::F4rcc => {
                (i.arg_count, i.index, i.c) = (high, u32::from(u[1]), u[2]);
            }
            Format::F51l => {
                i.a = high;
                i.literal = (pair(u, 1) as u32 as i64) | i64::from(pair(u, 3)) << 32;
            }
        }
        if matches!(op.format, Format::F45cc | Format::F4rcc) {
            i.proto = u32::from(u[3]);
        }
        Ok(i)
    }

    pub fn units(&self) -> usize {
        self.op.format.units()
    }

    pub fn is_range(&self) -> bool {
        matches!(self.op.format, Format::F3rc | Format::F4rcc)
    }

    /// The registers of a call's arguments or a new array's elements.
    pub fn args(&self) -> impl ExactSizeIterator<Item = u16> + use<> {
        let (range, first, list) = (self.is_range(), self.c, self.list);
        (0..self.arg_count).map(
            move |i| {
                if range { first.wrapping_add(i) } else { u16::from(list[usize::from(i)]) }
            },
        )
    }

    /// True if the next instruction is never reached from this one.
    pub fn ends_block(&self) -> bool {
        matches!(self.code, 0x0e..=0x11 | 0x27..=0x2a)
    }
}

impl<'a> Payload<'a> {
    /// Decodes the payload at `pc`.
    pub fn decode(insns: &'a [u16], pc: usize) -> Result<Payload<'a>> {
        let err = || Error::Invalid { what: "switch or array data", offset: pc };
        let u = insns.get(pc..).ok_or_else(err)?;
        let head = u.get(..4).ok_or_else(err)?;
        let size = usize::from(head[1]);
        match head[0] {
            0x0100 => Ok(Payload::PackedSwitch {
                first_key: pair(u, 2),
                targets: u.get(4..4 + size * 2).ok_or_else(err)?,
            }),
            0x0200 => Ok(Payload::SparseSwitch {
                keys: u.get(2..2 + size * 2).ok_or_else(err)?,
                targets: u.get(2 + size * 2..2 + size * 4).ok_or_else(err)?,
            }),
            0x0300 => {
                let (width, count) = (head[1], pair(u, 2) as u32);
                let units = (count as usize).checked_mul(width.into()).ok_or_else(err)?.div_ceil(2);
                if !matches!(width, 1 | 2 | 4 | 8) {
                    return Err(err());
                }
                let data = u[4..].get(..units).ok_or_else(err)?;
                Ok(Payload::ArrayData { width, count, data })
            }
            _ => Err(err()),
        }
    }

    pub fn units(&self) -> usize {
        match self {
            Payload::PackedSwitch { targets, .. } => 4 + targets.len(),
            Payload::SparseSwitch { keys, .. } => 2 + keys.len() * 2,
            Payload::ArrayData { data, .. } => 4 + data.len(),
        }
    }

    /// The keys and branch offsets of a switch. The offsets count from the switch instruction.
    pub fn cases(&self) -> Vec<(i32, i32)> {
        match self {
            Payload::PackedSwitch { first_key, targets } => (0..targets.len() / 2)
                .map(|i| (first_key.wrapping_add(i as i32), pair(targets, i * 2)))
                .collect(),
            Payload::SparseSwitch { keys, targets } => {
                (0..keys.len() / 2).map(|i| (pair(keys, i * 2), pair(targets, i * 2))).collect()
            }
            Payload::ArrayData { .. } => Vec::new(),
        }
    }
}
