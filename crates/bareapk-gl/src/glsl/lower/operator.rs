//! Operators between two values.

use naga::{BinaryOperator as Op, Expression, RelationalFunction, Statement};

use super::Lowered;
use super::function::{H, Writer};
use super::memory::member_index;
use crate::glsl::tree::{Binary, Expr};
use crate::glsl::types::{Scalar, Shape, Type};

impl Writer<'_, '_> {
    pub fn binary_value(&mut self, op: Binary, a: &Expr, b: &Expr) -> Lowered<H> {
        if matches!(op, Binary::LogicalAnd | Binary::LogicalOr) && !b.is_pure() {
            // The right side runs only when the left one does not decide.
            let result = self.local(&Type::BOOL);
            let left = self.value(a)?;
            self.store(result, left);
            let run = self.inner(|w| {
                let value = w.value(b)?;
                w.store(result, value);
                Ok(())
            })?;
            let empty = self.inner(|_| Ok(()))?;
            let (accept, reject) = if op == Binary::LogicalAnd { (run, empty) } else { (empty, run) };
            self.statement(Statement::If { condition: left, accept, reject });
            return Ok(self.load(result));
        }
        let left = self.value(a)?;
        let right = self.value(b)?;
        self.operate(op, (left, &a.ty), (right, &b.ty))
    }

    /// Works with two values that exist already.
    pub fn operate(&mut self, op: Binary, (a, left): (H, &Type), (b, right): (H, &Type)) -> Lowered<H> {
        if matches!(op, Binary::Equal | Binary::NotEqual) {
            let same = self.same(left, a, b);
            return Ok(if op == Binary::Equal {
                same
            } else {
                self.push(Expression::Unary { op: naga::UnaryOperator::LogicalNot, expr: same })
            });
        }
        let (Some(x), Some(y)) = (left.shape(), right.shape()) else {
            return Err(format!("an operator got a {left} and a {right}"));
        };
        let direct = match op {
            Binary::MatrixMul => Op::Multiply,
            Binary::Add => Op::Add,
            Binary::Sub => Op::Subtract,
            Binary::Mul => Op::Multiply,
            Binary::Div => Op::Divide,
            Binary::Rem => Op::Modulo,
            Binary::Shl => Op::ShiftLeft,
            Binary::Shr => Op::ShiftRight,
            Binary::And => Op::And,
            Binary::Or => Op::InclusiveOr,
            Binary::Xor => Op::ExclusiveOr,
            Binary::Less => Op::Less,
            Binary::LessEqual => Op::LessEqual,
            Binary::Greater => Op::Greater,
            Binary::GreaterEqual => Op::GreaterEqual,
            Binary::LogicalAnd => Op::LogicalAnd,
            Binary::LogicalOr => Op::LogicalOr,
            Binary::LogicalXor | Binary::NotEqual => Op::NotEqual,
            Binary::Equal => Op::Equal,
        };
        if op == Binary::MatrixMul {
            return Ok(self.binary(direct, a, b));
        }
        if x.is_matrix() || y.is_matrix() {
            return Ok(self.by_column(direct, (a, x), (b, y)));
        }
        let rows = x.rows.max(y.rows);
        let a = if x.rows < rows { self.splat(a, rows) } else { a };
        let mut b = if y.rows < rows { self.splat(b, rows) } else { b };
        if matches!(op, Binary::Shl | Binary::Shr) {
            if y.scalar == Scalar::Int {
                b = self.convert(b, naga::Scalar::U32);
            }
            // A shift by more bits than there are has no meaning. The systems below differ in it, so the count is cut.
            let most = self.uint(31);
            let most = self.splat(most, rows);
            b = self.binary(Op::And, b, most);
        }
        Ok(self.binary(direct, a, b))
    }

    /// Works with each number of matrices.
    fn by_column(&mut self, op: Op, (a, x): (H, Shape), (b, y): (H, Shape)) -> H {
        let whole = if x.is_matrix() { x } else { y };
        let mut columns = Vec::new();
        for i in 0..whole.columns {
            let mut side = |value: H, shape: Shape| {
                if shape.is_matrix() {
                    self.push(Expression::AccessIndex { base: value, index: i.into() })
                } else {
                    self.splat(value, whole.rows)
                }
            };
            let (left, right) = (side(a, x), side(b, y));
            columns.push(self.binary(op, left, right));
        }
        self.compose(whole, columns)
    }

    /// Whether two values of a type are equal.
    fn same(&mut self, ty: &Type, a: H, b: H) -> H {
        let count = match ty {
            Type::Value(s) if s.is_scalar() => return self.binary(Op::Equal, a, b),
            Type::Value(s) if s.is_vector() => {
                let argument = self.binary(Op::Equal, a, b);
                return self.push(Expression::Relational { fun: RelationalFunction::All, argument });
            }
            Type::Value(s) => u32::from(s.columns),
            Type::Array(_, len) => len.unwrap_or(0),
            Type::Struct(s) => s.members.len() as u32,
            _ => 0,
        };
        let mut all = self.push(Expression::Literal(naga::Literal::Bool(true)));
        for i in 0..count {
            let (part, index) = match ty {
                Type::Value(s) => (Type::Value(s.element()), i),
                Type::Array(of, _) => ((**of).clone(), i),
                Type::Struct(s) => (s.members[i as usize].ty.clone(), member_index(ty, i)),
                _ => continue,
            };
            let left = self.push(Expression::AccessIndex { base: a, index });
            let right = self.push(Expression::AccessIndex { base: b, index });
            let same = self.same(&part, left, right);
            all = self.binary(Op::LogicalAnd, all, same);
        }
        all
    }
}
