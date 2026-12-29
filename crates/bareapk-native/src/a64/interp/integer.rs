//! Integer arithmetic and logic.

use super::super::cpu::{C, Cpu, N, V, Z};
use super::super::inst::*;

#[inline(always)]
pub fn extend(value: u64, ext: Extend) -> u64 {
    match ext {
        Extend::Uxtb => value as u8 as u64,
        Extend::Uxth => value as u16 as u64,
        Extend::Uxtw => value as u32 as u64,
        Extend::Uxtx | Extend::Sxtx => value,
        Extend::Sxtb => value as i8 as i64 as u64,
        Extend::Sxth => value as i16 as i64 as u64,
        Extend::Sxtw => value as i32 as i64 as u64,
    }
}

#[inline(always)]
pub fn shift(sf: bool, value: u64, kind: Shift, by: u32) -> u64 {
    if sf {
        match kind {
            Shift::Lsl => value << by,
            Shift::Lsr => value >> by,
            Shift::Asr => ((value as i64) >> by) as u64,
            Shift::Ror => value.rotate_right(by),
        }
    } else {
        let v = value as u32;
        (match kind {
            Shift::Lsl => v << by,
            Shift::Lsr => v >> by,
            Shift::Asr => ((v as i32) >> by) as u32,
            Shift::Ror => v.rotate_right(by),
        }) as u64
    }
}

/// Sum with carry, and the flags.
#[inline(always)]
pub fn add_with_carry(sf: bool, a: u64, b: u64, carry: bool) -> (u64, u32) {
    if sf {
        let (s1, c1) = a.overflowing_add(b);
        let (s, c2) = s1.overflowing_add(carry as u64);
        let v = (!(a ^ b) & (a ^ s)) >> 63;
        (s, ((s >> 63) as u32) << 31 | ((s == 0) as u32) << 30 | ((c1 | c2) as u32) << 29 | (v as u32) << 28)
    } else {
        let (a, b) = (a as u32, b as u32);
        let wide = a as u64 + b as u64 + carry as u64;
        let s = wide as u32;
        let v = (!(a ^ b) & (a ^ s)) >> 31;
        (s as u64, (s >> 31) << 31 | ((s == 0) as u32) << 30 | ((wide >> 32) as u32) << 29 | v << 28)
    }
}

#[inline(always)]
fn sum(cpu: &mut Cpu, sf: bool, sub: bool, flags: bool, a: u64, b: u64) -> u64 {
    if flags {
        let (s, f) = add_with_carry(sf, a, if sub { !b } else { b }, sub);
        cpu.nzcv = f;
        s
    } else {
        let s = if sub { a.wrapping_sub(b) } else { a.wrapping_add(b) };
        if sf { s } else { s as u32 as u64 }
    }
}

#[inline(always)]
fn logic(cpu: &mut Cpu, sf: bool, op: Logic, a: u64, b: u64) -> u64 {
    let r = match op {
        Logic::And | Logic::Ands => a & b,
        Logic::Orr => a | b,
        Logic::Eor => a ^ b,
    };
    let r = if sf { r } else { r as u32 as u64 };
    if op == Logic::Ands {
        let negative = if sf { r >> 63 } else { r >> 31 } as u32;
        cpu.nzcv = negative << 31 | ((r == 0) as u32) << 30;
    }
    r
}

fn bitfield(sf: bool, op: Bitfield, old: u64, src: u64, immr: u8, imms: u8) -> u64 {
    let width = if sf { 64 } else { 32 };
    let (r, s) = (immr as u32, imms as u32);
    let src = if sf { src } else { src as u32 as u64 };
    // The field, where it goes, and its length.
    let (field, to, len) = if s >= r { (src >> r, 0, s - r + 1) } else { (src, width - r, s + 1) };
    let ones = if len == 64 { u64::MAX } else { (1 << len) - 1 };
    let field = field & ones;
    let r = match op {
        Bitfield::Ubfm => field << to,
        Bitfield::Bfm => old & !(ones << to) | field << to,
        Bitfield::Sbfm => (((field << (64 - len)) as i64 >> (64 - len)) as u64) << to,
    };
    if sf { r } else { r as u32 as u64 }
}

fn crc32(mut crc: u32, mut value: u64, size: u8, castagnoli: bool) -> u32 {
    let table = if castagnoli { &CRC32C } else { &CRC32 };
    for _ in 0..1 << size {
        crc = table[((crc ^ value as u32) & 0xff) as usize] ^ crc >> 8;
        value >>= 8;
    }
    crc
}

const fn crc_table(polynomial: u32) -> [u32; 256] {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { polynomial ^ c >> 1 } else { c >> 1 };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
}

static CRC32: [u32; 256] = crc_table(0xedb8_8320);
static CRC32C: [u32; 256] = crc_table(0x82f6_3b78);

pub fn execute(cpu: &mut Cpu, inst: &Inst) {
    match *inst {
        Inst::AddImm { sf, sub, flags, rd, rn, imm } => {
            let a = cpu.get_sp(rn);
            let r = sum(cpu, sf, sub, flags, a, imm as u64);
            if flags { cpu.set(rd, r) } else { cpu.set_sp(rd, r) }
        }
        Inst::AddReg { sf, sub, flags, rd, rn, rm, shift: kind, amount } => {
            let (a, b) = (cpu.get(rn), shift(sf, cpu.get(rm), kind, amount as u32));
            let r = sum(cpu, sf, sub, flags, a, b);
            cpu.set(rd, r);
        }
        Inst::AddExt { sf, sub, flags, rd, rn, rm, ext, amount } => {
            let (a, b) = (cpu.get_sp(rn), extend(cpu.get(rm), ext) << amount);
            let r = sum(cpu, sf, sub, flags, a, b);
            if flags { cpu.set(rd, r) } else { cpu.set_sp(rd, r) }
        }
        Inst::AddCarry { sf, sub, flags, rd, rn, rm } => {
            let b = cpu.get(rm);
            let (r, f) = add_with_carry(sf, cpu.get(rn), if sub { !b } else { b }, cpu.nzcv & C != 0);
            if flags {
                cpu.nzcv = f;
            }
            cpu.set(rd, r);
        }
        Inst::LogicImm { sf, op, rd, rn, imm } => {
            let a = cpu.get(rn);
            let r = logic(cpu, sf, op, a, imm);
            if op == Logic::Ands { cpu.set(rd, r) } else { cpu.set_sp(rd, r) }
        }
        Inst::LogicReg { sf, op, invert, rd, rn, rm, shift: kind, amount } => {
            let b = shift(sf, cpu.get(rm), kind, amount as u32);
            let a = cpu.get(rn);
            let r = logic(cpu, sf, op, a, if invert { !b } else { b });
            cpu.set(rd, r);
        }
        Inst::MoveWide { sf, op, rd, imm, shift } => {
            let v = (imm as u64) << shift;
            let r = match op {
                MoveWide::Movz => v,
                MoveWide::Movn => !v,
                MoveWide::Movk => cpu.get(rd) & !(0xffff << shift) | v,
            };
            cpu.put(sf, rd, r);
        }
        Inst::Adr { page, rd, offset } => {
            let base = if page { cpu.pc & !0xfff } else { cpu.pc };
            cpu.set(rd, base.wrapping_add(offset as u64));
        }
        Inst::Bitfield { sf, op, rd, rn, immr, imms } => {
            let r = bitfield(sf, op, cpu.get(rd), cpu.get(rn), immr, imms);
            cpu.set(rd, r);
        }
        Inst::Extract { sf, rd, rn, rm, lsb } => {
            let (hi, lo) = (cpu.get(rn), cpu.get(rm));
            let r = if sf {
                ((hi as u128) << 64 | lo as u128) >> lsb
            } else {
                ((hi as u32 as u128) << 32 | lo as u32 as u128) >> lsb
            };
            cpu.put(sf, rd, r as u64);
        }
        Inst::Select { sf, op, rd, rn, rm, cond } => {
            let r = if cpu.condition(cond) {
                cpu.get(rn)
            } else {
                let m = cpu.get(rm);
                match op {
                    Select::Csel => m,
                    Select::Csinc => m.wrapping_add(1),
                    Select::Csinv => !m,
                    Select::Csneg => m.wrapping_neg(),
                }
            };
            cpu.put(sf, rd, r);
        }
        Inst::CondCompare { sf, sub, imm, rn, rm, nzcv, cond } => {
            cpu.nzcv = if cpu.condition(cond) {
                let b = if imm { rm as u64 } else { cpu.get(rm) };
                add_with_carry(sf, cpu.get(rn), if sub { !b } else { b }, sub).1
            } else {
                (nzcv as u32) << 28
            };
        }
        Inst::Data1 { sf, op, rd, rn } => {
            let v = cpu.get(rn);
            let w = v as u32;
            let r = match (op, sf) {
                (Data1::Rbit, true) => v.reverse_bits(),
                (Data1::Rbit, false) => w.reverse_bits() as u64,
                (Data1::Rev16, _) => (v >> 8 & 0x00ff_00ff_00ff_00ff) | (v & 0x00ff_00ff_00ff_00ff) << 8,
                (Data1::Rev32, true) => v.swap_bytes().rotate_left(32),
                (Data1::Rev32, false) => w.swap_bytes() as u64,
                (Data1::Rev64, _) => v.swap_bytes(),
                (Data1::Clz, true) => v.leading_zeros() as u64,
                (Data1::Clz, false) => w.leading_zeros() as u64,
                (Data1::Cls, true) => ((v ^ v << 1) | 1).leading_zeros() as u64,
                (Data1::Cls, false) => ((w ^ w << 1) | 1).leading_zeros() as u64,
            };
            cpu.put(sf, rd, r);
        }
        Inst::Data2 { sf, op, rd, rn, rm } => {
            let (a, b) = (cpu.get(rn), cpu.get(rm));
            let by = b as u32 & if sf { 63 } else { 31 };
            let r = match (op, sf) {
                (Data2::Udiv, true) => a.checked_div(b).unwrap_or(0),
                (Data2::Udiv, false) => (a as u32).checked_div(b as u32).unwrap_or(0) as u64,
                (Data2::Sdiv, true) => {
                    if b == 0 {
                        0
                    } else {
                        (a as i64).wrapping_div(b as i64) as u64
                    }
                }
                (Data2::Sdiv, false) => {
                    if b as u32 == 0 {
                        0
                    } else {
                        (a as i32).wrapping_div(b as i32) as u32 as u64
                    }
                }
                (Data2::Lslv, _) => shift(sf, a, Shift::Lsl, by),
                (Data2::Lsrv, _) => shift(sf, a, Shift::Lsr, by),
                (Data2::Asrv, _) => shift(sf, a, Shift::Asr, by),
                (Data2::Rorv, _) => shift(sf, a, Shift::Ror, by),
                (Data2::Crc32 { size, castagnoli }, _) => crc32(a as u32, b, size, castagnoli) as u64,
            };
            cpu.set(rd, r);
        }
        Inst::Data3 { sf, op, rd, rn, rm, ra } => {
            let (n, m, a) = (cpu.get(rn), cpu.get(rm), cpu.get(ra));
            let signed = (n as i32 as i64).wrapping_mul(m as i32 as i64) as u64;
            let unsigned = (n as u32 as u64).wrapping_mul(m as u32 as u64);
            let r = match op {
                Data3::Madd => a.wrapping_add(n.wrapping_mul(m)),
                Data3::Msub => a.wrapping_sub(n.wrapping_mul(m)),
                Data3::Smaddl => a.wrapping_add(signed),
                Data3::Smsubl => a.wrapping_sub(signed),
                Data3::Umaddl => a.wrapping_add(unsigned),
                Data3::Umsubl => a.wrapping_sub(unsigned),
                Data3::Smulh => ((n as i64 as i128 * m as i64 as i128) >> 64) as u64,
                Data3::Umulh => ((n as u128 * m as u128) >> 64) as u64,
            };
            cpu.put(sf, rd, r);
        }
        ref other => unreachable!("{other:?} is no integer instruction"),
    }
    const { assert!(N | Z | C | V == 15 << 28) };
}
