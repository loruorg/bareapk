//! Floating point instructions on vectors, lane by lane.

use super::super::cpu::Cpu;
use super::super::inst::*;
use super::soft::{self, DOUBLE, Format, HALF, Pick, SINGLE, Status};
use super::vector::{Lanes, with_lanes};

fn one(st: &mut Status, op: V3Fp, f: Format, d: u64, a: u64, b: u64) -> u64 {
    use std::cmp::Ordering::*;
    let all = if f == DOUBLE { u64::MAX } else { u32::MAX as u64 };
    let mask = |yes: bool| if yes { all } else { 0 };
    let abs = |v| soft::abs(f, v);
    match op {
        V3Fp::Add | V3Fp::Addp => soft::add(st, f, a, b),
        V3Fp::Sub => soft::sub(st, f, a, b),
        V3Fp::Mul => soft::mul(st, f, a, b),
        V3Fp::Div => soft::div(st, f, a, b),
        V3Fp::Mulx => soft::mulx(st, f, a, b),
        V3Fp::Mla => soft::mul_add(st, f, d, a, b),
        V3Fp::Mls => soft::mul_add(st, f, d, soft::neg(f, a), b),
        V3Fp::Max | V3Fp::Maxp => soft::extreme(st, f, a, b, Pick::Max, false),
        V3Fp::Min | V3Fp::Minp => soft::extreme(st, f, a, b, Pick::Min, false),
        V3Fp::MaxNm | V3Fp::MaxNmp => soft::extreme(st, f, a, b, Pick::Max, true),
        V3Fp::MinNm | V3Fp::MinNmp => soft::extreme(st, f, a, b, Pick::Min, true),
        V3Fp::Abd => {
            let r = soft::sub(st, f, a, b);
            abs(r)
        }
        V3Fp::Recps => soft::recps(st, f, a, b),
        V3Fp::Rsqrts => soft::rsqrts(st, f, a, b),
        V3Fp::CmEq => mask(soft::compare(st, f, a, b, false) == Some(Equal)),
        V3Fp::CmGe => mask(matches!(soft::compare(st, f, a, b, true), Some(Equal | Greater))),
        V3Fp::CmGt => mask(soft::compare(st, f, a, b, true) == Some(Greater)),
        V3Fp::AcGe => mask(matches!(soft::compare(st, f, abs(a), abs(b), true), Some(Equal | Greater))),
        V3Fp::AcGt => mask(soft::compare(st, f, abs(a), abs(b), true) == Some(Greater)),
    }
}

/// An operation of three registers. `scalar` works on one lane and clears the rest.
#[allow(clippy::too_many_arguments)]
pub fn three(cpu: &mut Cpu, op: V3Fp, q: bool, scalar: bool, double: bool, rd: u8, a: u128, b: u128) {
    let mut st = Status::new(cpu);
    let f = if double { DOUBLE } else { SINGLE };
    let size = if double { 3 } else { 2 };
    let lanes = with_lanes(size, q, scalar);
    let (a, b, d) = (Lanes::new(a, size), Lanes::new(b, size), Lanes::new(cpu.v[rd as usize], size));
    let mut r = Lanes::new(0, size);
    let pairwise = matches!(op, V3Fp::Addp | V3Fp::Maxp | V3Fp::Minp | V3Fp::MaxNmp | V3Fp::MinNmp);
    for i in 0..lanes {
        let (x, y) = if pairwise {
            let (from, k) = if i < lanes / 2 { (&a, i) } else { (&b, i - lanes / 2) };
            (from.get(2 * k), from.get(2 * k + 1))
        } else {
            (a.get(i), b.get(i))
        };
        r.set(i, one(&mut st, op, f, d.get(i), x, y));
    }
    cpu.v[rd as usize] = r.value();
    st.done(cpu);
}

fn unary(st: &mut Status, op: V2Fp, f: Format, a: u64) -> u64 {
    use std::cmp::Ordering::*;
    let (all, width) = if f == DOUBLE { (u64::MAX, 64) } else { (u32::MAX as u64, 32) };
    let mask = |yes: bool| if yes { all } else { 0 };
    let current = st.round;
    match op {
        V2Fp::Rint(round) => soft::round_whole(st, f, a, round, false),
        V2Fp::RintCurrent { exact } => soft::round_whole(st, f, a, current, exact),
        V2Fp::ToInt { round, unsigned } => soft::to_integer(st, f, a, round, width, unsigned, 0),
        V2Fp::FromInt { unsigned } => soft::from_integer(st, f, a, width, unsigned, 0),
        V2Fp::CmGt0 => mask(soft::compare(st, f, a, 0, true) == Some(Greater)),
        V2Fp::CmGe0 => mask(matches!(soft::compare(st, f, a, 0, true), Some(Equal | Greater))),
        V2Fp::CmEq0 => mask(soft::compare(st, f, a, 0, false) == Some(Equal)),
        V2Fp::CmLe0 => mask(matches!(soft::compare(st, f, a, 0, true), Some(Equal | Less))),
        V2Fp::CmLt0 => mask(soft::compare(st, f, a, 0, true) == Some(Less)),
        V2Fp::Abs => soft::abs(f, a),
        V2Fp::Neg => soft::neg(f, a),
        V2Fp::Recpe => soft::reciprocal_estimate(st, f, a),
        V2Fp::Rsqrte => soft::root_estimate(st, f, a),
        V2Fp::Recpx => soft::exponent_reciprocal(st, f, a),
        V2Fp::Sqrt => soft::sqrt(st, f, a),
        V2Fp::Cvtn | V2Fp::Cvtxn | V2Fp::Cvtl => a,
    }
}

pub fn execute(cpu: &mut Cpu, inst: &Inst) {
    match *inst {
        Inst::V3Fp { op, q, scalar, double, rd, rn, rm } => {
            let (a, b) = (cpu.v[rn as usize], cpu.v[rm as usize]);
            three(cpu, op, q, scalar, double, rd, a, b);
        }
        Inst::FpPair { op, double, rd, rn } => {
            let mut st = Status::new(cpu);
            let (f, size) = if double { (DOUBLE, 3) } else { (SINGLE, 2) };
            let a = Lanes::new(cpu.v[rn as usize], size);
            cpu.v[rd as usize] = one(&mut st, op, f, 0, a.get(0), a.get(1)) as u128;
            st.done(cpu);
        }
        Inst::V2Fp { op: op @ (V2Fp::Cvtn | V2Fp::Cvtxn | V2Fp::Cvtl), q, scalar, double, rd, rn } => {
            let mut st = Status::new(cpu);
            // The narrow and the wide format.
            let (narrow, wide, size) = if double { (SINGLE, DOUBLE, 2) } else { (HALF, SINGLE, 1) };
            let v = cpu.v[rn as usize];
            let lanes = if scalar { 1 } else { 8 >> size };
            if op == V2Fp::Cvtl {
                let a = Lanes::new(if q { v >> 64 } else { v }, size);
                let mut r = Lanes::new(0, size + 1);
                for i in 0..lanes {
                    r.set(i, soft::convert(&mut st, narrow, wide, a.get(i), false));
                }
                cpu.v[rd as usize] = r.value();
            } else {
                let a = Lanes::new(v, size + 1);
                let mut r = Lanes::new(0, size);
                for i in 0..lanes {
                    r.set(i, soft::convert(&mut st, wide, narrow, a.get(i), op == V2Fp::Cvtxn));
                }
                let old = cpu.v[rd as usize] as u64 as u128;
                cpu.v[rd as usize] = if q { old | r.value() << 64 } else { r.value() };
            }
            st.done(cpu);
        }
        Inst::V2Fp { op, q, scalar, double, rd, rn } => {
            let mut st = Status::new(cpu);
            let (f, size) = if double { (DOUBLE, 3) } else { (SINGLE, 2) };
            let a = Lanes::new(cpu.v[rn as usize], size);
            let mut r = Lanes::new(0, size);
            for i in 0..with_lanes(size, q, scalar) {
                r.set(i, unary(&mut st, op, f, a.get(i)));
            }
            cpu.v[rd as usize] = r.value();
            st.done(cpu);
        }
        ref other => unreachable!("{other:?} is no floating point vector instruction"),
    }
}
