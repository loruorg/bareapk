//! Scalar floating point instructions.

use super::super::cpu::{C, Cpu, N, V, Z};
use super::super::inst::*;
use super::soft::{self, Format, Pick, Status};

#[inline(always)]
fn read(cpu: &Cpu, ty: u8, r: u8) -> u64 {
    let v = cpu.v[r as usize] as u64;
    match ty {
        0 => v as u32 as u64,
        1 => v,
        _ => v as u16 as u64,
    }
}

/// The flags of a comparison.
pub fn flags(order: Option<std::cmp::Ordering>) -> u32 {
    use std::cmp::Ordering::*;
    match order {
        Some(Equal) => Z | C,
        Some(Less) => N,
        Some(Greater) => C,
        None => C | V,
    }
}

pub fn round_of(cpu: &Cpu) -> Round {
    Status::new(cpu).round
}

pub fn execute(cpu: &mut Cpu, inst: &Inst) {
    let mut st = Status::new(cpu);
    match *inst {
        Inst::FpCompare { ty, rn, rm, zero, signaling } => {
            let (a, b) = (read(cpu, ty, rn), if zero { 0 } else { read(cpu, ty, rm) });
            cpu.nzcv = flags(soft::compare(&mut st, Format::of(ty), a, b, signaling));
        }
        Inst::FpCondCompare { ty, rn, rm, nzcv, cond, signaling } => {
            cpu.nzcv = if cpu.condition(cond) {
                let (a, b) = (read(cpu, ty, rn), read(cpu, ty, rm));
                flags(soft::compare(&mut st, Format::of(ty), a, b, signaling))
            } else {
                (nzcv as u32) << 28
            };
        }
        Inst::FpSelect { ty, rd, rn, rm, cond } => {
            cpu.v[rd as usize] = read(cpu, ty, if cpu.condition(cond) { rn } else { rm }) as u128;
        }
        Inst::Fp1 { op, ty, rd, rn } => {
            let (a, f) = (read(cpu, ty, rn), Format::of(ty));
            let current = st.round;
            cpu.v[rd as usize] = match op {
                Fp1::Mov => a,
                Fp1::Abs => soft::abs(f, a),
                Fp1::Neg => soft::neg(f, a),
                Fp1::Sqrt => soft::sqrt(&mut st, f, a),
                Fp1::Cvt(to) => soft::convert(&mut st, f, Format::of(to), a, false),
                Fp1::Rint(round) => soft::round_whole(&mut st, f, a, round, false),
                Fp1::RintCurrent { exact } => soft::round_whole(&mut st, f, a, current, exact),
            } as u128;
        }
        Inst::Fp2 { op, ty, rd, rn, rm } => {
            let (a, b, f) = (read(cpu, ty, rn), read(cpu, ty, rm), Format::of(ty));
            let st = &mut st;
            cpu.v[rd as usize] = match op {
                Fp2::Mul => soft::mul(st, f, a, b),
                Fp2::Div => soft::div(st, f, a, b),
                Fp2::Add => soft::add(st, f, a, b),
                Fp2::Sub => soft::sub(st, f, a, b),
                Fp2::Max => soft::extreme(st, f, a, b, Pick::Max, false),
                Fp2::Min => soft::extreme(st, f, a, b, Pick::Min, false),
                Fp2::MaxNm => soft::extreme(st, f, a, b, Pick::Max, true),
                Fp2::MinNm => soft::extreme(st, f, a, b, Pick::Min, true),
                Fp2::Nmul => soft::neg(f, soft::mul(st, f, a, b)),
            } as u128;
        }
        Inst::Fp3 { op, ty, rd, rn, rm, ra } => {
            let (n, m, a, f) = (read(cpu, ty, rn), read(cpu, ty, rm), read(cpu, ty, ra), Format::of(ty));
            let (n, a) = match op {
                Fp3::Madd => (n, a),
                Fp3::Msub => (soft::neg(f, n), a),
                Fp3::Nmadd => (soft::neg(f, n), soft::neg(f, a)),
                Fp3::Nmsub => (n, soft::neg(f, a)),
            };
            cpu.v[rd as usize] = soft::mul_add(&mut st, f, a, n, m) as u128;
        }
        Inst::FpImm { rd, bits, .. } => cpu.v[rd as usize] = bits as u128,
        Inst::FpToInt { sf, ty, round, unsigned, rd, rn, fraction } => {
            let width = if sf { 64 } else { 32 };
            let a = read(cpu, ty, rn);
            let r = soft::to_integer(&mut st, Format::of(ty), a, round, width, unsigned, fraction as u32);
            cpu.set(rd, r);
        }
        Inst::IntToFp { sf, ty, unsigned, rd, rn, fraction } => {
            let width = if sf { 64 } else { 32 };
            let r =
                soft::from_integer(&mut st, Format::of(ty), cpu.get(rn), width, unsigned, fraction as u32);
            cpu.v[rd as usize] = r as u128;
        }
        Inst::FmovToInt { size, top, rd, rn } => {
            let v = cpu.v[rn as usize];
            let v = if top { (v >> 64) as u64 } else { v as u64 };
            cpu.put(size == 3, rd, v);
        }
        Inst::FmovFromInt { size, top, rd, rn } => {
            let v = cpu.get(rn);
            let old = cpu.v[rd as usize];
            cpu.v[rd as usize] = match (size, top) {
                (_, true) => old as u64 as u128 | (v as u128) << 64,
                (3, _) => v as u128,
                _ => v as u32 as u128,
            };
        }
        ref other => unreachable!("{other:?} is no scalar floating point instruction"),
    }
    st.done(cpu);
}
