//! Values of expressions.

use naga::{Expression, MathFunction, Statement};

use super::Lowered;
use super::function::{H, Passing, Writer, passing};
use super::memory::{Spot, member_index};
use super::module::{has_numbers, opaque_count, scalar};
use crate::glsl::tree::{Direction, Expr, ExprKind, FunctionId, Unary};
use crate::glsl::types::{Scalar, Shape, Type};

impl Writer<'_, '_> {
    /// Runs an expression whose value nobody wants.
    pub fn effect(&mut self, e: &Expr) -> Lowered<()> {
        match &e.kind {
            _ if e.is_pure() => Ok(()),
            ExprKind::Sequence(a, b) => {
                self.effect(a)?;
                self.effect(b)
            }
            ExprKind::Call(id, args) => self.call(*id, args, &e.ty).map(drop),
            ExprKind::Builtin(f, args) => self.builtin(*f, args, &e.ty).map(drop),
            _ => self.value(e).map(drop),
        }
    }

    pub fn value(&mut self, e: &Expr) -> Lowered<H> {
        let none = || "a function without a result has no value".to_owned();
        match &e.kind {
            ExprKind::Constant(v) => Ok(self.constant(&e.ty, v)),
            ExprKind::Variable(_) | ExprKind::Index(..) | ExprKind::Member(..) => self.part(e),
            ExprKind::Swizzle(of, pattern) => {
                let vector = self.value(of)?;
                Ok(self.swizzle(vector, *pattern, e.shape().map_or(1, |s| s.rows)))
            }
            ExprKind::Unary(op, of) => self.unary(*op, of),
            ExprKind::Binary(op, a, b) => self.binary_value(*op, a, b),
            ExprKind::Assign(op, to, from) => {
                // The place comes first: its indexes run before the value.
                let spot = self.spot(to)?.ok_or("the left side has no place")?;
                let value = match op {
                    None => self.value(from)?,
                    Some(op) => {
                        let right = self.value(from)?;
                        let left = self.load_spot(&spot, &to.ty)?;
                        self.operate(*op, (left, &to.ty), (right, &from.ty))?
                    }
                };
                self.store_spot(&spot, &to.ty, value)?;
                Ok(value)
            }
            ExprKind::Step { up, late, of } => {
                let spot = self.spot(of)?.ok_or("the value has no place")?;
                let before = self.load_spot(&spot, &of.ty)?;
                let shape = of.shape().ok_or("this cannot be counted")?;
                let one = if shape.scalar == Scalar::Float { 1.0f32.to_bits() } else { 1 };
                let one = self.constant(&of.ty, &vec![one; shape.components()]);
                let op = if *up { naga::BinaryOperator::Add } else { naga::BinaryOperator::Subtract };
                let after = self.binary(op, before, one);
                self.store_spot(&spot, &of.ty, after)?;
                Ok(if *late { before } else { after })
            }
            ExprKind::Select(condition, yes, no) => self.select(condition, yes, no),
            ExprKind::Sequence(a, b) => {
                self.effect(a)?;
                self.value(b)
            }
            ExprKind::Call(id, args) => self.call(*id, args, &e.ty)?.ok_or_else(none),
            ExprKind::Builtin(f, args) => self.builtin(*f, args, &e.ty)?.ok_or_else(none),
            ExprKind::Construct(args) => self.construct(&e.ty, args),
            ExprKind::Length(of) => {
                let spot = self.spot(of)?.ok_or("the array has no place")?;
                self.length(&spot)
            }
        }
    }

    pub fn constant(&mut self, ty: &Type, value: &[u32]) -> H {
        self.flush();
        let mut expressions = std::mem::take(&mut self.function.expressions);
        let first = expressions.len();
        let made = self.m.constant(ty, value, &mut expressions);
        self.function.expressions = expressions;
        self.emit_from(first);
        made
    }

    /// Variables, and elements of other values.
    fn part(&mut self, e: &Expr) -> Lowered<H> {
        if let ExprKind::Index(of, index) = &e.kind
            && of.shape().is_some_and(|s| s.is_vector())
            && index.constant().is_none()
            && let Some(spot) = self.spot(of)?
        {
            // Drivers have faults with addresses of components in variables, so the number comes out of the whole vector.
            let spot = match spot {
                Spot::Memory(m) => Spot::Memory(self.index_memory(m, index)?),
                other => {
                    let whole = self.load_spot(&other, &of.ty)?;
                    return self.access(whole, index);
                }
            };
            return self.load_spot(&spot, &e.ty);
        }
        if let Some(spot) = self.spot(e)? {
            return self.load_spot(&spot, &e.ty);
        }
        match &e.kind {
            ExprKind::Member(of, i) => {
                let base = self.value(of)?;
                Ok(self.push(Expression::AccessIndex { base, index: member_index(&of.ty, *i) }))
            }
            ExprKind::Index(of, index) => {
                let base = self.value(of)?;
                let is_vector = of.shape().is_some_and(|s| s.is_vector());
                if index.constant().is_some() || is_vector {
                    return self.access(base, index);
                }
                // Only a place can have an index that is not known.
                let own = self.local(&of.ty);
                self.store(own, base);
                let pointer = self.access(own, index)?;
                Ok(self.load(pointer))
            }
            _ => Err("a value has no place".into()),
        }
    }

    fn select(&mut self, condition: &Expr, yes: &Expr, no: &Expr) -> Lowered<H> {
        let simple = yes.shape().is_some_and(|s| !s.is_matrix());
        let condition = self.value(condition)?;
        if simple && yes.is_pure() && no.is_pure() {
            let (accept, reject) = (self.value(yes)?, self.value(no)?);
            return Ok(self.push(Expression::Select { condition, accept, reject }));
        }
        let result = self.local(&yes.ty);
        let side = |w: &mut Self, e: &Expr| {
            w.inner(|w| {
                let value = w.value(e)?;
                w.store(result, value);
                Ok(())
            })
        };
        let (accept, reject) = (side(self, yes)?, side(self, no)?);
        self.statement(Statement::If { condition, accept, reject });
        Ok(self.load(result))
    }

    fn unary(&mut self, op: Unary, of: &Expr) -> Lowered<H> {
        let expr = self.value(of)?;
        let op = match op {
            Unary::Minus => {
                let shape = of.shape().ok_or("this has no sign")?;
                if shape.is_matrix() {
                    let minus = self.constant(&Type::FLOAT, &[(-1.0f32).to_bits()]);
                    return Ok(self.binary(naga::BinaryOperator::Multiply, expr, minus));
                }
                if shape.scalar == Scalar::Uint {
                    let ty = self.m.ty(&of.ty);
                    let zero = self.push(Expression::ZeroValue(ty));
                    return Ok(self.binary(naga::BinaryOperator::Subtract, zero, expr));
                }
                naga::UnaryOperator::Negate
            }
            Unary::Not => naga::UnaryOperator::LogicalNot,
            Unary::Complement => naga::UnaryOperator::BitwiseNot,
        };
        Ok(self.push(Expression::Unary { op, expr }))
    }

    /// Calls a function of the shader. None when it has no result.
    fn call(&mut self, id: FunctionId, args: &[Expr], result: &Type) -> Lowered<Option<H>> {
        // A sampler from an array can be known only when the shader runs. Then each one has its own call.
        let mut firsts = Vec::new();
        let mut open = None;
        for a in args.iter().filter(|a| opaque_count(&a.ty) > 0) {
            let (first, chosen) = self.opaque(a)?;
            if let Some(chosen) = chosen {
                if open.is_some() {
                    return Err("a function has two samplers with an open index".into());
                }
                open = Some((firsts.len(), first, chosen));
            }
            firsts.push(first);
        }
        let shader = self.m.shader;
        let code = self.m.code;
        let f = &code.functions[id as usize];
        let (mut values, mut back) = (Vec::new(), Vec::new());
        for (p, a) in f.parameters.iter().zip(args) {
            let v = &shader.variables[*p as usize];
            match passing(&v.ty, v.storage) {
                Passing::Nothing => {}
                Passing::Value => values.push(self.value(a)?),
                Passing::Pointer(direction) => {
                    let spot = self.spot(a)?.ok_or("an argument has no place")?;
                    let own = self.local(&a.ty);
                    if direction == Direction::InOut {
                        let value = self.load_spot(&spot, &a.ty)?;
                        self.store(own, value);
                    }
                    values.push(own);
                    back.push((spot, own, a.ty.clone()));
                }
            }
        }
        let has_result = has_numbers(result);
        let (at, first, chosen) = match open {
            Some((at, first, chosen)) => (at, first, Some(chosen)),
            None => (usize::MAX, 0, None),
        };
        let value = self.choose(first, chosen, has_result.then_some(result), &mut |w, slot| {
            let mut firsts = firsts.clone();
            if let Some(own) = firsts.get_mut(at) {
                *own = slot;
            }
            let function = w.m.function(id, firsts)?;
            let given = has_result.then(|| w.push(Expression::CallResult(function)));
            w.statement(Statement::Call { function, arguments: values.clone(), result: given });
            Ok(given)
        })?;
        for (spot, own, ty) in back {
            let value = self.load(own);
            self.store_spot(&spot, &ty, value)?;
        }
        Ok(value)
    }

    fn construct(&mut self, ty: &Type, args: &[Expr]) -> Lowered<H> {
        let values = args.iter().map(|a| self.value(a)).collect::<Lowered<Vec<_>>>()?;
        let Some(shape) = ty.shape() else {
            let handle = self.m.ty(ty);
            return Ok(self.push(Expression::Compose { ty: handle, components: values }));
        };
        let shapes: Vec<_> = args.iter().filter_map(Expr::shape).collect();
        if let ([value], [from]) = (&values[..], &shapes[..]) {
            return self.construct_from_one(shape, *value, *from);
        }
        // All numbers in a row, as far as they are needed.
        let mut numbers = Vec::new();
        for (value, from) in values.iter().zip(&shapes) {
            let whole =
                from.rows == shape.rows && shape.is_matrix() && numbers.len() % shape.rows as usize == 0;
            if whole && from.is_vector() {
                // A column stays in one piece.
                let column = self.with_scalar(*value, *from, shape.scalar);
                numbers.extend((0..from.rows).map(|i| Number::Part(column, i, from.rows)));
                continue;
            }
            for i in 0..from.components() as u8 {
                if numbers.len() < shape.components() {
                    let part = if from.is_scalar() {
                        *value
                    } else {
                        self.push(Expression::AccessIndex { base: *value, index: i.into() })
                    };
                    let part = self.with_scalar(part, from.element().element(), shape.scalar);
                    numbers.push(Number::Whole(part));
                }
            }
        }
        let columns: Vec<_> = numbers[..shape.components()]
            .chunks(shape.rows as usize)
            .map(|column| {
                if let [Number::Part(vector, 0, rows), ..] = column
                    && *rows == shape.rows
                {
                    return *vector;
                }
                let parts = column
                    .iter()
                    .map(|n| match n {
                        Number::Whole(value) => *value,
                        Number::Part(vector, i, _) => {
                            self.push(Expression::AccessIndex { base: *vector, index: (*i).into() })
                        }
                    })
                    .collect();
                self.compose(Shape::vector(shape.scalar, shape.rows), parts)
            })
            .collect();
        Ok(if shape.is_matrix() { self.compose(shape, columns) } else { columns[0] })
    }

    fn construct_from_one(&mut self, shape: Shape, value: H, from: Shape) -> Lowered<H> {
        if !shape.is_matrix() {
            // The first numbers of a vector or of the first columns of a matrix.
            if from.is_matrix() {
                let mut parts = Vec::new();
                for i in 0..shape.rows {
                    let base =
                        self.push(Expression::AccessIndex { base: value, index: (i / from.rows).into() });
                    parts.push(self.push(Expression::AccessIndex { base, index: (i % from.rows).into() }));
                }
                let made = self.compose(Shape::vector(Scalar::Float, shape.rows), parts);
                return Ok(self.with_scalar(made, Shape::vector(Scalar::Float, shape.rows), shape.scalar));
            }
            let part =
                if from.is_scalar() { value } else { self.components(value, 0, shape.rows, from.rows) };
            let rows = if from.is_scalar() { 1 } else { shape.rows };
            let part = self.with_scalar(part, Shape::vector(from.scalar, rows), shape.scalar);
            return Ok(if from.is_scalar() { self.splat(part, shape.rows) } else { part });
        }
        let zero = self.constant(&Type::FLOAT, &[0]);
        let mut columns = Vec::new();
        if from.is_scalar() {
            let value = self.with_scalar(value, from, Scalar::Float);
            for c in 0..shape.columns {
                let parts = (0..shape.rows).map(|r| if r == c { value } else { zero }).collect();
                columns.push(self.compose(Shape::vector(Scalar::Float, shape.rows), parts));
            }
            return Ok(self.compose(shape, columns));
        }
        let one = self.constant(&Type::FLOAT, &[1.0f32.to_bits()]);
        for c in 0..shape.columns {
            let base = (c < from.columns)
                .then(|| self.push(Expression::AccessIndex { base: value, index: c.into() }));
            if let (Some(base), true) = (base, from.rows >= shape.rows) {
                columns.push(self.components(base, 0, shape.rows, from.rows));
                continue;
            }
            let mut parts = Vec::new();
            for r in 0..shape.rows {
                parts.push(match base.filter(|_| r < from.rows) {
                    Some(base) => self.push(Expression::AccessIndex { base, index: r.into() }),
                    None if r == c => one,
                    None => zero,
                });
            }
            columns.push(self.compose(Shape::vector(Scalar::Float, shape.rows), parts));
        }
        Ok(self.compose(shape, columns))
    }

    /// The same numbers with another type.
    pub fn with_scalar(&mut self, value: H, from: Shape, to: Scalar) -> H {
        if from.scalar == to {
            return value;
        }
        if from.scalar == Scalar::Float && to == Scalar::Uint {
            // Negative numbers go through `int`, as on nearly all devices.
            let signed = self.convert(value, naga::Scalar::I32);
            let whole = self.convert(value, naga::Scalar::U32);
            let zero = self.m.ty(&Type::Value(from));
            let zero = self.push(Expression::ZeroValue(zero));
            let condition = self.binary(naga::BinaryOperator::Less, value, zero);
            let ty = self.m.ty(&Type::Value(from.with_scalar(Scalar::Uint)));
            let accept = self.push(Expression::Bitcast { expr: signed, ty });
            return self.push(Expression::Select { condition, accept, reject: whole });
        }
        self.convert(value, scalar(to))
    }

    pub fn splat(&mut self, value: H, rows: u8) -> H {
        if rows == 1 {
            value
        } else {
            self.push(Expression::Splat { size: super::module::size(rows), value })
        }
    }

    pub fn math(&mut self, fun: MathFunction, args: &[H]) -> H {
        let at = |i: usize| args.get(i).copied();
        self.push(Expression::Math { fun, arg: args[0], arg1: at(1), arg2: at(2), arg3: at(3) })
    }

    pub fn float(&mut self, v: f32) -> H {
        self.constant(&Type::FLOAT, &[v.to_bits()])
    }
}

#[derive(Clone, Copy)]
enum Number {
    Whole(H),
    /// A component of a vector that has all numbers of a column, if it starts one.
    Part(H, u8, u8),
}
