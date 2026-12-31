//! From the 32 bits of an instruction to an [`Inst`].
//!
//! The order follows the encoding tables of the Arm Architecture Reference Manual. An extension that the guest is not told
//! about in `HWCAP` decodes to `Undefined`, as on a processor that lacks it.

use super::decode_vector::vector;
use super::inst::*;
use crate::user::place;

/// Bits `lo` to `hi`, both included.
#[inline(always)]
pub(super) const fn bits(raw: u32, hi: u32, lo: u32) -> u32 {
    (raw >> lo) & ((1 << (hi - lo + 1)) - 1)
}

#[inline(always)]
pub(super) const fn bit(raw: u32, at: u32) -> bool {
    raw >> at & 1 != 0
}

/// A field with a sign, in units of `scale` bytes.
#[inline(always)]
const fn signed(raw: u32, hi: u32, lo: u32, scale: u32) -> i32 {
    let len = hi - lo + 1;
    ((bits(raw, hi, lo) << (32 - len)) as i32 >> (32 - len)) << scale
}

const fn shift(n: u32) -> Shift {
    match n & 3 {
        0 => Shift::Lsl,
        1 => Shift::Lsr,
        2 => Shift::Asr,
        _ => Shift::Ror,
    }
}

const fn extend(n: u32) -> Extend {
    match n & 7 {
        0 => Extend::Uxtb,
        1 => Extend::Uxth,
        2 => Extend::Uxtw,
        3 => Extend::Uxtx,
        4 => Extend::Sxtb,
        5 => Extend::Sxth,
        6 => Extend::Sxtw,
        _ => Extend::Sxtx,
    }
}

/// The constant of a logical instruction.
pub fn logical_immediate(n: u32, immr: u32, imms: u32, sf: bool) -> Option<u64> {
    let combined = n << 6 | (!imms & 0x3f);
    if combined == 0 {
        return None;
    }
    let len = 31 - combined.leading_zeros();
    if len == 0 || (!sf && n != 0) {
        return None;
    }
    let size = 1u32 << len;
    let (s, r) = (imms & (size - 1), immr & (size - 1));
    if s == size - 1 {
        return None;
    }
    let ones = (1u64 << (s + 1)) - 1;
    let mask = if size == 64 { u64::MAX } else { (1 << size) - 1 };
    let element = if r == 0 { ones } else { (ones >> r | ones << (size - r)) & mask };
    let mut whole = element;
    let mut width = size;
    while width < 64 {
        whole |= whole << width;
        width *= 2;
    }
    Some(if sf { whole } else { whole & 0xffff_ffff })
}

/// The constant of `FMOV`, in the format `ty`.
pub(super) fn fp_immediate(imm8: u32, ty: u8) -> u64 {
    let (sign, b6) = ((imm8 >> 7) as u64, imm8 >> 6 & 1);
    let (exp, frac) = ((imm8 >> 4 & 3) as u64, (imm8 & 15) as u64);
    let many = |n: u32| if b6 != 0 { (1u64 << n) - 1 } else { 0 };
    let not_b6 = (b6 ^ 1) as u64;
    match ty {
        0 => sign << 31 | not_b6 << 30 | many(5) << 25 | exp << 23 | frac << 19,
        1 => sign << 63 | not_b6 << 62 | many(8) << 54 | exp << 52 | frac << 48,
        _ => sign << 15 | not_b6 << 14 | many(2) << 12 | exp << 10 | frac << 6,
    }
}

/// Reads the instruction at an address of guest code.
///
/// The allocator of Android's C library sets bit 57 in the addresses of its block headers. An arm64 processor ignores the
/// highest byte of an address, but on x86-64 each access with such an address would be a fault. Inside of `tagging` the one
/// instruction that sets the bit is a plain move, so the tag never comes to be.
///
/// # Safety
/// A fault on this address must have somebody who handles it.
#[inline]
pub unsafe fn decode_at(pc: u64, tagging: [u64; 2]) -> (u32, Inst) {
    // SAFETY: the caller takes care of faults.
    let raw = unsafe { (place(pc as usize) as *const u32).read_unaligned() };
    let inst = match decode(raw) {
        Inst::LogicImm { sf: true, op: Logic::Orr, rd, rn, imm: TAG }
            if (tagging[0]..tagging[1]).contains(&pc) =>
        {
            Inst::LogicReg {
                sf: true,
                op: Logic::Orr,
                invert: false,
                rd,
                rn: 31,
                rm: rn,
                shift: Shift::Lsl,
                amount: 0,
            }
        }
        i => i,
    };
    (raw, inst)
}

const TAG: u64 = 2 << 56;

pub fn decode(raw: u32) -> Inst {
    let decoded = match bits(raw, 28, 25) {
        0b1000 | 0b1001 => immediate(raw),
        0b1010 | 0b1011 => branch(raw),
        0b0100 | 0b0110 | 0b1100 | 0b1110 => memory(raw),
        0b0101 | 0b1101 => register(raw),
        0b0111 | 0b1111 => float_or_vector(raw),
        _ => None,
    };
    decoded.unwrap_or(Inst::Undefined)
}

fn immediate(raw: u32) -> Option<Inst> {
    let (sf, rd, rn) = (bit(raw, 31), bits(raw, 4, 0) as u8, bits(raw, 9, 5) as u8);
    let (immr, imms, n) = (bits(raw, 21, 16), bits(raw, 15, 10), bits(raw, 22, 22));
    Some(match bits(raw, 25, 23) {
        0 | 1 => {
            let imm = (signed(raw, 23, 5, 2) | bits(raw, 30, 29) as i32) as i64;
            Inst::Adr { page: sf, rd, offset: if sf { imm << 12 } else { imm } }
        }
        2 => {
            let imm = bits(raw, 21, 10) << if bit(raw, 22) { 12 } else { 0 };
            Inst::AddImm { sf, sub: bit(raw, 30), flags: bit(raw, 29), rd, rn, imm }
        }
        4 => {
            let op = [Logic::And, Logic::Orr, Logic::Eor, Logic::Ands][bits(raw, 30, 29) as usize];
            Inst::LogicImm { sf, op, rd, rn, imm: logical_immediate(n, immr, imms, sf)? }
        }
        5 => {
            let op = match bits(raw, 30, 29) {
                0 => MoveWide::Movn,
                2 => MoveWide::Movz,
                3 => MoveWide::Movk,
                _ => return None,
            };
            let shift = bits(raw, 22, 21) as u8 * 16;
            if !sf && shift > 16 {
                return None;
            }
            Inst::MoveWide { sf, op, rd, imm: bits(raw, 20, 5) as u16, shift }
        }
        6 => {
            let op = match bits(raw, 30, 29) {
                0 => Bitfield::Sbfm,
                1 => Bitfield::Bfm,
                2 => Bitfield::Ubfm,
                _ => return None,
            };
            if (n != 0) != sf || (!sf && (immr > 31 || imms > 31)) {
                return None;
            }
            Inst::Bitfield { sf, op, rd, rn, immr: immr as u8, imms: imms as u8 }
        }
        7 => {
            if bits(raw, 30, 29) != 0 || bit(raw, 21) || (n != 0) != sf || (!sf && imms > 31) {
                return None;
            }
            Inst::Extract { sf, rd, rn, rm: bits(raw, 20, 16) as u8, lsb: imms as u8 }
        }
        _ => return None,
    })
}

fn branch(raw: u32) -> Option<Inst> {
    let rt = bits(raw, 4, 0) as u8;
    match bits(raw, 30, 26) {
        0b00101 => {
            let offset = signed(raw, 25, 0, 2);
            return Some(if bit(raw, 31) { Inst::Bl { offset } } else { Inst::B { offset } });
        }
        0b01101 if !bit(raw, 25) => {
            return Some(Inst::Cbz {
                sf: bit(raw, 31),
                nonzero: bit(raw, 24),
                rt,
                offset: signed(raw, 23, 5, 2),
            });
        }
        0b01101 => {
            let bit_number = (bits(raw, 31, 31) << 5 | bits(raw, 23, 19)) as u8;
            return Some(Inst::Tbz {
                nonzero: bit(raw, 24),
                rt,
                bit: bit_number,
                offset: signed(raw, 18, 5, 2),
            });
        }
        _ => {}
    }
    match bits(raw, 31, 24) {
        // `BC.cond` differs from `B.cond` only in a hint.
        0x54 => Some(Inst::BCond { cond: bits(raw, 3, 0) as u8, offset: signed(raw, 23, 5, 2) }),
        0xd4 => {
            let imm = bits(raw, 20, 5) as u16;
            match (bits(raw, 23, 21), bits(raw, 4, 0)) {
                (0, 1) => Some(Inst::Svc { imm }),
                (1, 0) => Some(Inst::Brk { imm }),
                (2, 0) => Some(Inst::Hlt { imm }),
                _ => None,
            }
        }
        0xd5 => system(raw),
        0xd6 | 0xd7 => {
            if bits(raw, 20, 10) != 0b11111_000000 || bits(raw, 4, 0) != 0 {
                return None;
            }
            let rn = bits(raw, 9, 5) as u8;
            match bits(raw, 24, 21) {
                0 => Some(Inst::Br { rn }),
                1 => Some(Inst::Blr { rn }),
                2 => Some(Inst::Ret { rn }),
                _ => None,
            }
        }
        _ => None,
    }
}

fn system(raw: u32) -> Option<Inst> {
    let rt = bits(raw, 4, 0) as u8;
    let (op0, op1, crn, crm, op2) =
        (bits(raw, 20, 19), bits(raw, 18, 16), bits(raw, 15, 12), bits(raw, 11, 8), bits(raw, 7, 5));
    if bits(raw, 23, 22) != 0 {
        return None;
    }
    let read = bit(raw, 21);
    match (op0, read) {
        (0, false) if op1 == 3 && crn == 2 && rt == 31 => Some(match crm << 3 | op2 {
            1 => Inst::Yield,
            // Hints that are not known are no operation. Pointer authentication and landing pads are among them.
            _ => Inst::Nop,
        }),
        (0, false) if (op1, crn, crm, op2, rt) == (0, 4, 0, 0, 31) => Some(Inst::Cfinv),
        (0, false) if op1 == 3 && crn == 3 && rt == 31 => Some(match op2 {
            2 => Inst::Clrex,
            4 => Inst::Barrier(Barrier::Dsb),
            5 => Inst::Barrier(match crm & 3 {
                1 => Barrier::DmbLoad,
                2 => Barrier::DmbStore,
                _ => Barrier::Dmb,
            }),
            6 => Inst::Barrier(Barrier::Isb),
            _ => return None,
        }),
        (1, false) if op1 == 3 && crn == 7 && op2 == 1 => Some(match crm {
            4 => Inst::Cache { op: Cache::Zva, rt },
            5 => Inst::Cache { op: Cache::Instructions, rt },
            10 | 11 | 12 | 14 => Inst::Cache { op: Cache::Data, rt },
            _ => return None,
        }),
        (2 | 3, true) => Some(Inst::Mrs { rt, reg: bits(raw, 20, 5) as u16 }),
        (2 | 3, false) => Some(Inst::Msr { rt, reg: bits(raw, 20, 5) as u16 }),
        _ => None,
    }
}

fn register(raw: u32) -> Option<Inst> {
    let (sf, op, flags) = (bit(raw, 31), bit(raw, 30), bit(raw, 29));
    let (rd, rn, rm) = (bits(raw, 4, 0) as u8, bits(raw, 9, 5) as u8, bits(raw, 20, 16) as u8);
    let imm6 = bits(raw, 15, 10) as u8;
    if !bit(raw, 28) {
        let kind = shift(bits(raw, 23, 22));
        if !bit(raw, 24) {
            if !sf && imm6 > 31 {
                return None;
            }
            let op = [Logic::And, Logic::Orr, Logic::Eor, Logic::Ands][bits(raw, 30, 29) as usize];
            return Some(Inst::LogicReg {
                sf,
                op,
                invert: bit(raw, 21),
                rd,
                rn,
                rm,
                shift: kind,
                amount: imm6,
            });
        }
        if !bit(raw, 21) {
            if kind == Shift::Ror || (!sf && imm6 > 31) {
                return None;
            }
            return Some(Inst::AddReg { sf, sub: op, flags, rd, rn, rm, shift: kind, amount: imm6 });
        }
        let amount = bits(raw, 12, 10) as u8;
        if bits(raw, 23, 22) != 0 || amount > 4 {
            return None;
        }
        return Some(Inst::AddExt { sf, sub: op, flags, rd, rn, rm, ext: extend(bits(raw, 15, 13)), amount });
    }
    let cond = bits(raw, 15, 12) as u8;
    match bits(raw, 24, 21) {
        0 if imm6 == 0 => Some(Inst::AddCarry { sf, sub: op, flags, rd, rn, rm }),
        2 if flags && !bit(raw, 10) && !bit(raw, 4) => Some(Inst::CondCompare {
            sf,
            sub: op,
            imm: bit(raw, 11),
            rn,
            rm,
            nzcv: bits(raw, 3, 0) as u8,
            cond,
        }),
        4 if !flags && !bit(raw, 11) => {
            let op = match (op, bit(raw, 10)) {
                (false, false) => Select::Csel,
                (false, true) => Select::Csinc,
                (true, false) => Select::Csinv,
                (true, true) => Select::Csneg,
            };
            Some(Inst::Select { sf, op, rd, rn, rm, cond })
        }
        6 if !flags && op => {
            if rm != 0 {
                return None;
            }
            let op = match (imm6, sf) {
                (0, _) => Data1::Rbit,
                (1, _) => Data1::Rev16,
                (2, _) => Data1::Rev32,
                (3, true) => Data1::Rev64,
                (4, _) => Data1::Clz,
                (5, _) => Data1::Cls,
                _ => return None,
            };
            Some(Inst::Data1 { sf, op, rd, rn })
        }
        6 if !flags => {
            let op = match imm6 {
                2 => Data2::Udiv,
                3 => Data2::Sdiv,
                8 => Data2::Lslv,
                9 => Data2::Lsrv,
                10 => Data2::Asrv,
                11 => Data2::Rorv,
                16..=23 => {
                    let size = imm6 & 3;
                    if (size == 3) != sf {
                        return None;
                    }
                    Data2::Crc32 { size, castagnoli: imm6 & 4 != 0 }
                }
                _ => return None,
            };
            Some(Inst::Data2 { sf, op, rd, rn, rm })
        }
        8..=15 if bits(raw, 30, 29) == 0 => {
            let op = match (bits(raw, 23, 21), bit(raw, 15), sf) {
                (0, false, _) => Data3::Madd,
                (0, true, _) => Data3::Msub,
                (1, false, true) => Data3::Smaddl,
                (1, true, true) => Data3::Smsubl,
                (2, false, true) => Data3::Smulh,
                (5, false, true) => Data3::Umaddl,
                (5, true, true) => Data3::Umsubl,
                (6, false, true) => Data3::Umulh,
                _ => return None,
            };
            Some(Inst::Data3 { sf, op, rd, rn, rm, ra: bits(raw, 14, 10) as u8 })
        }
        _ => None,
    }
}

fn memory(raw: u32) -> Option<Inst> {
    let (rt, rn) = (bits(raw, 4, 0) as u8, bits(raw, 9, 5) as u8);
    let (rt2, rs) = (bits(raw, 14, 10) as u8, bits(raw, 20, 16) as u8);
    let size = bits(raw, 31, 30) as u8;
    let vector = bit(raw, 26);
    if raw & 0x3f00_0000 == 0x0800_0000 {
        return exclusive(raw, size, rs, rt, rt2, rn);
    }
    if raw & 0x3b00_0000 == 0x1800_0000 {
        let offset = signed(raw, 23, 5, 2);
        return Some(match (vector, size) {
            (false, 0) => Inst::LoadLit { size: 2, signed: false, rt, offset },
            (false, 1) => Inst::LoadLit { size: 3, signed: false, rt, offset },
            (false, 2) => Inst::LoadLit { size: 2, signed: true, rt, offset },
            (false, _) => Inst::Nop,
            (true, 0..=2) => Inst::FLoadLit { size: size + 2, rt, offset },
            _ => return None,
        });
    }
    if raw & 0x3a00_0000 == 0x2800_0000 {
        let index = match bits(raw, 24, 23) {
            0 | 2 => Index::Offset,
            1 => Index::Post,
            _ => Index::Pre,
        };
        let load = bit(raw, 22);
        let imm7 = signed(raw, 21, 15, 0) as i16;
        return Some(match (vector, size) {
            (true, 0..=2) => {
                let size = size + 2;
                Inst::FPair { size, load, rt, rt2, rn, imm: imm7 << size, index }
            }
            (false, 0) => Inst::Pair { size: 2, load, signed: false, rt, rt2, rn, imm: imm7 << 2, index },
            (false, 1) if load && bits(raw, 24, 23) != 0 => {
                Inst::Pair { size: 2, load, signed: true, rt, rt2, rn, imm: imm7 << 2, index }
            }
            (false, 2) => Inst::Pair { size: 3, load, signed: false, rt, rt2, rn, imm: imm7 << 3, index },
            _ => return None,
        });
    }
    if vector && raw & 0xbf00_0000 == 0x0c00_0000 {
        return vector_multi(raw);
    }
    if vector && raw & 0xbf00_0000 == 0x0d00_0000 {
        return vector_lane(raw);
    }
    if raw & 0x3a00_0000 != 0x3800_0000 {
        return None;
    }
    if !vector && !bit(raw, 24) && bit(raw, 21) && bits(raw, 11, 10) == 0 {
        return atomic(raw, size, rs, rt, rn);
    }
    let opc = bits(raw, 23, 22);
    // Size, whether it loads, and for general registers what the load does.
    let vector_size = if opc & 2 != 0 { if size == 0 { 4 } else { 9 } } else { size };
    if vector && vector_size == 9 {
        return None;
    }
    let access = match (opc, size) {
        (0, _) => Access::Store,
        (1, _) => Access::Load,
        (2, 0..=2) => Access::LoadS64,
        (3, 0 | 1) => Access::LoadS32,
        // `PRFM`
        (2, 3) if !vector => return Some(Inst::Nop),
        _ if !vector => return None,
        _ => Access::Load,
    };
    let load = opc & 1 != 0;
    if bit(raw, 24) {
        let imm = bits(raw, 21, 10) as i32;
        return Some(if vector {
            Inst::FLoadImm { size: vector_size, load, rt, rn, imm: imm << vector_size, index: Index::Offset }
        } else {
            Inst::LoadImm { size, op: access, rt, rn, imm: imm << size, index: Index::Offset }
        });
    }
    if !bit(raw, 21) {
        let index = match bits(raw, 11, 10) {
            0 => Index::Offset,
            1 => Index::Post,
            // `LDTR` is a plain load in user mode.
            2 if !vector => Index::Offset,
            3 => Index::Pre,
            _ => return None,
        };
        let imm = signed(raw, 20, 12, 0);
        return Some(if vector {
            Inst::FLoadImm { size: vector_size, load, rt, rn, imm, index }
        } else {
            Inst::LoadImm { size, op: access, rt, rn, imm, index }
        });
    }
    match bits(raw, 11, 10) {
        2 => {
            let ext = extend(bits(raw, 15, 13));
            if matches!(ext, Extend::Uxtb | Extend::Uxth | Extend::Sxtb | Extend::Sxth) {
                return None;
            }
            let scaled = bit(raw, 12);
            Some(if vector {
                let amount = if scaled { vector_size } else { 0 };
                Inst::FLoadReg { size: vector_size, load, rt, rn, rm: rs, ext, amount }
            } else {
                Inst::LoadReg { size, op: access, rt, rn, rm: rs, ext, amount: if scaled { size } else { 0 } }
            })
        }
        _ => None,
    }
}

fn atomic(raw: u32, size: u8, rs: u8, rt: u8, rn: u8) -> Option<Inst> {
    let order = Order { acquire: bit(raw, 23), release: bit(raw, 22) };
    let op = match (bit(raw, 15), bits(raw, 14, 12)) {
        (false, 0) => Atomic::Add,
        (false, 1) => Atomic::Clr,
        (false, 2) => Atomic::Eor,
        (false, 3) => Atomic::Set,
        (false, 4) => Atomic::Smax,
        (false, 5) => Atomic::Smin,
        (false, 6) => Atomic::Umax,
        (false, 7) => Atomic::Umin,
        (true, 0) => Atomic::Swp,
        (true, 4) if order.acquire && !order.release && rs == 31 => {
            return Some(Inst::LoadAcquire { size, rt, rn });
        }
        _ => return None,
    };
    Some(Inst::Atomic { op, size, order, rs, rt, rn })
}

fn exclusive(raw: u32, size: u8, rs: u8, rt: u8, rt2: u8, rn: u8) -> Option<Inst> {
    let (o2, load, o1, o0) = (bit(raw, 23), bit(raw, 22), bit(raw, 21), bit(raw, 15));
    Some(match (o2, o1) {
        (false, true) if size < 2 => {
            if rt2 != 31 || rs & 1 != 0 || rt & 1 != 0 {
                return None;
            }
            Inst::Casp { size: 2 + (size & 1), order: Order { acquire: load, release: o0 }, rs, rt, rn }
        }
        (false, pair) if load => Inst::LoadExclusive { size, pair, acquire: o0, rt, rt2, rn },
        (false, pair) => Inst::StoreExclusive { size, pair, release: o0, rs, rt, rt2, rn },
        (true, false) if load => Inst::LoadAcquire { size, rt, rn },
        (true, false) => Inst::StoreRelease { size, rt, rn },
        (true, true) if rt2 == 31 => {
            Inst::Cas { size, order: Order { acquire: load, release: o0 }, rs, rt, rn }
        }
        _ => return None,
    })
}

/// The register that is added to the base after the access; `Some(31)` adds the size of what was moved.
fn post(raw: u32) -> Result<Option<u8>, ()> {
    let rm = bits(raw, 20, 16) as u8;
    match bit(raw, 23) {
        true => Ok(Some(rm)),
        false if rm == 0 => Ok(None),
        false => Err(()),
    }
}

fn vector_multi(raw: u32) -> Option<Inst> {
    let (q, size) = (bit(raw, 30), bits(raw, 11, 10) as u8);
    let (regs, elements) = match bits(raw, 15, 12) {
        0b0000 => (4, 4),
        0b0010 => (4, 1),
        0b0100 => (3, 3),
        0b0110 => (3, 1),
        0b0111 => (1, 1),
        0b1000 => (2, 2),
        0b1010 => (2, 1),
        _ => return None,
    };
    if bit(raw, 21) || (size == 3 && !q && elements != 1) {
        return None;
    }
    Some(Inst::VLoadMulti {
        load: bit(raw, 22),
        q,
        size,
        regs,
        elements,
        rt: bits(raw, 4, 0) as u8,
        rn: bits(raw, 9, 5) as u8,
        post: post(raw).ok()?,
    })
}

fn vector_lane(raw: u32) -> Option<Inst> {
    let (q, load, opcode) = (bit(raw, 30), bit(raw, 22), bits(raw, 15, 13));
    let (s, low) = (bits(raw, 12, 12) as u8, bits(raw, 11, 10) as u8);
    let elements = ((opcode & 1) << 1 | bits(raw, 21, 21)) as u8 + 1;
    let top = (q as u8) << 3 | s << 2 | low;
    let (replicate, size, lane) = match opcode >> 1 {
        0 => (false, 0, top),
        1 if low & 1 == 0 => (false, 1, top >> 1),
        2 if low == 0 => (false, 2, top >> 2),
        2 if low == 1 && s == 0 => (false, 3, top >> 3),
        3 if load && s == 0 => (true, low, 0),
        _ => return None,
    };
    Some(Inst::VLoadLane {
        load,
        replicate,
        q,
        size,
        elements,
        lane,
        rt: bits(raw, 4, 0) as u8,
        rn: bits(raw, 9, 5) as u8,
        post: post(raw).ok()?,
    })
}

fn float_or_vector(raw: u32) -> Option<Inst> {
    let (rd, rn, rm) = (bits(raw, 4, 0) as u8, bits(raw, 9, 5) as u8, bits(raw, 20, 16) as u8);
    if raw & 0x5f00_0000 == 0x1e00_0000 {
        return float(raw, rd, rn, rm);
    }
    if raw & 0x5f00_0000 == 0x1f00_0000 {
        let ty = bits(raw, 23, 22) as u8;
        if ty > 1 || bit(raw, 31) || bit(raw, 29) {
            return None;
        }
        let op = match (bit(raw, 21), bit(raw, 15)) {
            (false, false) => Fp3::Madd,
            (false, true) => Fp3::Msub,
            (true, false) => Fp3::Nmadd,
            (true, true) => Fp3::Nmsub,
        };
        return Some(Inst::Fp3 { op, ty, rd, rn, rm, ra: bits(raw, 14, 10) as u8 });
    }
    if raw & 0xff3e_0c00 == 0x4e28_0800 && bits(raw, 23, 22) == 0 {
        let op = match bits(raw, 16, 12) {
            4 => Crypto::Aese,
            5 => Crypto::Aesd,
            6 => Crypto::Aesmc,
            7 => Crypto::Aesimc,
            _ => return None,
        };
        return Some(Inst::Crypto { op, rd, rn, rm: 0 });
    }
    if raw & 0xffe0_8c00 == 0x5e00_0000 {
        let op = match bits(raw, 14, 12) {
            0 => Crypto::Sha1c,
            1 => Crypto::Sha1p,
            2 => Crypto::Sha1m,
            3 => Crypto::Sha1su0,
            4 => Crypto::Sha256h,
            5 => Crypto::Sha256h2,
            6 => Crypto::Sha256su1,
            _ => return None,
        };
        return Some(Inst::Crypto { op, rd, rn, rm });
    }
    if raw & 0xfffe_0c00 == 0x5e28_0800 {
        let op = match bits(raw, 16, 12) {
            0 => Crypto::Sha1h,
            1 => Crypto::Sha1su1,
            2 => Crypto::Sha256su0,
            _ => return None,
        };
        return Some(Inst::Crypto { op, rd, rn, rm: 0 });
    }
    vector(raw, rd, rn, rm)
}

fn float(raw: u32, rd: u8, rn: u8, rm: u8) -> Option<Inst> {
    let (sf, ty) = (bit(raw, 31), bits(raw, 23, 22) as u8);
    if bit(raw, 29) {
        return None;
    }
    let (rmode, opcode) = (bits(raw, 20, 19), bits(raw, 18, 16));
    if !bit(raw, 21) {
        let fraction = 64 - bits(raw, 15, 10) as u8;
        if ty > 1 || (!sf && fraction > 32) {
            return None;
        }
        return match (rmode, opcode) {
            (0, 2 | 3) => Some(Inst::IntToFp { sf, ty, unsigned: opcode == 3, rd, rn, fraction }),
            (3, 0 | 1) => {
                Some(Inst::FpToInt { sf, ty, round: Round::Zero, unsigned: opcode == 1, rd, rn, fraction })
            }
            _ => None,
        };
    }
    if bits(raw, 15, 10) == 0 {
        if opcode >= 6 {
            let size = match (sf, ty, rmode) {
                (false, 0, 0) => 2,
                (true, 1, 0) => 3,
                (true, 2, 1) => {
                    return Some(if opcode == 6 {
                        Inst::FmovToInt { size: 3, top: true, rd, rn }
                    } else {
                        Inst::FmovFromInt { size: 3, top: true, rd, rn }
                    });
                }
                _ => return None,
            };
            return Some(if opcode == 6 {
                Inst::FmovToInt { size, top: false, rd, rn }
            } else {
                Inst::FmovFromInt { size, top: false, rd, rn }
            });
        }
        if ty > 1 {
            return None;
        }
        let round = match (rmode, opcode) {
            (_, 0 | 1) => [Round::Nearest, Round::Up, Round::Down, Round::Zero][rmode as usize],
            (0, 4 | 5) => Round::Away,
            (0, 2 | 3) => return Some(Inst::IntToFp { sf, ty, unsigned: opcode == 3, rd, rn, fraction: 0 }),
            _ => return None,
        };
        return Some(Inst::FpToInt { sf, ty, round, unsigned: opcode & 1 != 0, rd, rn, fraction: 0 });
    }
    if sf {
        return None;
    }
    let cond = bits(raw, 15, 12) as u8;
    if bits(raw, 14, 10) == 0b10000 {
        let op = match bits(raw, 20, 15) {
            0 => Fp1::Mov,
            1 => Fp1::Abs,
            2 => Fp1::Neg,
            3 => Fp1::Sqrt,
            n @ (4 | 5 | 7) if n != ty as u32 + 4 => Fp1::Cvt(n as u8 - 4),
            8 => Fp1::Rint(Round::Nearest),
            9 => Fp1::Rint(Round::Up),
            10 => Fp1::Rint(Round::Down),
            11 => Fp1::Rint(Round::Zero),
            12 => Fp1::Rint(Round::Away),
            14 => Fp1::RintCurrent { exact: true },
            15 => Fp1::RintCurrent { exact: false },
            _ => return None,
        };
        // Half precision has conversions only.
        if ty == 2 || (ty == 3 && !matches!(op, Fp1::Cvt(_))) {
            return None;
        }
        return Some(Inst::Fp1 { op, ty, rd, rn });
    }
    if ty > 1 {
        return None;
    }
    if bits(raw, 13, 10) == 0b1000 {
        if bits(raw, 15, 14) != 0 || bits(raw, 2, 0) != 0 {
            return None;
        }
        return Some(Inst::FpCompare { ty, rn, rm, zero: bit(raw, 3), signaling: bit(raw, 4) });
    }
    if bits(raw, 12, 10) == 0b100 {
        if rn != 0 {
            return None;
        }
        return Some(Inst::FpImm { ty, rd, bits: fp_immediate(bits(raw, 20, 13), ty) });
    }
    match bits(raw, 11, 10) {
        1 => Some(Inst::FpCondCompare {
            ty,
            rn,
            rm,
            nzcv: bits(raw, 3, 0) as u8,
            cond,
            signaling: bit(raw, 4),
        }),
        2 => {
            let op = match bits(raw, 15, 12) {
                0 => Fp2::Mul,
                1 => Fp2::Div,
                2 => Fp2::Add,
                3 => Fp2::Sub,
                4 => Fp2::Max,
                5 => Fp2::Min,
                6 => Fp2::MaxNm,
                7 => Fp2::MinNm,
                8 => Fp2::Nmul,
                _ => return None,
            };
            Some(Inst::Fp2 { op, ty, rd, rn, rm })
        }
        3 => Some(Inst::FpSelect { ty, rd, rn, rm, cond }),
        _ => None,
    }
}
