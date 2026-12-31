//! Expressions: names, calls, constructors and what stands behind them.

use std::sync::Arc;

use super::{Parsed, Parser, Symbol};
use crate::glsl::Stage;
use crate::glsl::builtin::{self, BarrierKind, Function as Builtin, TextureOp};
use crate::glsl::constant;
use crate::glsl::token::Kind;
use crate::glsl::tree::{Binary, Direction, Expr, ExprKind, Storage, Unary};
use crate::glsl::types::{Scalar, Shape, Type};
use crate::limits;

/// How strong an operator with two sides is, from 0 to 10, and what it does.
fn between(op: &str) -> Option<(u8, Binary)> {
    Some(match op {
        "||" => (0, Binary::LogicalOr),
        "^^" => (1, Binary::LogicalXor),
        "&&" => (2, Binary::LogicalAnd),
        "|" => (3, Binary::Or),
        "^" => (4, Binary::Xor),
        "&" => (5, Binary::And),
        "==" => (6, Binary::Equal),
        "!=" => (6, Binary::NotEqual),
        "<" => (7, Binary::Less),
        ">" => (7, Binary::Greater),
        "<=" => (7, Binary::LessEqual),
        ">=" => (7, Binary::GreaterEqual),
        "<<" => (8, Binary::Shl),
        ">>" => (8, Binary::Shr),
        "+" => (9, Binary::Add),
        "-" => (9, Binary::Sub),
        "*" => (10, Binary::Mul),
        "/" => (10, Binary::Div),
        "%" => (10, Binary::Rem),
        _ => return None,
    })
}

/// What an assignment does before it writes. None when this is no assignment.
fn assignment(op: &str) -> Option<Option<Binary>> {
    Some(match op {
        "=" => None,
        "+=" => Some(Binary::Add),
        "-=" => Some(Binary::Sub),
        "*=" => Some(Binary::Mul),
        "/=" => Some(Binary::Div),
        "%=" => Some(Binary::Rem),
        "<<=" => Some(Binary::Shl),
        ">>=" => Some(Binary::Shr),
        "&=" => Some(Binary::And),
        "^=" => Some(Binary::Xor),
        "|=" => Some(Binary::Or),
        _ => return None,
    })
}

impl Parser {
    fn make(&self, kind: ExprKind, ty: Type) -> Expr {
        Expr::new(kind, ty, self.line())
    }

    /// An expression with commas.
    pub(super) fn expression(&mut self) -> Parsed<Expr> {
        let mut first = self.assignment()?;
        while self.take(",") {
            let second = self.assignment()?;
            if first.ty == Type::Void || second.ty == Type::Void {
                return self.fail("a function without a result stands beside a comma");
            }
            let ty = second.ty.clone();
            first = self.make(ExprKind::Sequence(first.into(), second.into()), ty);
        }
        Ok(first)
    }

    pub(super) fn assignment(&mut self) -> Parsed<Expr> {
        self.deeper(|p| {
            let left = p.conditional()?;
            let Some(op) = p.operator().and_then(assignment) else { return Ok(left) };
            p.check_target(&left)?;
            p.at += 1;
            let right = p.assignment()?;
            let ty = left.ty.clone();
            if ty.is_opaque() || (ty.contains(&Type::is_array) && p.version < 300) {
                return p.fail(format!("a value of the type {ty} cannot be copied"));
            }
            let op = match op {
                None if right.ty == ty => None,
                None => return p.fail(format!("a {} cannot become a {ty}", right.ty)),
                Some(op) => {
                    let (op, result) = p.operation(op, &left, &right)?;
                    if result != ty {
                        return p.fail(format!("a {result} cannot become a {ty}"));
                    }
                    Some(op)
                }
            };
            Ok(p.make(ExprKind::Assign(op, left.into(), right.into()), ty))
        })
    }

    /// Every run of a control shader writes its own corner only.
    fn check_corner(&self, of: &Expr, index: &Expr) -> Parsed<()> {
        use builtin::Variable as Known;
        let ExprKind::Variable(id) = of.kind else { return Ok(()) };
        let v = &self.variables[id as usize];
        let whole =
            matches!(v.known, Some(Known::TessLevelOuter | Known::TessLevelInner | Known::BoundingBox));
        if self.stage != Stage::TessControl || v.storage != Storage::Out || v.layout.patch || whole {
            return Ok(());
        }
        let known = |id: u32| self.variables[id as usize].known;
        if matches!(index.kind, ExprKind::Variable(id) if known(id) == Some(Known::InvocationId)) {
            return Ok(());
        }
        self.fail(format!("a control shader writes '{}' at gl_InvocationID only", v.name))
    }

    /// Checks that an expression names a place that can be written.
    pub(super) fn check_target(&self, e: &Expr) -> Parsed<()> {
        let part = match &e.kind {
            ExprKind::Variable(id) => {
                let v = &self.variables[*id as usize];
                let read_only = match v.storage {
                    Storage::Const | Storage::Uniform | Storage::In => true,
                    Storage::Parameter(d) => d == Direction::ConstIn,
                    Storage::Buffer => v.layout.readonly,
                    _ => false,
                };
                if read_only || v.ty.is_opaque() {
                    let name = v.block.as_ref().filter(|_| v.name.is_empty()).unwrap_or(&v.name);
                    return self.fail(format!("'{name}' cannot be changed"));
                }
                return Ok(());
            }
            ExprKind::Swizzle(a, pattern) => {
                let count = e.ty.shape().map_or(0, |s| s.rows as usize);
                let mut seen = [false; 4];
                for i in &pattern[..count] {
                    if std::mem::replace(&mut seen[*i as usize], true) {
                        return self.fail("a component is written twice");
                    }
                }
                a
            }
            ExprKind::Index(a, index) => {
                self.check_corner(a, index)?;
                a
            }
            ExprKind::Member(a, _) => a,
            _ => return self.fail("the left side is a value that cannot be changed"),
        };
        self.check_target(part)
    }

    pub(super) fn conditional(&mut self) -> Parsed<Expr> {
        let condition = self.binary(0)?;
        if !self.take("?") {
            return Ok(condition);
        }
        if condition.ty != Type::BOOL {
            return self.fail("the question before '?' must be bool");
        }
        let yes = self.deeper(Self::expression)?;
        self.expect(":")?;
        let no = self.assignment()?;
        if yes.ty != no.ty {
            return self.fail(format!("the results of '?' have the types {} and {}", yes.ty, no.ty));
        }
        if yes.ty.is_opaque() || (yes.ty.contains(&Type::is_array) && self.version < 300) {
            return self.fail(format!("'?' cannot choose a {}", yes.ty));
        }
        if let (Some(c), Some(_), Some(_)) = (self.known(&condition), self.known(&yes), self.known(&no)) {
            return Ok(if c[0] != 0 { yes } else { no });
        }
        let ty = yes.ty.clone();
        Ok(self.make(ExprKind::Select(condition.into(), yes.into(), no.into()), ty))
    }

    /// The operator at this place, if there is one.
    fn operator(&self) -> Option<&'static str> {
        if let Kind::Op(op) = self.kind() { Some(op) } else { None }
    }

    /// An expression whose operators have at least this strength.
    fn binary(&mut self, weakest: u8) -> Parsed<Expr> {
        let mut left = self.unary()?;
        while let Some((level, op)) = self.operator().and_then(between).filter(|(level, _)| *level >= weakest) {
            self.at += 1;
            let right = self.binary(level + 1)?;
            left = self.join(op, left, right)?;
        }
        Ok(left)
    }

    fn unary(&mut self) -> Parsed<Expr> {
        let op = match self.kind() {
            Kind::Op("-") => Unary::Minus,
            Kind::Op("!") => Unary::Not,
            Kind::Op("~") => Unary::Complement,
            Kind::Op("+") => {
                self.at += 1;
                let e = self.deeper(Self::unary)?;
                let number = e.shape().is_some_and(|s| s.scalar != Scalar::Bool);
                return if number { Ok(e) } else { self.fail(format!("'+' cannot stand before a {}", e.ty)) };
            }
            Kind::Op(op @ ("++" | "--")) => {
                let up = *op == "++";
                self.at += 1;
                let of = self.deeper(Self::unary)?;
                return self.step(up, false, of);
            }
            _ => return self.postfix(),
        };
        self.at += 1;
        let e = self.deeper(Self::unary)?;
        let fits = e.shape().is_some_and(|s| match op {
            Unary::Minus => s.scalar != Scalar::Bool,
            Unary::Not => e.ty == Type::BOOL,
            Unary::Complement => matches!(s.scalar, Scalar::Int | Scalar::Uint) && self.version >= 300,
        });
        let Some(shape) = e.shape().filter(|_| fits) else {
            return self.fail(format!("this operator cannot stand before a {}", e.ty));
        };
        if let Some(v) = self.known(&e) {
            let v = constant::unary(op, shape.scalar, &v);
            return Ok(self.make(ExprKind::Constant(v), e.ty));
        }
        let ty = e.ty.clone();
        Ok(self.make(ExprKind::Unary(op, e.into()), ty))
    }

    fn step(&mut self, up: bool, late: bool, of: Expr) -> Parsed<Expr> {
        self.check_target(&of)?;
        if of.shape().is_none_or(|s| s.scalar == Scalar::Bool) {
            return self.fail(format!("a {} cannot be counted", of.ty));
        }
        let ty = of.ty.clone();
        Ok(self.make(ExprKind::Step { up, late, of: of.into() }, ty))
    }

    fn postfix(&mut self) -> Parsed<Expr> {
        let mut e = self.primary()?;
        loop {
            if self.take("[") {
                let index = self.deeper(Self::expression)?;
                self.expect("]")?;
                e = self.index(e, index)?;
            } else if self.take(".") {
                e = self.member(e)?;
            } else if self.is("++") || self.is("--") {
                let up = self.is("++");
                self.at += 1;
                e = self.step(up, true, e)?;
            } else {
                return Ok(e);
            }
        }
    }

    fn index(&mut self, of: Expr, index: Expr) -> Parsed<Expr> {
        if index.ty != Type::INT && index.ty != Type::UINT {
            return self.fail(format!("an index must be a whole number, not {}", index.ty));
        }
        let (element, count) = match &of.ty {
            Type::Array(element, count) => ((**element).clone(), *count),
            Type::Value(s) if !s.is_scalar() => {
                (Type::Value(s.element()), Some(u32::from(if s.is_matrix() { s.columns } else { s.rows })))
            }
            _ => return self.fail(format!("a {} has no elements", of.ty)),
        };
        let known = self.known(&index).map(|v| v[0]);
        if let (Some(i), Some(count)) = (known, count)
            && i >= count
        {
            return self.fail(format!("the index {} is outside of the {} elements", i as i32, count));
        }
        if known.is_some_and(|i| i as i32 <= -1) {
            return self.fail("an index cannot be negative");
        }
        if known.is_none() {
            self.check_open_index(&of)?;
        }
        if let (Some(values), Some(i)) = (self.known(&of), known) {
            let size = element.components();
            let part = values[i as usize * size..][..size].to_vec();
            return Ok(self.make(ExprKind::Constant(part), element));
        }
        Ok(self.make(ExprKind::Index(of.into(), index.into()), element))
    }

    /// Some arrays need an index that is known.
    fn check_open_index(&self, of: &Expr) -> Parsed<()> {
        let (inner, _) = of.ty.innermost();
        let root = of.root().map(|id| &self.variables[id as usize]);
        let dynamic = self.version >= 320 || self.scope().has_either("gpu_shader5");
        // Version 1.00 allows the counter of a loop, which back ends handle as any other index.
        let opaque = matches!(inner, Type::Sampler(_) | Type::Image(_)) && self.version >= 300;
        let block = root.is_some_and(|v| {
            v.block.is_some()
                && matches!(v.storage, Storage::Uniform | Storage::Buffer)
                && matches!(of.kind, ExprKind::Variable(_))
        });
        let color = of.ty.is_array()
            && root
                .is_some_and(|v| v.storage == Storage::Out && v.known != Some(builtin::Variable::SampleMask))
            && self.stage == Stage::Fragment
            && self.version >= 300;
        if color || ((opaque || block) && !dynamic) {
            return self.fail("this array needs a constant index");
        }
        Ok(())
    }

    fn member(&mut self, of: Expr) -> Parsed<Expr> {
        let Kind::Name(name) = self.kind().clone() else {
            return self.fail("a name is missing after '.'");
        };
        self.at += 1;
        match &of.ty {
            Type::Struct(s) => {
                let Some(i) = s.members.iter().position(|m| m.name == name) else {
                    return self.fail(format!("{} has no member '{name}'", s.name));
                };
                let ty = s.members[i].ty.clone();
                if let Some(values) = self.known(&of) {
                    let before: usize = s.members[..i].iter().map(|m| m.ty.components()).sum();
                    let part = values[before..][..ty.components()].to_vec();
                    return Ok(self.make(ExprKind::Constant(part), ty));
                }
                Ok(self.make(ExprKind::Member(of.into(), i as u32), ty))
            }
            Type::Array(_, count) if &*name == "length" && self.version >= 300 => {
                self.expect("(")?;
                self.expect(")")?;
                match count {
                    Some(count) => Ok(self.make(ExprKind::Constant(vec![*count]), Type::INT)),
                    None if of
                        .root()
                        .is_some_and(|r| self.variables[r as usize].storage == Storage::Buffer) =>
                    {
                        Ok(self.make(ExprKind::Length(of.into()), Type::INT))
                    }
                    None => self.fail("the size of this array is not known here"),
                }
            }
            Type::Value(shape) if shape.is_vector() => self.swizzle(of.clone(), *shape, &name),
            _ => self.fail(format!("a {} has no member '{name}'", of.ty)),
        }
    }

    fn swizzle(&mut self, of: Expr, shape: Shape, name: &str) -> Parsed<Expr> {
        let mut pattern = [0; 4];
        let set = ["xyzw", "rgba", "stpq"].into_iter().find(|s| name.starts_with(|c| s.contains(c)));
        let places: Option<Vec<u8>> =
            name.chars().map(|c| set.and_then(|s| s.find(c)).map(|i| i as u8)).collect();
        let places = match places {
            Some(p) if p.len() <= 4 && p.iter().all(|i| *i < shape.rows) => p,
            _ => return self.fail(format!("'{name}' are no components of a {}", of.ty)),
        };
        pattern[..places.len()].copy_from_slice(&places);
        let ty = Type::vector(shape.scalar, places.len() as u8);
        if let Some(values) = self.known(&of) {
            let part = places.iter().map(|i| values[*i as usize]).collect();
            return Ok(self.make(ExprKind::Constant(part), ty));
        }
        Ok(self.make(ExprKind::Swizzle(of.into(), pattern), ty))
    }

    fn primary(&mut self) -> Parsed<Expr> {
        let number = |v: u32, ty| Ok((vec![v], ty));
        let found: Parsed<(Vec<u32>, Type)> = match self.kind().clone() {
            Kind::Int(v) => number(v as u32, Type::INT),
            Kind::Uint(_) if self.version < 300 => return self.fail("uint needs version 3.00"),
            Kind::Uint(v) => number(v, Type::UINT),
            Kind::Float(v) => number(v.to_bits(), Type::FLOAT),
            Kind::Op("(") => {
                self.at += 1;
                let e = self.deeper(Self::expression)?;
                self.expect(")")?;
                return Ok(e);
            }
            Kind::Name(word) if matches!(&*word, "true" | "false") => {
                number(u32::from(&*word == "true"), Type::BOOL)
            }
            Kind::Name(name) => return self.named(&name),
            other => return self.fail(format!("a value is missing before {other}")),
        };
        self.at += 1;
        let (values, ty) = found?;
        Ok(self.make(ExprKind::Constant(values), ty))
    }

    fn named(&mut self, name: &Arc<str>) -> Parsed<Expr> {
        if self.starts_type() {
            let ty = self.type_specifier(true)?;
            self.expect("(")?;
            let args = self.arguments()?;
            return self.construct(ty, args);
        }
        if self.is_at(1, "(") && !matches!(self.find(name), Some(Symbol::Variable(_) | Symbol::Member(..))) {
            self.at += 2;
            let args = self.arguments()?;
            return self.call(name, args);
        }
        self.at += 1;
        let symbol = self.find(name).cloned();
        let id = match symbol {
            Some(Symbol::Variable(id)) => id,
            Some(Symbol::Member(id, member)) => {
                let ty = self.variables[id as usize].ty.clone();
                let Type::Struct(s) = &ty else { return self.fail("the block has no members") };
                let member_type = s.members[member as usize].ty.clone();
                let block = self.make(ExprKind::Variable(id), ty);
                return Ok(self.make(ExprKind::Member(block.into(), member), member_type));
            }
            Some(_) => return self.fail(format!("'{name}' is no variable")),
            None => match self.known_variable(name) {
                Some(id) => id,
                None => {
                    let scope = self.scope();
                    if let Some((ty, values)) = builtin::constant(name, &scope) {
                        return Ok(self.make(ExprKind::Constant(values), ty));
                    }
                    return self.fail(format!("'{name}' is not known"));
                }
            },
        };
        let v = &self.variables[id as usize];
        if v.known == Some(builtin::Variable::WorkGroupSize) && v.value.is_none() {
            return self.fail("gl_WorkGroupSize is not known before the layout with local_size_x");
        }
        let (ty, value) = (v.ty.clone(), v.value.clone().filter(|_| v.storage == Storage::Const));
        // Large constants stay variables, so that an index can choose from them.
        if let (Some(value), Type::Value(_)) = (value, &ty) {
            return Ok(self.make(ExprKind::Constant(value), ty));
        }
        Ok(self.make(ExprKind::Variable(id), ty))
    }

    /// Reads arguments up to the closing bracket.
    fn arguments(&mut self) -> Parsed<Vec<Expr>> {
        let mut out = Vec::new();
        if self.take(")") {
            return Ok(out);
        }
        if self.word() == "void" && self.is_at(1, ")") {
            self.at += 2;
            return Ok(out);
        }
        loop {
            let e = self.assignment()?;
            if e.ty == Type::Void {
                return self.fail("a function without a result cannot be an argument");
            }
            out.push(e);
            if !self.take(",") {
                break;
            }
        }
        self.expect(")")?;
        Ok(out)
    }

    fn call(&mut self, name: &Arc<str>, args: Vec<Expr>) -> Parsed<Expr> {
        let types: Vec<_> = args.iter().map(|a| a.ty.clone()).collect();
        if let Some(Symbol::Functions(all)) = self.scopes[0].get(name) {
            let found = all.iter().copied().find(|id| {
                let parameters = &self.functions[*id as usize].parameters;
                parameters.iter().map(|p| &self.variables[*p as usize].ty).eq(&types)
            });
            if let Some(id) = found {
                let f = &self.functions[id as usize];
                let result = f.result.clone();
                for (parameter, arg) in f.parameters.iter().zip(&args) {
                    let storage = self.variables[*parameter as usize].storage;
                    if matches!(storage, Storage::Parameter(Direction::Out | Direction::InOut)) {
                        self.check_target(arg)?;
                    }
                }
                return Ok(self.make(ExprKind::Call(id, args), result));
            }
        }
        let Some(found) = builtin::resolve(name, &types, &self.scope()) else {
            let list: Vec<_> = types.iter().map(Type::to_string).collect();
            return self.fail(format!("there is no function {name}({})", list.join(", ")));
        };
        for (i, arg) in args.iter().enumerate() {
            if found.writes >> i & 1 != 0 {
                self.check_target(arg)?;
            }
        }
        self.check_builtin(found.function, &args)?;
        if let Some(result) = found.result.shape() {
            let values: Option<Vec<_>> = args.iter().map(|a| Some((a.shape()?, self.known(a)?))).collect();
            if let Some(values) = values {
                let typed: Vec<_> = values.iter().map(|(s, v)| (*s, &v[..])).collect();
                if let Some(v) = constant::call(found.function, &typed, result) {
                    return Ok(self.make(ExprKind::Constant(v), found.result));
                }
            }
        }
        Ok(self.make(ExprKind::Builtin(found.function, args), found.result))
    }

    /// Whether an expression is an input, an element of one, or a member of a block of inputs.
    fn is_input(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Variable(id) => self.variables[*id as usize].storage == Storage::In,
            ExprKind::Index(of, _) => of.ty.is_array() && self.is_input(of),
            ExprKind::Member(of, _) => {
                let is_block = of.root().is_some_and(|id| self.variables[id as usize].block.is_some());
                let of = if let ExprKind::Index(of, _) = &of.kind { of } else { of };
                is_block && matches!(of.kind, ExprKind::Variable(_)) && self.is_input(of)
            }
            _ => false,
        }
    }

    fn check_builtin(&mut self, f: Builtin, args: &[Expr]) -> Parsed<()> {
        match f {
            Builtin::Texture(call) => {
                if let Some(i) = call.offset {
                    let arg = &args[i as usize];
                    let gather = call.op == TextureOp::Gather;
                    match self.known(arg) {
                        Some(v) => {
                            let range = limits::TEXEL_OFFSET.0..=limits::TEXEL_OFFSET.1;
                            if !v.iter().all(|v| range.contains(&(*v as i32))) {
                                return self.fail("the offset of a texel is too large");
                            }
                        }
                        None if gather && !call.offsets && self.version >= 320 => {}
                        None if gather && !call.offsets && self.scope().has_either("gpu_shader5") => {}
                        None => return self.fail("the offset of a texel must be a constant"),
                    }
                }
                if let Some(i) = call.component
                    && self.known(&args[i as usize]).is_none_or(|v| v[0] > 3)
                {
                    return self.fail("the component must be a constant from 0 to 3");
                }
            }
            Builtin::ImageLoad | Builtin::ImageStore | Builtin::ImageAtomic(_) => {
                let layout = args[0].root().map(|id| &self.variables[id as usize].layout);
                let (no_read, no_write) = layout.map_or((false, false), |l| (l.writeonly, l.readonly));
                if (f != Builtin::ImageStore && no_read) || (f != Builtin::ImageLoad && no_write) {
                    return self.fail("the image does not allow this access");
                }
                if let (Builtin::ImageAtomic(_), Some(id)) = (f, args[0].root()) {
                    self.variables[id as usize].layout.counted = true;
                }
            }
            Builtin::Atomic(_) => {
                let storage = args[0].root().map(|id| self.variables[id as usize].storage);
                if !matches!(storage, Some(Storage::Buffer | Storage::Shared)) {
                    return self.fail("this function works on shared variables and storage buffers");
                }
            }
            Builtin::InterpolateAtCentroid | Builtin::InterpolateAtSample | Builtin::InterpolateAtOffset => {
                if !self.is_input(&args[0]) {
                    return self.fail("this function needs an input of the shader, not a part of one");
                }
            }
            Builtin::Barrier(BarrierKind::Control) if self.stage == Stage::TessControl => {
                if self.branches > 0 || !self.may_wait {
                    return self.fail("barrier() stands in main, outside of conditions and before each return");
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn construct(&mut self, ty: Type, mut args: Vec<Expr>) -> Parsed<Expr> {
        let ty = match ty {
            // The values say the sizes that the text leaves out.
            Type::Array(of, count) if count.is_none() || of.is_unsized() => {
                let of = match args.first() {
                    Some(first) if of.is_unsized() => Arc::new(of.with_sizes_of(&first.ty)),
                    _ => of,
                };
                Type::Array(of, count.or(Some(args.len() as u32)))
            }
            ty => ty,
        };
        if args.is_empty() {
            return self.fail(format!("{ty} needs a value"));
        }
        let wrong = |p: &Self| {
            let list: Vec<_> = args.iter().map(|a| a.ty.to_string()).collect();
            p.fail(format!("a {ty} cannot be made from ({})", list.join(", ")))
        };
        match &ty {
            Type::Value(shape) => {
                let Some(shapes) = args.iter().map(Expr::shape).collect::<Option<Vec<_>>>() else {
                    return wrong(self);
                };
                let single = args.len() == 1;
                let from_matrix = shapes.iter().any(|s| s.is_matrix());
                let given: usize = shapes.iter().map(|s| s.components()).sum();
                let last = shapes.last().map_or(0, |s| s.components());
                let wanted = shape.components();
                let good = if single && (shapes[0].is_scalar() || (from_matrix && shape.is_matrix())) {
                    true
                } else if shape.is_matrix() {
                    !from_matrix && given >= wanted && given - last < wanted
                } else {
                    given >= wanted && given - last < wanted && (!from_matrix || single)
                };
                if !good {
                    return wrong(self);
                }
            }
            Type::Struct(s) => {
                let fits = s.members.len() == args.len()
                    && s.members.iter().zip(&args).all(|(m, a)| m.ty == a.ty)
                    && !ty.is_opaque();
                if !fits {
                    return wrong(self);
                }
            }
            Type::Array(of, Some(count)) => {
                if self.version < 300 || *count as usize != args.len() || args.iter().any(|a| a.ty != **of) {
                    return wrong(self);
                }
            }
            _ => return wrong(self),
        }
        if args.len() == 1 && args[0].ty == ty && ty.shape().is_some() {
            return Ok(args.remove(0));
        }
        let values: Option<Vec<_>> = args.iter().map(|a| self.known(a)).collect();
        if let Some(values) = values {
            let values = match ty.shape() {
                Some(shape) => constant_from(shape, &args, &values),
                None => values.concat(),
            };
            return Ok(self.make(ExprKind::Constant(values), ty));
        }
        Ok(self.make(ExprKind::Construct(args), ty))
    }
}

/// The numbers of a vector or matrix that a constructor makes.
fn constant_from(shape: Shape, args: &[Expr], values: &[Vec<u32>]) -> Vec<u32> {
    let of = |i: usize| args[i].shape().unwrap_or(shape);
    if values.len() == 1 && of(0).is_matrix() && shape.is_matrix() {
        return constant::resize(shape, (of(0), &values[0]));
    }
    let all: Vec<u32> = values
        .iter()
        .enumerate()
        .flat_map(|(i, v)| v.iter().map(move |v| constant::convert(*v, of(i).scalar, shape.scalar)))
        .collect();
    match all[..] {
        [one] if shape.is_matrix() => constant::diagonal(shape, one),
        [one] => vec![one; shape.components()],
        _ => all[..shape.components()].to_vec(),
    }
}
