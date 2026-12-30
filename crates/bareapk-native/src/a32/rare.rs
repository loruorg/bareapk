//! Operations that programs hardly use, as plain functions. Expanded code would be long and never fast enough to matter.

use super::expand::reg;
use super::op::*;
use crate::a64::inst::{Inst, Round};
use crate::a64::interp::execute;
use crate::cpu::Cpu;

const N: u32 = 1 << 31;
const Z: u32 = 1 << 30;
const C: u32 = 1 << 29;

fn put(cpu: &mut Cpu, rd: u8, v: u32) {
    if rd < 15 {
        cpu.x[rd as usize] = v as u64;
    }
}

fn get(cpu: &Cpu, r: u8) -> u32 {
    cpu.x[r as usize & 15] as u32
}

/// The largest number of `bits` bits, and the smallest.
fn limits(signed: bool, bits: u8) -> (i64, i64) {
    if signed { ((1 << (bits - 1)) - 1, -(1 << (bits - 1))) } else { ((1 << bits) - 1, 0) }
}

/// The nearest number that fits, and whether that is another one.
fn fitted(v: i64, signed: bool, bits: u8) -> (u32, bool) {
    let (most, least) = limits(signed, bits);
    let r = v.clamp(least, most);
    (r as u32, r != v)
}

fn note(cpu: &mut Cpu, too_large: bool) {
    cpu.x[reg::Q as usize] |= too_large as u64;
}

/// A shift by 0 to 255 bits. Returns the carry too.
fn shifted(v: u32, shift: Shift, n: u32, carry: bool) -> (u32, bool) {
    if n == 0 {
        return (v, carry);
    }
    let wide = v as u64;
    match shift {
        Shift::Lsl if n > 32 => (0, false),
        Shift::Lsl => ((wide << n) as u32, wide >> (32 - n) & 1 != 0),
        Shift::Lsr if n > 32 => (0, false),
        Shift::Lsr => ((wide >> n) as u32, wide >> (n - 1) & 1 != 0),
        Shift::Asr => {
            let n = n.min(32);
            let wide = v as i32 as i64;
            ((wide >> n) as u32, wide >> (n - 1) & 1 != 0)
        }
        Shift::Ror => {
            let r = v.rotate_right(n % 32);
            (r, r >> 31 != 0)
        }
    }
}

fn operand(cpu: &Cpu, b: Operand) -> (u32, bool) {
    let carry = cpu.nzcv & C != 0;
    match b {
        Operand::Imm(v, c) => (v, c.unwrap_or(carry)),
        Operand::Reg { rm, shift, amount } => shifted(get(cpu, rm), shift, amount as u32, carry),
        Operand::Rrx(rm) => (get(cpu, rm) >> 1 | (carry as u32) << 31, get(cpu, rm) & 1 != 0),
        Operand::ByReg { rm, shift, rs } => shifted(get(cpu, rm), shift, get(cpu, rs) & 255, carry),
    }
}

/// Runs an operation. False when it is none of those here.
pub fn run(cpu: &mut Cpu, op: &Op) -> bool {
    match *op {
        // Logical operations that set the carry from a shift by a register.
        Op::Data { op, rd, rn, b, .. } if op.is_logical() => {
            let ((b, carry), n) = (operand(cpu, b), get(cpu, rn));
            let v = match op {
                Alu::And | Alu::Tst => n & b,
                Alu::Eor | Alu::Teq => n ^ b,
                Alu::Orr => n | b,
                Alu::Orn => n | !b,
                Alu::Bic => n & !b,
                Alu::Mvn => !b,
                _ => b,
            };
            let kept = cpu.nzcv & !(N | Z | C);
            cpu.nzcv = kept | v & N | if v == 0 { Z } else { 0 } | if carry { C } else { 0 };
            if !op.is_compare() {
                put(cpu, rd, v);
            }
        }
        Op::Extend { signed, rd, rn, rm, rotate, .. } => {
            let v = get(cpu, rm).rotate_right(rotate as u32);
            let n = if rn == 15 { 0 } else { get(cpu, rn) };
            let part = |at: u32| {
                let b = (v >> at) as u8;
                let b = if signed { b as i8 as u16 } else { b as u16 };
                (b.wrapping_add((n >> at) as u16) as u32) << at
            };
            put(cpu, rd, part(0) | part(16));
        }
        Op::Saturate { signed, bits, rd, rn, right, amount } => {
            let shift = if right { Shift::Asr } else { Shift::Lsl };
            let v = shifted(get(cpu, rn), shift, amount as u32, false).0 as i32;
            let (r, large) = fitted(v as i64, signed, bits);
            note(cpu, large);
            put(cpu, rd, r);
        }
        Op::SaturateHalves { signed, bits, rd, rn } => {
            let v = get(cpu, rn);
            let (low, a) = fitted(v as i16 as i64, signed, bits);
            let (high, b) = fitted((v >> 16) as i16 as i64, signed, bits);
            note(cpu, a || b);
            put(cpu, rd, low & 0xffff | high << 16);
        }
        Op::AddSaturate { sub, double, rd, rn, rm } => {
            let (n, mut m) = (get(cpu, rn) as i32 as i64, get(cpu, rm) as i32 as i64);
            if double {
                let (r, large) = fitted(2 * m, true, 32);
                note(cpu, large);
                m = r as i32 as i64;
            }
            let (r, large) = fitted(if sub { n - m } else { n + m }, true, 32);
            note(cpu, large);
            put(cpu, rd, r);
        }
        Op::Parallel { fit, op, rd, rn, rm } => {
            let (v, ge) = parallel(fit, op, get(cpu, rn), get(cpu, rm));
            if matches!(fit, Fit::Signed | Fit::Unsigned) {
                cpu.x[reg::GE as usize] = ge as u64;
            }
            put(cpu, rd, v);
        }
        Op::ReadFlags { rd } => {
            let ge = cpu.x[reg::GE as usize] as u32;
            let four = (0..4).fold(0, |m, i| m | (ge >> (8 * i) & 1) << i);
            let large = (cpu.x[reg::Q as usize] != 0) as u32;
            // The lowest bits say "user mode".
            put(cpu, rd, cpu.nzcv & 0xf000_0000 | large << 27 | four << 16 | 0x10);
        }
        Op::WriteFlags { b, parts } => {
            let v = operand(cpu, b).0;
            if parts & 1 != 0 {
                let ge = (0..4).fold(0u32, |m, i| m | ((v >> (16 + i) & 1) * 0xff) << (8 * i));
                cpu.x[reg::GE as usize] = ge as u64;
            }
            if parts & 2 != 0 {
                cpu.nzcv = v & 0xf000_0000;
                cpu.x[reg::Q as usize] = (v >> 27 & 1) as u64;
            }
        }
        // `VCVTR`: to an integer with the rounding of the control register.
        Op::Vector(raw) => {
            let wide = raw >> 8 & 1 != 0;
            let (m, low) = (raw as usize & 15, raw as usize >> 5 & 1);
            // The register with the number, and the place of its lowest bit there.
            let (n, at) = if wide { (m | low << 4, 64) } else { (m << 1 | low, 32) };
            let lanes = 128 / at;
            let before = cpu.v[16];
            cpu.v[16] = cpu.v[n / lanes] >> (at * (n % lanes));
            let round = match cpu.fpcr >> 22 & 3 {
                0 => Round::Nearest,
                1 => Round::Up,
                2 => Round::Down,
                _ => Round::Zero,
            };
            let unsigned = raw >> 16 & 1 == 0;
            let ty = wide as u8;
            execute(cpu, &Inst::FpToInt { sf: false, ty, round, unsigned, rd: 19, rn: 16, fraction: 0 });
            cpu.v[16] = before;
            let d = (raw as usize >> 12 & 15) << 1 | raw as usize >> 22 & 1;
            let at = 32 * (d % 4);
            let v = &mut cpu.v[d / 4];
            *v = *v & !(0xffff_ffff << at) | (cpu.x[19] as u32 as u128) << at;
        }
        _ => return false,
    }
    true
}

/// The result, and the flags for `SEL` as a mask.
fn parallel(fit: Fit, op: Parallel, n: u32, m: u32) -> (u32, u32) {
    let bytes = matches!(op, Parallel::Add8 | Parallel::Sub8);
    let bits = if bytes { 8 } else { 16 };
    let signed = matches!(fit, Fit::Signed | Fit::Saturate | Fit::Halve);
    let mask = (1u32 << bits) - 1;
    let lane = |v: u32, i: u32| {
        let part = v >> (i * bits) & mask;
        if signed { ((part << (32 - bits)) as i32 >> (32 - bits)) as i64 } else { part as i64 }
    };
    let (mut out, mut ge) = (0, 0);
    for i in 0..32 / bits {
        // With an exchange, the halves of the second operand change places.
        let (other, sub) = match op {
            Parallel::Add16 | Parallel::Add8 => (i, false),
            Parallel::Sub16 | Parallel::Sub8 => (i, true),
            Parallel::AddSub => (1 - i, i == 0),
            Parallel::SubAdd => (1 - i, i == 1),
        };
        let (a, b) = (lane(n, i), lane(m, other));
        let sum = if sub { a - b } else { a + b };
        let r = match fit {
            Fit::Halve | Fit::HalveUnsigned => sum >> 1,
            Fit::Saturate | Fit::SaturateUnsigned => fitted(sum, signed, bits as u8).0 as i64,
            _ => sum,
        };
        out |= (r as u32 & mask) << (i * bits);
        // Without a sign, a sum with a carry sets the flag, and a difference without one.
        let set = if signed || sub { sum >= 0 } else { sum > mask as i64 };
        ge |= if set { mask << (i * bits) } else { 0 };
    }
    (out, ge)
}
