//! Calculates constant expressions. A value is a list with the bits of each number.

use super::builtin::{Function, Math};
use super::tree::{Binary, Unary};
use super::types::{Scalar, Shape};

/// A number of a value that all others have the same type as.
fn float(bits: u32) -> f32 {
    f32::from_bits(bits)
}

/// The same number as another type, as a constructor makes it.
pub fn convert(bits: u32, from: Scalar, to: Scalar) -> u32 {
    use Scalar::{Bool, Float, Int, Uint};
    match (from, to) {
        (Float, Int) => float(bits) as i32 as u32,
        (Float, Uint) => {
            let v = float(bits);
            // A negative number has no meaning here. Processors of phones go through `int`.
            if v < 0.0 { v as i32 as u32 } else { v as u32 }
        }
        (Float, Bool) => (float(bits) != 0.0).into(),
        (Int, Float) => (bits as i32 as f32).to_bits(),
        (Uint, Float) => (bits as f32).to_bits(),
        (Bool, Float) => f32::from(bits as u8).to_bits(),
        (Int | Uint, Bool) => (bits != 0).into(),
        _ => bits,
    }
}

pub fn unary(op: Unary, scalar: Scalar, values: &[u32]) -> Vec<u32> {
    let one = |v: u32| match (op, scalar) {
        (Unary::Minus, Scalar::Float) => (-float(v)).to_bits(),
        (Unary::Minus, _) => v.wrapping_neg(),
        (Unary::Not, _) => (v == 0).into(),
        (Unary::Complement, _) => !v,
    };
    values.iter().map(|v| one(*v)).collect()
}

fn one(op: Binary, scalar: Scalar, a: u32, b: u32) -> Option<u32> {
    use Binary as B;
    if scalar == Scalar::Float {
        let (x, y) = (float(a), float(b));
        let truth = match op {
            B::Add => return Some((x + y).to_bits()),
            B::Sub => return Some((x - y).to_bits()),
            B::Mul | B::MatrixMul => return Some((x * y).to_bits()),
            B::Div => return Some((x / y).to_bits()),
            B::Less => x < y,
            B::LessEqual => x <= y,
            B::Greater => x > y,
            B::GreaterEqual => x >= y,
            B::Equal => x == y,
            B::NotEqual => x != y,
            _ => return None,
        };
        return Some(truth.into());
    }
    let signed = scalar == Scalar::Int;
    let (x, y) = (a as i32, b as i32);
    Some(match op {
        B::Add => a.wrapping_add(b),
        B::Sub => a.wrapping_sub(b),
        B::Mul | B::MatrixMul => a.wrapping_mul(b),
        B::Div | B::Rem if b == 0 => return None,
        B::Div if signed => x.wrapping_div(y) as u32,
        B::Div => a / b,
        B::Rem if signed => x.wrapping_rem(y) as u32,
        B::Rem => a % b,
        B::Shl => a.wrapping_shl(b),
        B::Shr if signed => x.wrapping_shr(b) as u32,
        B::Shr => a.wrapping_shr(b),
        B::And | B::LogicalAnd => a & b,
        B::Or | B::LogicalOr => a | b,
        B::Xor | B::LogicalXor => a ^ b,
        B::Less if signed => (x < y).into(),
        B::Less => (a < b).into(),
        B::LessEqual if signed => (x <= y).into(),
        B::LessEqual => (a <= b).into(),
        B::Greater if signed => (x > y).into(),
        B::Greater => (a > b).into(),
        B::GreaterEqual if signed => (x >= y).into(),
        B::GreaterEqual => (a >= b).into(),
        B::Equal => (a == b).into(),
        B::NotEqual => (a != b).into(),
    })
}

/// A value with its type.
pub type Typed<'a> = (Shape, &'a [u32]);

/// None when there is no result, as for a division by zero.
pub fn binary(op: Binary, a: Typed<'_>, b: Typed<'_>) -> Option<Vec<u32>> {
    if op == Binary::MatrixMul {
        return Some(product(a, b));
    }
    let count = a.1.len().max(b.1.len());
    let at = |v: &[u32], i: usize| if v.len() == 1 { v[0] } else { v[i] };
    (0..count).map(|i| one(op, a.0.scalar, at(a.1, i), at(b.1, i))).collect()
}

/// Compares numbers of any types, one for one.
pub fn same(scalars: &[Scalar], a: &[u32], b: &[u32]) -> bool {
    a.iter().zip(b).zip(scalars).all(|((a, b), s)| one(Binary::Equal, *s, *a, *b) == Some(1))
}

fn product((a, x): Typed<'_>, (b, y): Typed<'_>) -> Vec<u32> {
    // A vector on the left is a row, and on the right a column.
    let (rows, inner) =
        if a.is_matrix() { (a.rows as usize, a.columns as usize) } else { (1, a.rows as usize) };
    let columns = b.columns as usize;
    let cell = |c: usize, r: usize| -> f32 {
        (0..inner).map(|i| float(x[i * rows + r]) * float(y[c * inner + i])).sum()
    };
    (0..columns).flat_map(|c| (0..rows).map(move |r| (c, r))).map(|(c, r)| cell(c, r).to_bits()).collect()
}

/// A matrix from another one: what is missing comes from the matrix with ones in its diagonal.
pub fn resize(to: Shape, (from, values): Typed<'_>) -> Vec<u32> {
    let cell = |c: u8, r: u8| {
        if c < from.columns && r < from.rows {
            values[c as usize * from.rows as usize + r as usize]
        } else {
            f32::from(c == r).to_bits()
        }
    };
    (0..to.columns).flat_map(|c| (0..to.rows).map(move |r| (c, r))).map(|(c, r)| cell(c, r)).collect()
}

/// A matrix with one number in its diagonal.
pub fn diagonal(to: Shape, value: u32) -> Vec<u32> {
    let cell = |c, r| if c == r { value } else { 0 };
    (0..to.columns).flat_map(|c| (0..to.rows).map(move |r| cell(c, r))).collect()
}

/// The result of a function of the language, when all arguments are constants.
pub fn call(function: Function, args: &[Typed<'_>], result: Shape) -> Option<Vec<u32>> {
    let Function::Math(math) = function else { return None };
    let count = result.components();
    let scalar = args.first()?.0.scalar;
    let at = |n: usize, i: usize| {
        let values = args.get(n).map_or(&[0][..], |a| a.1);
        if values.len() == 1 { values[0] } else { values[i] }
    };
    let f = |n: usize, i: usize| float(at(n, i));
    let floats = |g: &dyn Fn(usize) -> f32| Some((0..count).map(|i| g(i).to_bits()).collect());
    let words = |g: &dyn Fn(usize) -> u32| Some((0..count).map(g).collect());
    if scalar != Scalar::Float {
        if let Some(values) = integers(math, scalar, &at, count) {
            return Some(values);
        }
    }
    let size = args[0].1.len();
    let dot = |a: usize, b: usize| (0..size).map(|i| f(a, i) * f(b, i)).sum::<f32>();
    use Math as M;
    match math {
        M::Radians => floats(&|i| f(0, i).to_radians()),
        M::Degrees => floats(&|i| f(0, i).to_degrees()),
        M::Sin => floats(&|i| f(0, i).sin()),
        M::Cos => floats(&|i| f(0, i).cos()),
        M::Tan => floats(&|i| f(0, i).tan()),
        M::Asin => floats(&|i| f(0, i).asin()),
        M::Acos => floats(&|i| f(0, i).acos()),
        M::Atan => floats(&|i| f(0, i).atan()),
        M::Atan2 => floats(&|i| f(0, i).atan2(f(1, i))),
        M::Sinh => floats(&|i| f(0, i).sinh()),
        M::Cosh => floats(&|i| f(0, i).cosh()),
        M::Tanh => floats(&|i| f(0, i).tanh()),
        M::Asinh => floats(&|i| f(0, i).asinh()),
        M::Acosh => floats(&|i| f(0, i).acosh()),
        M::Atanh => floats(&|i| f(0, i).atanh()),
        M::Pow => floats(&|i| f(0, i).powf(f(1, i))),
        M::Exp => floats(&|i| f(0, i).exp()),
        M::Log => floats(&|i| f(0, i).ln()),
        M::Exp2 => floats(&|i| f(0, i).exp2()),
        M::Log2 => floats(&|i| f(0, i).log2()),
        M::Sqrt => floats(&|i| f(0, i).sqrt()),
        M::InverseSqrt => floats(&|i| f(0, i).sqrt().recip()),
        M::Abs => floats(&|i| f(0, i).abs()),
        M::Sign => floats(&|i| if f(0, i) == 0.0 { 0.0 } else { f(0, i).signum() }),
        M::Floor => floats(&|i| f(0, i).floor()),
        M::Ceil => floats(&|i| f(0, i).ceil()),
        M::Trunc => floats(&|i| f(0, i).trunc()),
        M::Round => floats(&|i| f(0, i).round_ties_even()),
        M::Fract => floats(&|i| f(0, i) - f(0, i).floor()),
        M::Mod => floats(&|i| f(0, i) - f(1, i) * (f(0, i) / f(1, i)).floor()),
        M::Min => floats(&|i| f(0, i).min(f(1, i))),
        M::Max => floats(&|i| f(0, i).max(f(1, i))),
        M::Clamp => floats(&|i| f(0, i).max(f(1, i)).min(f(2, i))),
        M::Mix => floats(&|i| f(0, i) * (1.0 - f(2, i)) + f(1, i) * f(2, i)),
        M::Choose => words(&|i| if at(2, i) != 0 { at(1, i) } else { at(0, i) }),
        M::Step => floats(&|i| if f(1, i) < f(0, i) { 0.0 } else { 1.0 }),
        M::SmoothStep => floats(&|i| {
            let t = ((f(2, i) - f(0, i)) / (f(1, i) - f(0, i))).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        }),
        M::IsNan => words(&|i| f(0, i).is_nan().into()),
        M::IsInf => words(&|i| f(0, i).is_infinite().into()),
        M::Fma => floats(&|i| f(0, i).mul_add(f(1, i), f(2, i))),
        M::Ldexp => floats(&|i| f(0, i) * (at(1, i) as i32 as f32).exp2()),
        M::Bits => words(&|i| at(0, i)),
        M::Length => floats(&|_| dot(0, 0).sqrt()),
        M::Distance => floats(&|_| (0..size).map(|i| (f(0, i) - f(1, i)).powi(2)).sum::<f32>().sqrt()),
        M::Dot => floats(&|_| dot(0, 1)),
        M::Cross => floats(&|i| {
            let (j, k) = ((i + 1) % 3, (i + 2) % 3);
            f(0, j) * f(1, k) - f(0, k) * f(1, j)
        }),
        M::Normalize => {
            let length = dot(0, 0).sqrt();
            floats(&|i| f(0, i) / length)
        }
        M::FaceForward => {
            let sign = if dot(2, 1) < 0.0 { 1.0 } else { -1.0 };
            floats(&|i| f(0, i) * sign)
        }
        M::Reflect => {
            let d = dot(1, 0);
            floats(&|i| f(0, i) - 2.0 * d * f(1, i))
        }
        M::Refract => {
            let (d, eta) = (dot(1, 0), f(2, 0));
            let k = 1.0 - eta * eta * (1.0 - d * d);
            floats(&|i| if k < 0.0 { 0.0 } else { eta * f(0, i) - (eta * d + k.sqrt()) * f(1, i) })
        }
        M::MatrixCompMult => floats(&|i| f(0, i) * f(1, i)),
        M::OuterProduct => {
            let rows = result.rows as usize;
            floats(&|i| f(0, i % rows) * f(1, i / rows))
        }
        M::Transpose => {
            let (rows, from) = (result.rows as usize, args[0].0.rows as usize);
            words(&|i| args[0].1[(i % rows) * from + i / rows])
        }
        M::Determinant => {
            let n = args[0].0.rows as usize;
            floats(&|_| determinant(n, &|c, r| float(args[0].1[c * n + r])))
        }
        M::Inverse => {
            let n = args[0].0.rows as usize;
            let cell = |c: usize, r: usize| float(args[0].1[c * n + r]);
            let whole = determinant(n, &cell);
            floats(&|i| {
                let (c, r) = (i / n, i % n);
                let sign = if (c + r) % 2 == 0 { 1.0 } else { -1.0 };
                // The minor without row `c` and column `r`.
                let minor = |x: usize, y: usize| cell(x + usize::from(x >= r), y + usize::from(y >= c));
                sign * determinant(n - 1, &minor) / whole
            })
        }
        M::LessThan => words(&|i| (f(0, i) < f(1, i)).into()),
        M::LessThanEqual => words(&|i| (f(0, i) <= f(1, i)).into()),
        M::GreaterThan => words(&|i| (f(0, i) > f(1, i)).into()),
        M::GreaterThanEqual => words(&|i| (f(0, i) >= f(1, i)).into()),
        M::Equal => words(&|i| (f(0, i) == f(1, i)).into()),
        M::NotEqual => words(&|i| (f(0, i) != f(1, i)).into()),
        M::PackSnorm2x16 => words(&|_| {
            let pack = |v: f32| (v.clamp(-1.0, 1.0) * 32767.0).round() as i16 as u16;
            u32::from(pack(f(0, 0))) | u32::from(pack(f(0, 1))) << 16
        }),
        M::PackUnorm2x16 => words(&|_| {
            let pack = |v: f32| (v.clamp(0.0, 1.0) * 65535.0).round() as u32;
            pack(f(0, 0)) | pack(f(0, 1)) << 16
        }),
        M::PackHalf2x16 => words(&|_| {
            let pack = |v: f32| u32::from(crate::pixels::half::from_f32(v));
            pack(f(0, 0)) | pack(f(0, 1)) << 16
        }),
        _ => None,
    }
}

/// Functions of whole numbers and truth values.
fn integers(math: Math, scalar: Scalar, at: &dyn Fn(usize, usize) -> u32, count: usize) -> Option<Vec<u32>> {
    use Math as M;
    let signed = scalar == Scalar::Int;
    let less = |a: u32, b: u32| if signed { (a as i32) < b as i32 } else { a < b };
    let min = |a: u32, b: u32| if less(b, a) { b } else { a };
    let max = |a: u32, b: u32| if less(a, b) { b } else { a };
    let all = |g: &dyn Fn(usize) -> u32| Some((0..count).map(g).collect::<Vec<_>>());
    let half = |v: u32| crate::pixels::half::to_f32(v as u16).to_bits();
    match math {
        M::Abs => all(&|i| (at(0, i) as i32).wrapping_abs() as u32),
        M::Sign => all(&|i| (at(0, i) as i32).signum() as u32),
        M::Min => all(&|i| min(at(0, i), at(1, i))),
        M::Max => all(&|i| max(at(0, i), at(1, i))),
        M::Clamp => all(&|i| min(max(at(0, i), at(1, i)), at(2, i))),
        M::Choose => all(&|i| if at(2, i) != 0 { at(1, i) } else { at(0, i) }),
        M::Bits => all(&|i| at(0, i)),
        M::LessThan => all(&|i| less(at(0, i), at(1, i)).into()),
        M::LessThanEqual => all(&|i| (!less(at(1, i), at(0, i))).into()),
        M::GreaterThan => all(&|i| less(at(1, i), at(0, i)).into()),
        M::GreaterThanEqual => all(&|i| (!less(at(0, i), at(1, i))).into()),
        M::Equal => all(&|i| (at(0, i) == at(1, i)).into()),
        M::NotEqual => all(&|i| (at(0, i) != at(1, i)).into()),
        M::Not => all(&|i| (at(0, i) == 0).into()),
        M::BitfieldReverse => all(&|i| at(0, i).reverse_bits()),
        M::BitCount => all(&|i| at(0, i).count_ones()),
        M::FindLsb => all(&|i| if at(0, i) == 0 { u32::MAX } else { at(0, i).trailing_zeros() }),
        M::FindMsb => all(&|i| {
            let v = at(0, i);
            let v = if signed && (v as i32) < 0 { !v } else { v };
            31u32.wrapping_sub(v.leading_zeros())
        }),
        M::UnpackSnorm2x16 => all(&|i| {
            let v = (at(0, 0) >> (16 * i)) as u16 as i16;
            (f32::from(v) / 32767.0).clamp(-1.0, 1.0).to_bits()
        }),
        M::UnpackUnorm2x16 => all(&|i| (f32::from((at(0, 0) >> (16 * i)) as u16) / 65535.0).to_bits()),
        M::UnpackHalf2x16 => all(&|i| half(at(0, 0) >> (16 * i))),
        M::Ldexp => None,
        _ => None,
    }
}

/// `cell` takes the column first.
fn determinant(n: usize, cell: &dyn Fn(usize, usize) -> f32) -> f32 {
    if n == 1 {
        return cell(0, 0);
    }
    (0..n)
        .map(|c| {
            let sign = if c % 2 == 0 { 1.0 } else { -1.0 };
            sign * cell(c, 0) * determinant(n - 1, &|x, y| cell(x + usize::from(x >= c), y + 1))
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(values: &[f32]) -> Vec<u32> {
        values.iter().map(|v| v.to_bits()).collect()
    }

    fn floats(values: &[u32]) -> Vec<f32> {
        values.iter().map(|v| f32::from_bits(*v)).collect()
    }

    const MAT2: Shape = Shape::new(Scalar::Float, 2, 2);
    const VEC2: Shape = Shape::vector(Scalar::Float, 2);

    #[test]
    fn matrices_multiply_as_in_mathematics() {
        // Columns (1, 2) and (3, 4).
        let (m, v) = (bits(&[1.0, 2.0, 3.0, 4.0]), bits(&[5.0, 6.0]));
        let of = |a, b| floats(&binary(Binary::MatrixMul, a, b).unwrap());
        assert_eq!(of((MAT2, &m), (VEC2, &v)), [23.0, 34.0]);
        assert_eq!(of((VEC2, &v), (MAT2, &m)), [17.0, 39.0]);
        assert_eq!(of((MAT2, &m), (MAT2, &m)), [7.0, 10.0, 15.0, 22.0]);
    }

    #[test]
    fn a_matrix_times_its_inverse_is_one() {
        let shape = Shape::new(Scalar::Float, 3, 3);
        let m = bits(&[2.0, 0.0, 1.0, -1.0, 3.0, 0.0, 4.0, 1.0, 1.0]);
        let inverse = call(Function::Math(Math::Inverse), &[(shape, &m)], shape).unwrap();
        let one = floats(&binary(Binary::MatrixMul, (shape, &m), (shape, &inverse)).unwrap());
        for (i, v) in one.iter().enumerate() {
            assert!((v - f32::from(i % 4 == 0)).abs() < 1e-5, "{one:?}");
        }
    }

    #[test]
    fn small_functions_give_known_results() {
        let int = Shape::vector(Scalar::Int, 1);
        let one = |m, v: u32| call(Function::Math(m), &[(int, &[v])], int).unwrap()[0] as i32;
        assert_eq!(
            (one(Math::FindMsb, 0), one(Math::FindMsb, 8), one(Math::FindMsb, -1i32 as u32)),
            (-1, 3, -1)
        );
        assert_eq!((one(Math::FindLsb, 0), one(Math::FindLsb, 8)), (-1, 3));
        assert_eq!(binary(Binary::Div, (int, &[1]), (int, &[0])), None);
        assert_eq!(convert((-1.5f32).to_bits(), Scalar::Float, Scalar::Int) as i32, -1);
        assert_eq!(resize(MAT2, (Shape::new(Scalar::Float, 3, 3), &bits(&[1.0; 9]))), bits(&[1.0; 4]));
    }
}
