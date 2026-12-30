//! Expressions.

use naga::{
    BinaryOperator as Op, Expression, Literal, RelationalFunction, ScalarKind, TypeInner, UnaryOperator,
};

use super::pointer::{Base, Pointer};
use super::{E, Made, Translator, Value};
use crate::soft::shader::code::{One, Reg, Step, TRUE, Two};

fn literal(l: &Literal) -> Made<u32> {
    Ok(match l {
        Literal::F32(v) => v.to_bits(),
        Literal::U32(v) => *v,
        Literal::I32(v) => *v as u32,
        Literal::Bool(v) => {
            if *v {
                TRUE
            } else {
                0
            }
        }
        Literal::AbstractInt(v) => *v as u32,
        Literal::AbstractFloat(v) => (*v as f32).to_bits(),
        other => return Err(format!("the number {other:?} has more than 32 bits")),
    })
}

impl Translator<'_> {
    /// Computes an expression where it stands, and keeps the result.
    pub(super) fn emit(&mut self, e: E) -> Made<()> {
        let value = self.compute(e)?;
        self.here_mut().values.insert(e, value);
        Ok(())
    }

    /// The value of an expression that was computed before, or that is known without a computation.
    pub(super) fn value(&mut self, e: E) -> Made<Value> {
        if let Some(known) = self.here().values.get(&e) {
            return Ok(known.clone());
        }
        let value = self.compute(e)?;
        // These are the same wherever they stand.
        if matches!(self.here().function.expressions[e], Expression::Literal(_) | Expression::ZeroValue(_)) {
            self.here_mut().values.insert(e, value.clone());
        }
        Ok(value)
    }

    pub(super) fn numbers(&mut self, e: E) -> Made<Vec<Reg>> {
        match self.value(e)? {
            Value::Numbers(all) => Ok(all),
            other => Err(format!("{other:?} is no number")),
        }
    }

    /// The numbers of an expression of the module that is known.
    pub(super) fn known(&mut self, e: E) -> Made<Vec<Reg>> {
        let module = self.module;
        match &module.global_expressions[e] {
            Expression::Literal(l) => Ok(vec![self.constant(literal(l)?)]),
            Expression::ZeroValue(ty) => {
                let zero = self.constant(0);
                Ok(vec![zero; self.size(*ty) as usize])
            }
            Expression::Constant(c) => self.known(module.constants[*c].init),
            Expression::Compose { components, .. } => {
                let mut out = Vec::new();
                for c in components {
                    out.extend(self.known(*c)?);
                }
                Ok(out)
            }
            Expression::Splat { size, value } => Ok(vec![self.known(*value)?[0]; *size as usize]),
            Expression::Bitcast { expr, .. } => self.known(*expr),
            other => Err(format!("{other:?} is not known before the shader runs")),
        }
    }

    fn each(&mut self, step: One, a: &[Reg]) -> Vec<Reg> {
        a.iter().map(|a| self.one(step, *a)).collect()
    }

    /// Computes with the numbers of two values. One of them can have a single number for all of the other.
    pub(super) fn pairs(&mut self, step: Two, a: &[Reg], b: &[Reg]) -> Vec<Reg> {
        let at = |list: &[Reg], i: usize| if list.len() == 1 { list[0] } else { list[i] };
        (0..a.len().max(b.len())).map(|i| self.two(step, at(a, i), at(b, i))).collect()
    }

    /// Joins several into one.
    pub(super) fn fold(&mut self, step: Two, all: &[Reg]) -> Reg {
        all[1..].iter().fold(all[0], |a, b| self.two(step, a, *b))
    }

    fn compute(&mut self, e: E) -> Made<Value> {
        let function = self.here().function;
        Ok(Value::Numbers(match &function.expressions[e] {
            Expression::Literal(l) => vec![self.constant(literal(l)?)],
            Expression::ZeroValue(ty) => {
                let zero = self.constant(0);
                vec![zero; self.size(*ty) as usize]
            }
            Expression::Constant(c) => self.known(self.module.constants[*c].init)?,
            Expression::GlobalVariable(v) => return self.global(*v),
            Expression::LocalVariable(v) => {
                let base = self.here().locals.get(v).cloned().ok_or("a variable has no place")?;
                let count = match &base {
                    Base::Registers(all) => all.len() as u32,
                    Base::Memory { count, .. } => *count,
                    _ => 0,
                };
                return Ok(Value::Pointer(Pointer { base, offset: 0, index: None, count }));
            }
            Expression::FunctionArgument(n) => {
                return self.here().arguments.get(*n as usize).cloned().ok_or("too few arguments".into());
            }
            Expression::Compose { components, .. } => {
                let mut out = Vec::new();
                for c in components {
                    out.extend(self.numbers(*c)?);
                }
                out
            }
            Expression::Splat { size, value } => vec![self.numbers(*value)?[0]; *size as usize],
            Expression::Swizzle { size, vector, pattern } => {
                let all = self.numbers(*vector)?;
                pattern[..*size as usize].iter().map(|c| all[*c as usize]).collect()
            }
            Expression::AccessIndex { base, index } => return self.part(*base, *index),
            Expression::Access { base, index } => return self.counted_part(*base, *index),
            Expression::Load { pointer } => match self.value(*pointer)? {
                Value::Pointer(p) => self.load(&p),
                other => return Ok(other),
            },
            Expression::Unary { op, expr } => {
                let kind = self.kind(*expr);
                let a = self.numbers(*expr)?;
                let step = match (op, kind) {
                    (UnaryOperator::Negate, ScalarKind::Float) => One::Neg,
                    (UnaryOperator::Negate, _) => One::INeg,
                    _ => One::Not,
                };
                self.each(step, &a)
            }
            Expression::Binary { op, left, right } => self.binary(*op, *left, *right)?,
            Expression::Select { condition, accept, reject } => {
                let (c, a, r) = (self.numbers(*condition)?, self.numbers(*accept)?, self.numbers(*reject)?);
                let one = |i: usize| if c.len() == 1 { c[0] } else { c[i] };
                (0..a.len()).map(|i| self.select(one(i), a[i], r[i])).collect()
            }
            Expression::Derivative { axis, expr, .. } => {
                let a = self.numbers(*expr)?;
                match axis {
                    naga::DerivativeAxis::X => self.each(One::SlopeX, &a),
                    naga::DerivativeAxis::Y => self.each(One::SlopeY, &a),
                    naga::DerivativeAxis::Width => {
                        let (x, y) = (self.each(One::SlopeX, &a), self.each(One::SlopeY, &a));
                        let (x, y) = (self.each(One::Abs, &x), self.each(One::Abs, &y));
                        self.pairs(Two::Add, &x, &y)
                    }
                }
            }
            Expression::Relational { fun, argument } => {
                let a = self.numbers(*argument)?;
                match fun {
                    RelationalFunction::All => vec![self.fold(Two::And, &a)],
                    RelationalFunction::Any => vec![self.fold(Two::Or, &a)],
                    RelationalFunction::IsNan => a.iter().map(|a| self.two(Two::NotEqual, *a, *a)).collect(),
                    RelationalFunction::IsInf => {
                        let infinite = self.float(f32::INFINITY);
                        let a = self.each(One::Abs, &a);
                        self.pairs(Two::Equal, &a, &[infinite])
                    }
                }
            }
            Expression::Math { fun, arg, arg1, arg2, arg3 } => {
                self.math(*fun, *arg, [*arg1, *arg2, *arg3])?
            }
            Expression::Bitcast { expr, .. } => self.numbers(*expr)?,
            Expression::As { expr, target } => self.convert(*expr, target.kind)?,
            Expression::ArrayLength(pointer) => {
                let Value::Pointer(Pointer { base: Base::Buffer(buffer), offset, .. }) =
                    self.value(*pointer)?
                else {
                    return Err("only a buffer can be asked for its length".into());
                };
                let to = self.register();
                self.step(Step::BufferSize { to, buffer });
                let by = self.register();
                self.step(Step::Shift { step: Two::ShiftRightUint, to: by, a: to, by: 2 });
                let skipped = self.constant(offset);
                vec![self.two(Two::ISub, by, skipped)]
            }
            Expression::ImageSample { .. } | Expression::ImageLoad { .. } | Expression::ImageQuery { .. } => {
                self.look(&function.expressions[e], e)?
            }
            other => return Err(format!("the expression {other:?} is not written")),
        }))
    }

    fn convert(&mut self, expr: E, to: ScalarKind) -> Made<Vec<Reg>> {
        use ScalarKind as K;
        let from = self.kind(expr);
        let a = self.numbers(expr)?;
        let one = if to == K::Float { self.float(1.0) } else { self.constant(1) };
        let step = match (from, to) {
            (K::Bool, K::Bool) => return Ok(a),
            (K::Bool, _) => return Ok(self.pairs(Two::And, &a, &[one])),
            (K::Float, K::Bool) => {
                let zero = self.constant(0);
                return Ok(self.pairs(Two::NotEqual, &a, &[zero]));
            }
            (_, K::Bool) => {
                let zero = self.constant(0);
                return Ok(self.pairs(Two::INotEqual, &a, &[zero]));
            }
            (K::Float, K::Sint) => One::ToInt,
            (K::Float, K::Uint) => One::ToUint,
            (K::Sint, K::Float) => One::FromInt,
            (K::Uint, K::Float) => One::FromUint,
            _ => return Ok(a),
        };
        Ok(self.each(step, &a))
    }

    fn binary(&mut self, op: Op, left: E, right: E) -> Made<Vec<Reg>> {
        let kind = self.kind(left);
        let shapes = (self.inner(left).clone(), self.inner(right).clone());
        let (a, b) = (self.numbers(left)?, self.numbers(right)?);
        if op == Op::Multiply
            && let Some(product) = self.matrix_product(&shapes, &a, &b)
        {
            return Ok(product);
        }
        let is_float = kind == ScalarKind::Float;
        let signed = kind == ScalarKind::Sint;
        let choose = |float, int, uint| if is_float { float } else { [uint, int][usize::from(signed)] };
        let (step, turned) = match op {
            Op::Add => (choose(Two::Add, Two::IAdd, Two::IAdd), false),
            Op::Subtract => (choose(Two::Sub, Two::ISub, Two::ISub), false),
            Op::Multiply => (choose(Two::Mul, Two::IMul, Two::IMul), false),
            Op::Divide => (choose(Two::Div, Two::IDiv, Two::UDiv), false),
            Op::Modulo => (choose(Two::Rem, Two::IRem, Two::URem), false),
            Op::Equal => (choose(Two::Equal, Two::IEqual, Two::IEqual), false),
            Op::NotEqual => (choose(Two::NotEqual, Two::INotEqual, Two::INotEqual), false),
            Op::Less => (choose(Two::Less, Two::ILess, Two::ULess), false),
            Op::LessEqual => (choose(Two::LessEqual, Two::ILessEqual, Two::ULessEqual), false),
            Op::Greater => (choose(Two::Less, Two::ILess, Two::ULess), true),
            Op::GreaterEqual => (choose(Two::LessEqual, Two::ILessEqual, Two::ULessEqual), true),
            Op::And | Op::LogicalAnd => (Two::And, false),
            Op::InclusiveOr | Op::LogicalOr => (Two::Or, false),
            Op::ExclusiveOr => (Two::Xor, false),
            Op::ShiftLeft => (Two::ShiftLeft, false),
            Op::ShiftRight if signed => (Two::ShiftRightInt, false),
            Op::ShiftRight => (Two::ShiftRightUint, false),
        };
        Ok(if turned { self.pairs(step, &b, &a) } else { self.pairs(step, &a, &b) })
    }

    /// A product with a matrix, whose columns lie one after the other. None when both have no columns.
    fn matrix_product(&mut self, shapes: &(TypeInner, TypeInner), a: &[Reg], b: &[Reg]) -> Option<Vec<Reg>> {
        let rows_of = |t: &TypeInner| match t {
            TypeInner::Matrix { rows, .. } => Some(*rows as usize),
            _ => None,
        };
        let is_vector = |t: &TypeInner| matches!(t, TypeInner::Vector { .. });
        match (rows_of(&shapes.0), rows_of(&shapes.1)) {
            (Some(rows), Some(others)) => {
                let columns = b.chunks(others).map(|v| self.weighted(a, rows, v)).collect::<Vec<_>>();
                Some(columns.concat())
            }
            (Some(rows), None) if is_vector(&shapes.1) => Some(self.weighted(a, rows, b)),
            // A row vector: one product with each column.
            (None, Some(rows)) if is_vector(&shapes.0) => {
                Some(b.chunks(rows).map(|column| self.dot(a, column)).collect())
            }
            _ => None,
        }
    }

    /// The sum of the columns of a matrix, each multiplied by a number of the vector.
    fn weighted(&mut self, matrix: &[Reg], rows: usize, vector: &[Reg]) -> Vec<Reg> {
        let mut sum: Option<Vec<Reg>> = None;
        for (column, v) in matrix.chunks(rows).zip(vector) {
            let part = self.pairs(Two::Mul, column, &[*v]);
            sum = Some(match sum {
                Some(s) => self.pairs(Two::Add, &s, &part),
                None => part,
            });
        }
        sum.unwrap_or_default()
    }

    pub(super) fn dot(&mut self, a: &[Reg], b: &[Reg]) -> Reg {
        let parts = self.pairs(Two::Mul, a, b);
        self.fold(Two::Add, &parts)
    }
}
