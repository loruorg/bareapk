//! What the steps of a shader compute. The interpreter uses all of it, and compiled code calls the parts that have no
//! instruction.

use super::code::{Lanes, One, TRUE, Two};
use crate::pixels::half;

fn floats(a: &Lanes, f: impl Fn(f32) -> f32) -> Lanes {
    a.map(|v| f(f32::from_bits(v)).to_bits())
}

fn truth(v: bool) -> u32 {
    if v { TRUE } else { 0 }
}

pub fn one(step: One, a: &Lanes) -> Lanes {
    any_one(step, a)
}

/// The same inside of its caller, which can be compiled for more instructions.
#[inline(always)]
pub fn any_one(step: One, a: &Lanes) -> Lanes {
    match step {
        One::Not => a.map(|v| !v),
        One::Neg => a.map(|v| v ^ 1 << 31),
        One::Abs => a.map(|v| v & !(1 << 31)),
        One::Sqrt => floats(a, f32::sqrt),
        One::Ceil => floats(a, f32::ceil),
        One::Floor => floats(a, f32::floor),
        One::Trunc => floats(a, f32::trunc),
        One::Round => floats(a, f32::round_ties_even),
        One::INeg => a.map(|v| (v as i32).wrapping_neg() as u32),
        One::IAbs => a.map(|v| (v as i32).wrapping_abs() as u32),
        One::FromInt => a.map(|v| (v as i32 as f32).to_bits()),
        One::FromUint => a.map(|v| (v as f32).to_bits()),
        One::ToInt => a.map(|v| f32::from_bits(v) as i32 as u32),
        One::ToUint => a.map(|v| f32::from_bits(v) as u32),
        One::SlopeX => {
            let d = |i: usize| (f32::from_bits(a[i + 1]) - f32::from_bits(a[i])).to_bits();
            [d(0), d(0), d(2), d(2)]
        }
        One::SlopeY => {
            let d = |i: usize| (f32::from_bits(a[i + 2]) - f32::from_bits(a[i])).to_bits();
            [d(0), d(1), d(0), d(1)]
        }
        One::Sin => sines(a, 0),
        One::Cos => sines(a, 1),
        One::Tan => floats(a, f32::tan),
        One::Asin => floats(a, f32::asin),
        One::Acos => floats(a, f32::acos),
        One::Atan => floats(a, f32::atan),
        One::Sinh => floats(a, f32::sinh),
        One::Cosh => floats(a, f32::cosh),
        One::Tanh => floats(a, f32::tanh),
        One::Asinh => floats(a, f32::asinh),
        One::Acosh => floats(a, f32::acosh),
        One::Atanh => floats(a, f32::atanh),
        One::Exp => floats(a, f32::exp),
        One::Exp2 => powers_of_two(a),
        One::Log => floats(a, f32::ln),
        One::Log2 => logarithms(a),
        One::CountOnes => a.map(u32::count_ones),
        One::ReverseBits => a.map(u32::reverse_bits),
        // -1 when no bit is set.
        One::FirstLow => a.map(|v| if v == 0 { u32::MAX } else { v.trailing_zeros() }),
        One::FirstHighUint => a.map(|v| 31u32.wrapping_sub(v.leading_zeros())),
        One::FirstHighInt => a.map(|v| {
            let v = if (v as i32) < 0 { !v } else { v };
            31u32.wrapping_sub(v.leading_zeros())
        }),
        One::PackHalf => a.map(|v| half::from_f32(f32::from_bits(v)).into()),
        One::PackSnorm16 => a.map(|v| packed(v, -1.0, 32767.0) & 0xffff),
        One::PackUnorm16 => a.map(|v| packed(v, 0.0, 65535.0)),
        One::PackSnorm8 => a.map(|v| packed(v, -1.0, 127.0) & 0xff),
        One::PackUnorm8 => a.map(|v| packed(v, 0.0, 255.0)),
        One::UnpackHalfLow => a.map(|v| half::to_f32(v as u16).to_bits()),
        One::UnpackHalfHigh => a.map(|v| half::to_f32((v >> 16) as u16).to_bits()),
    }
}

fn packed(v: u32, least: f32, scale: f32) -> u32 {
    (f32::from_bits(v).clamp(least, 1.0) * scale).round_ties_even() as i32 as u32
}

pub fn two(step: Two, a: &Lanes, b: &Lanes) -> Lanes {
    let numbers = |f: fn(f32, f32) -> f32| -> Lanes {
        std::array::from_fn(|i| f(f32::from_bits(a[i]), f32::from_bits(b[i])).to_bits())
    };
    let compare = |f: fn(f32, f32) -> bool| -> Lanes {
        std::array::from_fn(|i| truth(f(f32::from_bits(a[i]), f32::from_bits(b[i]))))
    };
    let whole = |f: fn(u32, u32) -> u32| -> Lanes { std::array::from_fn(|i| f(a[i], b[i])) };
    match step {
        Two::Add => numbers(|a, b| a + b),
        Two::Sub => numbers(|a, b| a - b),
        Two::Mul => numbers(|a, b| a * b),
        Two::Div => numbers(|a, b| a / b),
        // The second one when one of them is no number, as compiled code does it.
        Two::Min => numbers(|a, b| if a < b { a } else { b }),
        Two::Max => numbers(|a, b| if a > b { a } else { b }),
        Two::Less => compare(|a, b| a < b),
        Two::LessEqual => compare(|a, b| a <= b),
        Two::Equal => compare(|a, b| a == b),
        Two::NotEqual => compare(|a, b| a != b),
        Two::IAdd => whole(u32::wrapping_add),
        Two::ISub => whole(u32::wrapping_sub),
        Two::IMul => whole(u32::wrapping_mul),
        Two::IMin => whole(|a, b| (a as i32).min(b as i32) as u32),
        Two::IMax => whole(|a, b| (a as i32).max(b as i32) as u32),
        Two::UMin => whole(u32::min),
        Two::UMax => whole(u32::max),
        Two::ILess => whole(|a, b| truth((a as i32) < b as i32)),
        Two::ILessEqual => whole(|a, b| truth(a as i32 <= b as i32)),
        Two::ULess => whole(|a, b| truth(a < b)),
        Two::ULessEqual => whole(|a, b| truth(a <= b)),
        Two::IEqual => whole(|a, b| truth(a == b)),
        Two::INotEqual => whole(|a, b| truth(a != b)),
        Two::And => whole(|a, b| a & b),
        Two::Or => whole(|a, b| a | b),
        Two::Xor => whole(|a, b| a ^ b),
        Two::AndNot => whole(|a, b| a & !b),
        Two::ShiftLeft => whole(|a, b| a << (b & 31)),
        Two::ShiftRightInt => whole(|a, b| (a as i32 >> (b & 31)) as u32),
        Two::ShiftRightUint => whole(|a, b| a >> (b & 31)),
        // A division by zero has any result, but the program goes on.
        Two::IDiv => whole(|a, b| (a as i32).checked_div(b as i32).unwrap_or(a as i32) as u32),
        Two::IRem => whole(|a, b| (a as i32).checked_rem(b as i32).unwrap_or(0) as u32),
        Two::UDiv => whole(|a, b| a.checked_div(b).unwrap_or(u32::MAX)),
        Two::URem => whole(|a, b| a.checked_rem(b).unwrap_or(0)),
        Two::Rem => numbers(|a, b| a % b),
        Two::Pow => {
            let l = logarithms(a);
            powers_of_two(&two(Two::Mul, &l, b))
        }
        Two::Atan2 => numbers(f32::atan2),
    }
}

/// Sines, or cosines with `quarter` 1. The angle goes to the nearest quarter of a turn, and polynomials do the rest.
#[inline(always)]
fn sines(a: &Lanes, quarter: i32) -> Lanes {
    use std::f32::consts::FRAC_2_PI;
    // Pi / 2 in three parts, so that no digits are lost.
    const PARTS: [f32; 3] = [1.570_312_5, 4.838_268e-4, -4.371_139e-8];
    let mut out = [0; 4];
    for (o, v) in out.iter_mut().zip(a) {
        let v = f32::from_bits(*v);
        let turns = (v * FRAC_2_PI).round_ties_even();
        let n = (turns as i32).wrapping_add(quarter);
        let r = ((v - turns * PARTS[0]) - turns * PARTS[1]) - turns * PARTS[2];
        let s = r * r;
        let sine = r + r * s * (-0.166_666_55 + s * (8.332_161e-3 + s * -1.951_529_6e-4));
        let cosine = 1.0 - 0.5 * s + s * s * (0.041_666_646 + s * (-1.388_731_6e-3 + s * 2.443_315_7e-5));
        let value = if n & 1 == 0 { sine } else { cosine };
        // Angles with more turns than digits have no exact sine, but the result can still be one.
        let value = if value.is_nan() && v.is_finite() { 0.0 } else { value.clamp(-1.0, 1.0) };
        *o = value.to_bits() ^ ((n as u32 & 2) << 30);
    }
    out
}

#[inline(always)]
fn powers_of_two(a: &Lanes) -> Lanes {
    let mut out = [0; 4];
    for (o, v) in out.iter_mut().zip(a) {
        let v = f32::from_bits(*v).clamp(-150.0, 129.0);
        let whole = v.round_ties_even();
        let r = v - whole;
        let part = 1.0
            + r * (std::f32::consts::LN_2
                + r * (0.240_226_5
                    + r * (0.055_504_11 + r * (9.618_129e-3 + r * (1.333_355_8e-3 + r * 1.54e-4)))));
        // Two steps, because the smallest and the largest results need more than one factor can have.
        let n = whole as i32;
        let half = n >> 1;
        let factor = |n: i32| f32::from_bits(((n + 127).clamp(1, 254) as u32) << 23);
        *o = (part * factor(half) * factor(n - half)).to_bits();
    }
    out
}

#[inline(always)]
fn logarithms(a: &Lanes) -> Lanes {
    let mut out = [0; 4];
    for (o, v) in out.iter_mut().zip(a) {
        let v = f32::from_bits(*v);
        *o = if v > 0.0 && v < f32::INFINITY {
            // Numbers with less digits than others get more of them first.
            let (v, extra) = if v < f32::MIN_POSITIVE { (v * 8_388_608.0, -23.0) } else { (v, 0.0) };
            let bits = v.to_bits();
            // The part from 0.7 to 1.4.
            let shifted = bits.wrapping_sub(0x3f35_04f3);
            let exponent = (shifted as i32 >> 23) as f32 + extra;
            let m = f32::from_bits((shifted & 0x007f_ffff).wrapping_add(0x3f35_04f3));
            let t = (m - 1.0) / (m + 1.0);
            let s = t * t;
            let part = t * (2.885_39 + s * (0.961_796_7 + s * (0.577_078_16 + s * (0.412_198_6 + s * 0.32))));
            (part + exponent).to_bits()
        } else {
            v.log2().to_bits()
        };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(step: One, exact: fn(f32) -> f32, values: &[f32], error: f32) {
        for v in values {
            let got = f32::from_bits(one(step, &[v.to_bits(); 4])[0]);
            let want = exact(*v);
            // Near zero, the digits that were lost before count.
            let scale = want.abs().max(0.05);
            assert!((got - want).abs() <= error * scale || got == want, "{step:?} {v}: {got}, not {want}");
        }
    }

    #[test]
    fn functions_are_exact_enough() {
        let some: Vec<f32> = (-400..400).map(|i| i as f32 * 0.173).collect();
        near(One::Sin, f32::sin, &some, 2e-4);
        near(One::Cos, f32::cos, &some, 2e-4);
        near(One::Exp2, f32::exp2, &some, 1e-5);
        near(One::Exp2, f32::exp2, &[-140.0, -126.0, -149.0, 127.5, 0.0, 1.0], 1e-5);
        assert_eq!(f32::from_bits(one(One::Exp2, &[200f32.to_bits(); 4])[0]), f32::INFINITY);
        let positive: Vec<f32> = (1..2000).map(|i| i as f32 * 0.037).chain([1e-40, 1e38, 1.0]).collect();
        near(One::Log2, f32::log2, &positive, 1e-5);
        assert_eq!(f32::from_bits(one(One::Log2, &[0; 4])[0]), f32::NEG_INFINITY);
        let pow = |a: f32, b: f32| f32::from_bits(two(Two::Pow, &[a.to_bits(); 4], &[b.to_bits(); 4])[0]);
        assert_eq!((pow(0.0, 2.0), pow(1.0, 5.0)), (0.0, 1.0));
        assert!((pow(2.2, 3.0) - 10.648).abs() < 1e-3 && (pow(0.5, 2.2) - 0.217_637).abs() < 1e-5);
    }

    #[test]
    fn divisions_by_zero_end_nothing() {
        let least = [i32::MIN as u32; 4];
        assert_eq!(two(Two::IDiv, &least, &[u32::MAX; 4]), least);
        assert_eq!((two(Two::URem, &[7; 4], &[0; 4]), two(Two::UDiv, &[7; 4], &[2; 4])), ([0; 4], [3; 4]));
    }
}
