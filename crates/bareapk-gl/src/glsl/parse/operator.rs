//! Types of the results of operators.

use super::{Parsed, Parser};
use crate::glsl::constant;
use crate::glsl::tree::{Binary, Expr, ExprKind};
use crate::glsl::types::{Scalar, Shape, Type};

impl Parser {
    /// Finds out what an operator does with two values, and the type of the result.
    pub(super) fn operation(&self, op: Binary, a: &Expr, b: &Expr) -> Parsed<(Binary, Type)> {
        match self.result_of(op, &a.ty, &b.ty) {
            Some(found) => Ok(found),
            None => self.fail(format!("the operator does not take a {} and a {}", a.ty, b.ty)),
        }
    }

    fn result_of(&self, op: Binary, a: &Type, b: &Type) -> Option<(Binary, Type)> {
        use Binary as B;
        if matches!(op, B::Equal | B::NotEqual) {
            let arrays = a.contains(&Type::is_array) && self.version < 300;
            return (a == b && !arrays && !a.is_opaque() && *a != Type::Void && !a.is_unsized())
                .then_some((op, Type::BOOL));
        }
        let (x, y) = (a.shape()?, b.shape()?);
        match op {
            B::LogicalAnd | B::LogicalOr | B::LogicalXor => {
                (*a == Type::BOOL && *b == Type::BOOL).then_some((op, Type::BOOL))
            }
            B::Less | B::LessEqual | B::Greater | B::GreaterEqual => {
                (x == y && x.is_scalar() && x.scalar != Scalar::Bool).then_some((op, Type::BOOL))
            }
            B::Shl | B::Shr => {
                let whole = |s: Shape| matches!(s.scalar, Scalar::Int | Scalar::Uint);
                let sizes = y.is_scalar() || (x.is_vector() && x.rows == y.rows);
                (self.version >= 300 && whole(x) && whole(y) && sizes).then_some((op, a.clone()))
            }
            _ => {
                if x.scalar != y.scalar || x.scalar == Scalar::Bool {
                    return None;
                }
                let whole = matches!(op, B::Rem | B::And | B::Or | B::Xor);
                if whole && (x.scalar == Scalar::Float || self.version < 300) {
                    return None;
                }
                if op == B::Mul && (x.is_matrix() || y.is_matrix()) && !x.is_scalar() && !y.is_scalar() {
                    let result = matrix_product(x, y)?;
                    return Some((B::MatrixMul, Type::Value(result)));
                }
                let result = if x == y || y.is_scalar() {
                    x
                } else if x.is_scalar() {
                    y
                } else {
                    return None;
                };
                Some((op, Type::Value(result)))
            }
        }
    }

    /// Makes the expression for an operator between two values.
    pub(super) fn join(&mut self, op: Binary, a: Expr, b: Expr) -> Parsed<Expr> {
        let (op, ty) = self.operation(op, &a, &b)?;
        let line = a.line;
        let make = |kind| Expr::new(kind, ty.clone(), line);
        if let (Some(x), Some(y)) = (self.known(&a), self.known(&b)) {
            if matches!(op, Binary::Equal | Binary::NotEqual) {
                let mut scalars = Vec::new();
                a.ty.scalars(&mut scalars);
                let same = constant::same(&scalars, &x, &y);
                return Ok(make(ExprKind::Constant(vec![(same == (op == Binary::Equal)).into()])));
            }
            if let (Some(s), Some(t)) = (a.shape(), b.shape()) {
                // A shift takes numbers of two types.
                let t = if matches!(op, Binary::Shl | Binary::Shr) { t.with_scalar(s.scalar) } else { t };
                match constant::binary(op, (s, &x), (t, &y)) {
                    Some(v) => return Ok(make(ExprKind::Constant(v))),
                    None => {
                        self.warnings
                            .push(crate::glsl::Failure::new(self.line(), "a constant is divided by zero"));
                        return Ok(make(ExprKind::Constant(vec![0; ty.components()])));
                    }
                }
            }
        }
        // A constant on the left decides some questions, and what stands on the right never runs.
        match (op, a.constant()) {
            (Binary::LogicalAnd, Some([0])) | (Binary::LogicalOr, Some([1])) => return Ok(a),
            (Binary::LogicalAnd | Binary::LogicalOr, Some(_)) => return Ok(b),
            _ => {}
        }
        Ok(make(ExprKind::Binary(op, a.into(), b.into())))
    }
}

/// The shape of a product where at least one side is a matrix.
fn matrix_product(a: Shape, b: Shape) -> Option<Shape> {
    let float = |columns, rows| Shape::new(Scalar::Float, columns, rows);
    if a.is_vector() {
        // The vector is a row.
        return (a.rows == b.rows).then(|| float(1, b.columns));
    }
    (a.columns == b.rows).then(|| float(b.columns, a.rows))
}
