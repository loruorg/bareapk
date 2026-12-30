//! Functions of the language on numbers.

use naga::{
    BinaryOperator as Op, DerivativeAxis, DerivativeControl, Expression, MathFunction as M,
    RelationalFunction,
};

use super::Lowered;
use super::function::{H, Writer};
use crate::glsl::builtin::{Function, Math};
use crate::glsl::tree::Expr;
use crate::glsl::types::{Scalar, Shape, Type};

impl Writer<'_, '_> {
    pub fn builtin(&mut self, f: Function, args: &[Expr], result: &Type) -> Lowered<Option<H>> {
        match f {
            Function::Math(math) => self.mathematics(math, args, result),
            Function::Texture(call) => self.texture(call, args, result).map(Some),
            _ => self.special(f, args, result),
        }
    }

    fn mathematics(&mut self, math: Math, args: &[Expr], result: &Type) -> Lowered<Option<H>> {
        let shapes: Vec<Shape> = args.iter().filter_map(Expr::shape).collect();
        let shape = shapes[0];
        if matches!(math, Math::Modf | Math::Frexp | Math::AddCarry | Math::SubBorrow | Math::MulExtended) {
            return self.with_outputs(math, args, shape);
        }
        let mut v = args.iter().map(|a| self.value(a)).collect::<Lowered<Vec<_>>>()?;
        // One number stands for all components.
        let rows = shapes.iter().map(|s| s.rows).max().unwrap_or(1);
        let alone = matches!(math, Math::Refract | Math::BitfieldExtract | Math::BitfieldInsert)
            || shapes.iter().any(|s| s.is_matrix())
            || math == Math::OuterProduct;
        if !alone {
            for (value, s) in v.iter_mut().zip(&shapes) {
                if s.rows < rows {
                    *value = self.splat(*value, rows);
                }
            }
        }
        let wide = shape.rows > 1;
        let simple = match math {
            Math::Radians => M::Radians,
            Math::Degrees => M::Degrees,
            Math::Sin => M::Sin,
            Math::Cos => M::Cos,
            Math::Tan => M::Tan,
            Math::Asin => M::Asin,
            Math::Acos => M::Acos,
            Math::Atan => M::Atan,
            Math::Atan2 => M::Atan2,
            Math::Sinh => M::Sinh,
            Math::Cosh => M::Cosh,
            Math::Tanh => M::Tanh,
            Math::Asinh => M::Asinh,
            Math::Acosh => M::Acosh,
            Math::Atanh => M::Atanh,
            Math::Pow => M::Pow,
            Math::Exp => M::Exp,
            Math::Log => M::Log,
            Math::Exp2 => M::Exp2,
            Math::Log2 => M::Log2,
            Math::Sqrt => M::Sqrt,
            Math::InverseSqrt => M::InverseSqrt,
            Math::Abs => M::Abs,
            Math::Sign => M::Sign,
            Math::Floor => M::Floor,
            Math::Ceil => M::Ceil,
            Math::Trunc => M::Trunc,
            Math::Round => M::Round,
            Math::Fract => M::Fract,
            Math::Min => M::Min,
            Math::Max => M::Max,
            Math::Clamp => M::Clamp,
            Math::Mix => M::Mix,
            Math::Step => M::Step,
            Math::SmoothStep => M::SmoothStep,
            Math::Fma => M::Fma,
            Math::Cross => M::Cross,
            Math::Transpose => M::Transpose,
            Math::Determinant => M::Determinant,
            Math::PackSnorm2x16 => M::Pack2x16snorm,
            Math::PackUnorm2x16 => M::Pack2x16unorm,
            Math::PackHalf2x16 => M::Pack2x16float,
            Math::PackUnorm4x8 => M::Pack4x8unorm,
            Math::PackSnorm4x8 => M::Pack4x8snorm,
            Math::UnpackSnorm2x16 => M::Unpack2x16snorm,
            Math::UnpackUnorm2x16 => M::Unpack2x16unorm,
            Math::UnpackHalf2x16 => M::Unpack2x16float,
            Math::UnpackUnorm4x8 => M::Unpack4x8unorm,
            Math::UnpackSnorm4x8 => M::Unpack4x8snorm,
            Math::BitfieldReverse => M::ReverseBits,
            Math::Length if wide => M::Length,
            Math::Dot if wide => M::Dot,
            Math::Distance if wide => M::Distance,
            Math::Normalize if wide => M::Normalize,
            _ => return self.composed(math, &v, &shapes, result).map(Some),
        };
        if simple == M::Determinant && shape.rows == 1 {
            return Ok(Some(v[0]));
        }
        Ok(Some(self.math(simple, &v)))
    }

    /// The product of two vectors of any size, also of one number.
    fn dot(&mut self, a: H, b: H, wide: bool) -> H {
        if wide { self.math(M::Dot, &[a, b]) } else { self.binary(Op::Multiply, a, b) }
    }

    /// Functions that `naga` does not have as they are.
    fn composed(&mut self, math: Math, v: &[H], shapes: &[Shape], result: &Type) -> Lowered<H> {
        let shape = shapes[0];
        let wide = shape.rows > 1;
        let compare = |op| Some(op);
        let comparison = match math {
            Math::LessThan => compare(Op::Less),
            Math::LessThanEqual => compare(Op::LessEqual),
            Math::GreaterThan => compare(Op::Greater),
            Math::GreaterThanEqual => compare(Op::GreaterEqual),
            Math::Equal => compare(Op::Equal),
            Math::NotEqual => compare(Op::NotEqual),
            _ => None,
        };
        if let Some(op) = comparison {
            return Ok(self.binary(op, v[0], v[1]));
        }
        Ok(match math {
            Math::Mod => {
                let ratio = self.binary(Op::Divide, v[0], v[1]);
                let whole = self.math(M::Floor, &[ratio]);
                let part = self.binary(Op::Multiply, v[1], whole);
                self.binary(Op::Subtract, v[0], part)
            }
            Math::Choose => self.push(Expression::Select { condition: v[2], accept: v[1], reject: v[0] }),
            Math::IsNan | Math::IsInf => {
                // Systems may think that all numbers are finite, so the bits decide.
                let word = shape.with_scalar(Scalar::Uint);
                let ty = self.m.ty(&Type::Value(word));
                let bits = self.push(Expression::Bitcast { expr: v[0], ty });
                let all = |w: &mut Self, v: u32| w.constant(&Type::Value(word), &vec![v; word.components()]);
                let mask = all(self, 0x7fff_ffff);
                let bits = self.binary(Op::And, bits, mask);
                let infinite = all(self, 0x7f80_0000);
                let op = if math == Math::IsNan { Op::Greater } else { Op::Equal };
                self.binary(op, bits, infinite)
            }
            Math::Ldexp => {
                // In two steps, because the power alone can be too large.
                let two = self.int(2);
                let two = self.splat(two, shape.rows);
                let half = self.binary(Op::Divide, v[1], two);
                let rest = self.binary(Op::Subtract, v[1], half);
                let mut value = v[0];
                for part in [half, rest] {
                    let part = self.convert(part, naga::Scalar::F32);
                    let power = self.math(M::Exp2, &[part]);
                    let power = self.math(M::Round, &[power]);
                    let small = self.math(M::Exp2, &[part]);
                    let zero = self.m.ty(&Type::Value(shape));
                    let zero = self.push(Expression::ZeroValue(zero));
                    let condition = self.binary(Op::Less, part, zero);
                    let power = self.push(Expression::Select { condition, accept: small, reject: power });
                    value = self.binary(Op::Multiply, value, power);
                }
                value
            }
            Math::Bits => {
                let ty = self.m.ty(result);
                self.push(Expression::Bitcast { expr: v[0], ty })
            }
            Math::Length => self.math(M::Abs, &[v[0]]),
            Math::Distance => {
                let d = self.binary(Op::Subtract, v[0], v[1]);
                self.math(M::Abs, &[d])
            }
            Math::Dot => self.binary(Op::Multiply, v[0], v[1]),
            Math::Normalize => self.math(M::Sign, &[v[0]]),
            Math::FaceForward => {
                let d = self.dot(v[2], v[1], wide);
                let zero = self.float(0.0);
                let condition = self.binary(Op::Less, d, zero);
                let away = self.push(Expression::Unary { op: naga::UnaryOperator::Negate, expr: v[0] });
                self.push(Expression::Select { condition, accept: v[0], reject: away })
            }
            Math::Reflect => {
                let d = self.dot(v[1], v[0], wide);
                let two = self.float(2.0);
                let d = self.binary(Op::Multiply, d, two);
                let part = self.binary(Op::Multiply, v[1], d);
                self.binary(Op::Subtract, v[0], part)
            }
            Math::Refract => self.refract(v[0], v[1], v[2], shape),
            Math::MatrixCompMult => {
                let columns = (0..shape.columns).map(|i| {
                    let column =
                        |w: &mut Self, base| w.push(Expression::AccessIndex { base, index: i.into() });
                    let (a, b) = (column(self, v[0]), column(self, v[1]));
                    self.binary(Op::Multiply, a, b)
                });
                let columns = columns.collect();
                self.compose(shape, columns)
            }
            Math::OuterProduct => {
                let columns = (0..shapes[1].rows).map(|i| {
                    let part = self.push(Expression::AccessIndex { base: v[1], index: i.into() });
                    self.binary(Op::Multiply, v[0], part)
                });
                let columns = columns.collect();
                self.compose(Shape::new(Scalar::Float, shapes[1].rows, shape.rows), columns)
            }
            Math::Inverse => self.inverse(v[0], shape),
            Math::Any => self.push(Expression::Relational { fun: RelationalFunction::Any, argument: v[0] }),
            Math::All => self.push(Expression::Relational { fun: RelationalFunction::All, argument: v[0] }),
            Math::Not => self.push(Expression::Unary { op: naga::UnaryOperator::LogicalNot, expr: v[0] }),
            Math::BitCount | Math::FindLsb | Math::FindMsb => {
                let fun = match math {
                    Math::BitCount => M::CountOneBits,
                    Math::FindLsb => M::FirstTrailingBit,
                    _ => M::FirstLeadingBit,
                };
                let value = self.math(fun, v);
                if shape.scalar == Scalar::Int { value } else { self.convert(value, naga::Scalar::I32) }
            }
            Math::BitfieldExtract | Math::BitfieldInsert => {
                let mut args = v.to_vec();
                let from = args.len() - 2;
                for a in &mut args[from..] {
                    *a = self.convert(*a, naga::Scalar::U32);
                }
                self.math(if from == 1 { M::ExtractBits } else { M::InsertBits }, &args)
            }
            Math::Dfdx | Math::Dfdy | Math::Fwidth => {
                let axis = match math {
                    Math::Dfdx => DerivativeAxis::X,
                    Math::Dfdy => DerivativeAxis::Y,
                    _ => DerivativeAxis::Width,
                };
                self.push(Expression::Derivative { axis, ctrl: DerivativeControl::None, expr: v[0] })
            }
            _ => return Err(format!("the function {math:?} is not written")),
        })
    }

    fn refract(&mut self, i: H, n: H, eta: H, shape: Shape) -> H {
        let d = self.dot(n, i, shape.rows > 1);
        let one = self.float(1.0);
        let zero = self.float(0.0);
        let square = self.binary(Op::Multiply, d, d);
        let sine = self.binary(Op::Subtract, one, square);
        let eta_square = self.binary(Op::Multiply, eta, eta);
        let part = self.binary(Op::Multiply, eta_square, sine);
        let k = self.binary(Op::Subtract, one, part);
        let none = self.binary(Op::Less, k, zero);
        let safe = self.math(M::Max, &[k, zero]);
        let root = self.math(M::Sqrt, &[safe]);
        let factor = self.binary(Op::Multiply, eta, d);
        let factor = self.binary(Op::Add, factor, root);
        let a = self.binary(Op::Multiply, i, eta);
        let b = self.binary(Op::Multiply, n, factor);
        let bent = self.binary(Op::Subtract, a, b);
        let ty = self.m.ty(&Type::Value(shape));
        let nothing = self.push(Expression::ZeroValue(ty));
        self.push(Expression::Select { condition: none, accept: nothing, reject: bent })
    }

    /// The matrix of the minors, divided by the determinant.
    fn inverse(&mut self, m: H, shape: Shape) -> H {
        let n = shape.rows as usize;
        let mut cells = vec![vec![m; n]; n];
        for (c, column) in cells.iter_mut().enumerate() {
            let base = self.push(Expression::AccessIndex { base: m, index: c as u32 });
            for (r, cell) in column.iter_mut().enumerate() {
                *cell = self.push(Expression::AccessIndex { base, index: r as u32 });
            }
        }
        let determinant = self.math(M::Determinant, &[m]);
        let one = self.float(1.0);
        let scale = self.binary(Op::Divide, one, determinant);
        let mut columns = Vec::new();
        for c in 0..n {
            let mut parts = Vec::new();
            for r in 0..n {
                // Without row `c` and column `r`.
                let rows: Vec<_> = (0..n).filter(|i| *i != c).collect();
                let others: Vec<_> = (0..n).filter(|i| *i != r).collect();
                let minor = self.minor(&cells, &others, &rows);
                let minor = if (c + r) % 2 == 0 {
                    minor
                } else {
                    self.push(Expression::Unary { op: naga::UnaryOperator::Negate, expr: minor })
                };
                parts.push(minor);
            }
            let column = self.compose(Shape::vector(Scalar::Float, shape.rows), parts);
            columns.push(self.binary(Op::Multiply, column, scale));
        }
        self.compose(shape, columns)
    }

    fn minor(&mut self, cells: &[Vec<H>], columns: &[usize], rows: &[usize]) -> H {
        if let ([c], [r]) = (columns, rows) {
            return cells[*c][*r];
        }
        let mut sum = None;
        for (i, c) in columns.iter().enumerate() {
            let others: Vec<_> = columns.iter().copied().filter(|o| o != c).collect();
            let inner = self.minor(cells, &others, &rows[1..]);
            let part = self.binary(Op::Multiply, cells[*c][rows[0]], inner);
            sum = Some(match sum {
                None => part,
                Some(sum) => self.binary(if i % 2 == 0 { Op::Add } else { Op::Subtract }, sum, part),
            });
        }
        sum.unwrap_or(cells[0][0])
    }

    /// Functions that write a second result into an argument.
    fn with_outputs(&mut self, math: Math, args: &[Expr], shape: Shape) -> Lowered<Option<H>> {
        let a = self.value(&args[0])?;
        let ty = Type::Value(shape);
        let (result, outputs) = match math {
            Math::Modf => {
                let whole = self.math(M::Trunc, &[a]);
                (Some(self.binary(Op::Subtract, a, whole)), vec![whole])
            }
            Math::Frexp => {
                let (value, exponent) = self.frexp(a, shape);
                (Some(value), vec![exponent])
            }
            Math::AddCarry => {
                let b = self.value(&args[1])?;
                let sum = self.binary(Op::Add, a, b);
                let over = self.binary(Op::Less, sum, a);
                (Some(sum), vec![self.convert(over, naga::Scalar::U32)])
            }
            Math::SubBorrow => {
                let b = self.value(&args[1])?;
                let under = self.binary(Op::Less, a, b);
                (Some(self.binary(Op::Subtract, a, b)), vec![self.convert(under, naga::Scalar::U32)])
            }
            _ => {
                let b = self.value(&args[1])?;
                let low = self.binary(Op::Multiply, a, b);
                (None, vec![self.high_product(a, b, shape), low])
            }
        };
        let first = args.len() - outputs.len();
        for (arg, value) in args[first..].iter().zip(outputs) {
            let spot = self.spot(arg)?.ok_or("an argument has no place")?;
            self.store_spot(&spot, &arg.ty, value)?;
        }
        let _ = ty;
        Ok(result)
    }

    fn frexp(&mut self, a: H, shape: Shape) -> (H, H) {
        let (word, int) = (shape.with_scalar(Scalar::Uint), shape.with_scalar(Scalar::Int));
        let count = shape.components();
        let words = |w: &mut Self, v: u32| w.constant(&Type::Value(word), &vec![v; count]);
        let word_type = self.m.ty(&Type::Value(word));
        let bits = self.push(Expression::Bitcast { expr: a, ty: word_type });
        let shift = words(self, 23);
        let exponent = self.binary(Op::ShiftRight, bits, shift);
        let mask = words(self, 0xff);
        let exponent = self.binary(Op::And, exponent, mask);
        let exponent = self.convert(exponent, naga::Scalar::I32);
        let bias = self.constant(&Type::Value(int), &vec![126; count]);
        let exponent = self.binary(Op::Subtract, exponent, bias);
        let mask = words(self, 0x807f_ffff);
        let fraction = self.binary(Op::And, bits, mask);
        let half = words(self, 0x3f00_0000);
        let fraction = self.binary(Op::InclusiveOr, fraction, half);
        let float_type = self.m.ty(&Type::Value(shape));
        let fraction = self.push(Expression::Bitcast { expr: fraction, ty: float_type });
        let zero = self.push(Expression::ZeroValue(float_type));
        let is_zero = self.binary(Op::Equal, a, zero);
        let int_type = self.m.ty(&Type::Value(int));
        let no_exponent = self.push(Expression::ZeroValue(int_type));
        (
            self.push(Expression::Select { condition: is_zero, accept: a, reject: fraction }),
            self.push(Expression::Select { condition: is_zero, accept: no_exponent, reject: exponent }),
        )
    }

    /// The upper half of a product with 64 bits, from products of halves.
    fn high_product(&mut self, a: H, b: H, shape: Shape) -> H {
        let word = Type::Value(shape.with_scalar(Scalar::Uint));
        let signed = shape.scalar == Scalar::Int;
        let ty = self.m.ty(&word);
        let cast = |w: &mut Self, v| if signed { w.push(Expression::Bitcast { expr: v, ty }) } else { v };
        let (x, y) = (cast(self, a), cast(self, b));
        let count = shape.components();
        let mask = self.constant(&word, &vec![0xffff; count]);
        let half = self.constant(&word, &vec![16; count]);
        let split = |w: &mut Self, v| (w.binary(Op::And, v, mask), w.binary(Op::ShiftRight, v, half));
        let ((x0, x1), (y0, y1)) = (split(self, x), split(self, y));
        let low = self.binary(Op::Multiply, x0, y0);
        let mid = self.binary(Op::Multiply, x1, y0);
        let mid2 = self.binary(Op::Multiply, x0, y1);
        let high = self.binary(Op::Multiply, x1, y1);
        let (_, low_top) = split(self, low);
        let sum = self.binary(Op::Add, mid, low_top);
        let (sum_low, sum_high) = split(self, sum);
        let sum = self.binary(Op::Add, sum_low, mid2);
        let (_, carry) = split(self, sum);
        let high = self.binary(Op::Add, high, sum_high);
        let mut high = self.binary(Op::Add, high, carry);
        if !signed {
            return high;
        }
        // A negative number counts as one that is 2^32 larger. That takes the other factor too often.
        let zero_type = self.m.ty(&Type::Value(shape));
        let zero = self.push(Expression::ZeroValue(zero_type));
        let nothing = self.push(Expression::ZeroValue(ty));
        for (factor, other) in [(a, y), (b, x)] {
            let condition = self.binary(Op::Less, factor, zero);
            let extra = self.push(Expression::Select { condition, accept: other, reject: nothing });
            high = self.binary(Op::Subtract, high, extra);
        }
        self.push(Expression::Bitcast { expr: high, ty: zero_type })
    }
}
