//! Functions of mathematics.

use naga::{MathFunction as M, ScalarKind};

use super::{E, Made, Translator};
use crate::soft::shader::code::{One, Reg, Two};

impl Translator<'_> {
    fn all(&mut self, step: One, a: &[Reg]) -> Vec<Reg> {
        a.iter().map(|a| self.one(step, *a)).collect()
    }

    fn scaled(&mut self, a: &[Reg], by: f32) -> Vec<Reg> {
        let by = self.float(by);
        self.pairs(Two::Mul, a, &[by])
    }

    fn clamp(&mut self, a: &[Reg], least: &[Reg], most: &[Reg]) -> Vec<Reg> {
        let a = self.pairs(Two::Max, a, least);
        self.pairs(Two::Min, &a, most)
    }

    fn length(&mut self, a: &[Reg]) -> Reg {
        let square = self.dot(a, a);
        self.one(One::Sqrt, square)
    }

    pub(super) fn math(&mut self, fun: M, first: E, rest: [Option<E>; 3]) -> Made<Vec<Reg>> {
        let kind = self.kind(first);
        let shape = self.inner(first).clone();
        let a = self.numbers(first)?;
        let mut given = Vec::new();
        for e in rest.into_iter().flatten() {
            given.push(self.numbers(e)?);
        }
        let empty = Vec::new();
        let (b, c) = (given.first().unwrap_or(&empty).clone(), given.get(1).unwrap_or(&empty).clone());
        let is_float = kind == ScalarKind::Float;
        let signed = kind == ScalarKind::Sint;
        let choose = |float, int, uint| if is_float { float } else { [uint, int][usize::from(signed)] };
        let plain = match fun {
            M::Abs if is_float => One::Abs,
            M::Abs if signed => One::IAbs,
            M::Abs => return Ok(a),
            M::Ceil => One::Ceil,
            M::Floor => One::Floor,
            M::Round => One::Round,
            M::Trunc => One::Trunc,
            M::Sqrt => One::Sqrt,
            M::Sin => One::Sin,
            M::Cos => One::Cos,
            M::Tan => One::Tan,
            M::Asin => One::Asin,
            M::Acos => One::Acos,
            M::Atan => One::Atan,
            M::Sinh => One::Sinh,
            M::Cosh => One::Cosh,
            M::Tanh => One::Tanh,
            M::Asinh => One::Asinh,
            M::Acosh => One::Acosh,
            M::Atanh => One::Atanh,
            M::Exp => One::Exp,
            M::Exp2 => One::Exp2,
            M::Log => One::Log,
            M::Log2 => One::Log2,
            M::CountOneBits => One::CountOnes,
            M::ReverseBits => One::ReverseBits,
            M::FirstTrailingBit => One::FirstLow,
            M::FirstLeadingBit if signed => One::FirstHighInt,
            M::FirstLeadingBit => One::FirstHighUint,
            _ => return self.other_math(fun, &a, &b, &c, &given, &shape, choose),
        };
        Ok(self.all(plain, &a))
    }

    #[allow(clippy::too_many_arguments)] // One call, which has read them all.
    fn other_math(
        &mut self,
        fun: M,
        a: &[Reg],
        b: &[Reg],
        c: &[Reg],
        given: &[Vec<Reg>],
        shape: &naga::TypeInner,
        choose: impl Fn(Two, Two, Two) -> Two,
    ) -> Made<Vec<Reg>> {
        Ok(match fun {
            M::Min => self.pairs(choose(Two::Min, Two::IMin, Two::UMin), a, b),
            M::Max => self.pairs(choose(Two::Max, Two::IMax, Two::UMax), a, b),
            M::Clamp => {
                let a = self.pairs(choose(Two::Max, Two::IMax, Two::UMax), a, b);
                self.pairs(choose(Two::Min, Two::IMin, Two::UMin), &a, c)
            }
            M::Saturate => {
                let (zero, one) = (self.constant(0), self.float(1.0));
                self.clamp(a, &[zero], &[one])
            }
            M::Radians => self.scaled(a, std::f32::consts::PI / 180.0),
            M::Degrees => self.scaled(a, 180.0 / std::f32::consts::PI),
            M::Atan2 => self.pairs(Two::Atan2, a, b),
            M::Pow => self.pairs(Two::Pow, a, b),
            M::Fract => {
                let whole = self.all(One::Floor, a);
                self.pairs(Two::Sub, a, &whole)
            }
            M::Dot => {
                let product = self.pairs(choose(Two::Mul, Two::IMul, Two::IMul), a, b);
                vec![self.fold(choose(Two::Add, Two::IAdd, Two::IAdd), &product)]
            }
            M::Cross => {
                let part = |t: &mut Self, i: usize, j: usize| {
                    let (x, y) = (t.two(Two::Mul, a[i], b[j]), t.two(Two::Mul, a[j], b[i]));
                    t.two(Two::Sub, x, y)
                };
                vec![part(self, 1, 2), part(self, 2, 0), part(self, 0, 1)]
            }
            M::Length => vec![self.length(a)],
            M::Distance => {
                let d = self.pairs(Two::Sub, a, b);
                vec![self.length(&d)]
            }
            M::Normalize => {
                let length = self.length(a);
                self.pairs(Two::Div, a, &[length])
            }
            M::Sign => {
                let zero = self.constant(0);
                let less = self.pairs(choose(Two::Less, Two::ILess, Two::ULess), a, &[zero]);
                let more = self.pairs(choose(Two::Less, Two::ILess, Two::ULess), &[zero], a);
                let is_float = choose(Two::Add, Two::IAdd, Two::UMin) == Two::Add;
                let (plus, minus) = if is_float {
                    (self.float(1.0), self.float(-1.0))
                } else {
                    (self.constant(1), self.constant(u32::MAX))
                };
                let less = self.pairs(Two::And, &less, &[minus]);
                let more = self.pairs(Two::And, &more, &[plus]);
                self.pairs(Two::Or, &less, &more)
            }
            M::Fma => {
                let product = self.pairs(Two::Mul, a, b);
                self.pairs(Two::Add, &product, c)
            }
            M::Mix => {
                let way = self.pairs(Two::Sub, b, a);
                let way = self.pairs(Two::Mul, &way, c);
                self.pairs(Two::Add, a, &way)
            }
            M::Step => {
                let one = self.float(1.0);
                let reached = self.pairs(Two::LessEqual, a, b);
                self.pairs(Two::And, &reached, &[one])
            }
            M::SmoothStep => {
                let (from, all) = (self.pairs(Two::Sub, c, a), self.pairs(Two::Sub, b, a));
                let t = self.pairs(Two::Div, &from, &all);
                let (zero, one) = (self.constant(0), self.float(1.0));
                let t = self.clamp(&t, &[zero], &[one]);
                let (two, three) = (self.float(2.0), self.float(3.0));
                let twice = self.pairs(Two::Mul, &t, &[two]);
                let rest = self.pairs(Two::Sub, &[three], &twice);
                let square = self.pairs(Two::Mul, &t, &t);
                self.pairs(Two::Mul, &square, &rest)
            }
            M::InverseSqrt => {
                let root = self.all(One::Sqrt, a);
                let one = self.float(1.0);
                self.pairs(Two::Div, &[one], &root)
            }
            M::Transpose | M::Determinant => {
                let naga::TypeInner::Matrix { rows, .. } = shape else {
                    return Err("the argument is no matrix".into());
                };
                let rows = *rows as usize;
                if fun == M::Transpose {
                    (0..rows).flat_map(|r| a.iter().skip(r).step_by(rows).copied()).collect()
                } else {
                    vec![self.determinant(a, rows)]
                }
            }
            M::ExtractBits => {
                // The number of bits can be 32, which no shift can do in one step.
                let (skip, count) = (b[0], c[0]);
                let all = self.constant(32);
                let left = self.two(Two::ISub, all, count);
                let above = self.two(Two::ISub, left, skip);
                let zero = self.constant(0);
                let none = self.two(Two::IEqual, count, zero);
                let right = choose(Two::ShiftRightInt, Two::ShiftRightInt, Two::ShiftRightUint);
                a.iter()
                    .map(|a| {
                        let up = self.two(Two::ShiftLeft, *a, above);
                        let down = self.two(right, up, left);
                        self.select(none, zero, down)
                    })
                    .collect()
            }
            M::InsertBits => {
                let (skip, count) = (c[0], given.get(2).ok_or("too few arguments")?[0]);
                let (all, zero, ones) = (self.constant(32), self.constant(0), self.constant(u32::MAX));
                let left = self.two(Two::ISub, all, count);
                let low = self.two(Two::ShiftRightUint, ones, left);
                let none = self.two(Two::IEqual, count, zero);
                let low = self.select(none, zero, low);
                let place = self.two(Two::ShiftLeft, low, skip);
                a.iter()
                    .zip(b)
                    .map(|(a, b)| {
                        let new = self.two(Two::ShiftLeft, *b, skip);
                        self.select(place, new, *a)
                    })
                    .collect()
            }
            M::Pack2x16float => vec![self.pack(One::PackHalf, a, 16)],
            M::Pack2x16snorm => vec![self.pack(One::PackSnorm16, a, 16)],
            M::Pack2x16unorm => vec![self.pack(One::PackUnorm16, a, 16)],
            M::Pack4x8snorm => vec![self.pack(One::PackSnorm8, a, 8)],
            M::Pack4x8unorm => vec![self.pack(One::PackUnorm8, a, 8)],
            M::Unpack2x16float => {
                vec![self.one(One::UnpackHalfLow, a[0]), self.one(One::UnpackHalfHigh, a[0])]
            }
            M::Unpack2x16snorm => self.unpack(a[0], 2, true),
            M::Unpack2x16unorm => self.unpack(a[0], 2, false),
            M::Unpack4x8snorm => self.unpack(a[0], 4, true),
            M::Unpack4x8unorm => self.unpack(a[0], 4, false),
            other => return Err(format!("the function {other:?} is not written")),
        })
    }

    fn determinant(&mut self, a: &[Reg], n: usize) -> Reg {
        if n == 1 {
            return a[0];
        }
        let mut sum = None;
        for column in 0..n {
            // The matrix without the first row and this column.
            let rest: Vec<Reg> = (0..n)
                .filter(|c| *c != column)
                .flat_map(|c| a[c * n + 1..(c + 1) * n].iter().copied())
                .collect();
            let part = self.determinant(&rest, n - 1);
            let part = self.two(Two::Mul, a[column * n], part);
            sum = Some(match sum {
                None => part,
                Some(s) if column % 2 == 1 => self.two(Two::Sub, s, part),
                Some(s) => self.two(Two::Add, s, part),
            });
        }
        sum.unwrap_or(a[0])
    }

    fn pack(&mut self, step: One, a: &[Reg], bits: u32) -> Reg {
        let parts: Vec<Reg> = (0..)
            .zip(a)
            .map(|(i, a)| {
                let part = self.one(step, *a);
                let by = self.constant(i * bits);
                self.two(Two::ShiftLeft, part, by)
            })
            .collect();
        self.fold(Two::Or, &parts)
    }

    fn unpack(&mut self, a: Reg, count: u32, signed: bool) -> Vec<Reg> {
        let bits = 32 / count;
        let (top, scale) = (self.constant(32 - bits), 1u32 << (bits - u32::from(signed)));
        let scale = self.float(1.0 / (scale - 1) as f32);
        let least = self.float(-1.0);
        (0..count)
            .map(|i| {
                let above = self.constant(32 - bits * (i + 1));
                let up = self.two(Two::ShiftLeft, a, above);
                let shift = if signed { Two::ShiftRightInt } else { Two::ShiftRightUint };
                let number = self.two(shift, up, top);
                let number = self.one(if signed { One::FromInt } else { One::FromUint }, number);
                let number = self.two(Two::Mul, number, scale);
                if signed { self.two(Two::Max, number, least) } else { number }
            })
            .collect()
    }
}
