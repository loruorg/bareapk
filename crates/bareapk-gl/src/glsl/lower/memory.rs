//! Places that hold a value: variables, and bytes in buffers.

use naga::{BinaryOperator, Expression, Literal, Statement, SwizzleComponent};

use super::function::{H, Writer};
use super::module::{Access, has_numbers, opaque_count, size};
use super::{DEFAULT_BLOCK, DRIVER_BLOCK, FIRST_BLOCK, Lowered, STAGES, STORAGE, UNIFORMS, driver};
use crate::glsl::layout::Rules;
use crate::glsl::link::Place;
use crate::glsl::tree::{Expr, ExprKind, Storage, VariableId};
use crate::glsl::types::{Scalar, Shape, Type};

/// A buffer that holds blocks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Base {
    /// The uniforms of the program that are in no block.
    Default,
    /// Numbers from the back end.
    Driver,
    /// A block of uniforms.
    Block,
    /// A storage buffer, and the variable for it.
    Storage(VariableId),
    /// A buffer between two stages.
    Stages(u32),
}

/// Bytes in a buffer.
#[derive(Clone, Debug)]
pub(super) struct Memory {
    base: Base,
    /// The number of the block, and one that is added when the shader runs.
    block: u32,
    chosen: Option<(H, u32)>,
    offset: u32,
    /// Bytes that are added when the shader runs.
    index: Option<H>,
    /// `index` is a multiple of 16.
    even: bool,
    ty: Type,
    rules: Rules,
    row_major: bool,
    /// Bytes from one component of a vector to the next.
    step: u32,
    /// The type is an array with an element for each vertex, and these are the bytes from one vertex to the next.
    corner: Option<u32>,
}

#[derive(Clone, Debug)]
pub(super) enum Spot {
    Pointer(H),
    Memory(Memory),
    /// Some components of a vector.
    Swizzle(Box<Spot>, Shape, [u8; 4]),
}

impl Memory {
    pub fn driver(offset: u32, ty: Type) -> Self {
        Self::new(Base::Driver, 0, offset, ty, Rules::Std140)
    }

    fn new(base: Base, block: u32, offset: u32, ty: Type, rules: Rules) -> Self {
        let (chosen, index) = (None, None);
        let (even, row_major, step, corner) = (true, false, 4, None);
        Self { base, block, chosen, offset, index, even, ty, rules, row_major, step, corner }
    }

    /// Memory between two stages, `start` bytes and `offset` more behind the start of its buffer.
    pub fn between(binding: u32, offset: u32, corner: Option<u32>, start: H, ty: Type) -> Self {
        let own = Self::new(Base::Stages(binding), 0, offset, ty, Rules::Std430);
        Self { index: Some(start), corner, ..own }
    }

    /// Bytes from one element of the array to the next.
    fn stride(&self, element: &Type) -> u32 {
        self.corner.unwrap_or_else(|| self.rules.array_stride(element, self.row_major))
    }
}

impl Writer<'_, '_> {
    pub fn uint(&mut self, v: u32) -> H {
        self.literal(Literal::U32(v))
    }

    pub fn int(&mut self, v: i32) -> H {
        self.literal(Literal::I32(v))
    }

    pub fn binary(&mut self, op: BinaryOperator, left: H, right: H) -> H {
        self.push(Expression::Binary { op, left, right })
    }

    pub fn convert(&mut self, expr: H, target: naga::Scalar) -> H {
        self.push(Expression::As { expr, target })
    }

    /// The value of an index as `u32`.
    fn index_value(&mut self, index: &Expr) -> Lowered<H> {
        let value = self.value(index)?;
        Ok(if index.ty == Type::UINT { value } else { self.convert(value, naga::Scalar::U32) })
    }

    /// The place that an expression names. None for a value without a place.
    pub fn spot(&mut self, e: &Expr) -> Lowered<Option<Spot>> {
        Ok(Some(match &e.kind {
            ExprKind::Variable(id) => self.variable(*id)?,
            ExprKind::Index(of, index) => {
                let Some(spot) = self.spot(of)? else { return Ok(None) };
                match spot {
                    Spot::Memory(m) => Spot::Memory(self.index_memory(m, index)?),
                    Spot::Pointer(base) => Spot::Pointer(self.access(base, index)?),
                    Spot::Swizzle(..) => {
                        let value = self.load_spot(&spot, &of.ty)?;
                        let own = self.local(&of.ty);
                        self.store(own, value);
                        Spot::Pointer(self.access(own, index)?)
                    }
                }
            }
            ExprKind::Member(of, i) => {
                let Some(spot) = self.spot(of)? else { return Ok(None) };
                match spot {
                    Spot::Memory(m) => Spot::Memory(member_of(m, *i)),
                    Spot::Pointer(base) => {
                        let index = member_index(&of.ty, *i);
                        Spot::Pointer(self.push(Expression::AccessIndex { base, index }))
                    }
                    other => other,
                }
            }
            ExprKind::Swizzle(of, pattern) => {
                let Some(spot) = self.spot(of)? else { return Ok(None) };
                let shape = of.shape().unwrap_or(Shape::vector(Scalar::Float, 4));
                Spot::Swizzle(spot.into(), shape, *pattern)
            }
            _ => return Ok(None),
        }))
    }

    pub fn access(&mut self, base: H, index: &Expr) -> Lowered<H> {
        if let Some(v) = index.constant() {
            return Ok(self.push(Expression::AccessIndex { base, index: v[0] }));
        }
        let index = self.index_value(index)?;
        Ok(self.push(Expression::Access { base, index }))
    }

    fn variable(&mut self, id: VariableId) -> Lowered<Spot> {
        let v = &self.m.shader.variables[id as usize];
        if let Some(pointer) = self.locals.get(&id) {
            return Ok(Spot::Pointer(*pointer));
        }
        if let Some(spot) = self.staged(id) {
            return Ok(spot);
        }
        let place = matches!(v.storage, Storage::Uniform | Storage::Buffer).then(|| self.m.place(id));
        if v.storage == Storage::Uniform
            && let Some(known) = v.known
        {
            use crate::glsl::builtin::Variable as Known;
            let offset =
                if known == Known::NumSamples { driver::DEPTH_RANGE + 12 } else { driver::DEPTH_RANGE };
            return Ok(Spot::Memory(Memory::driver(offset, v.ty.clone())));
        }
        Ok(match (v.storage, place.transpose()?) {
            (_, Some(Place::Uniform { offset, .. })) => {
                Spot::Memory(Memory::new(Base::Default, 0, *offset, v.ty.clone(), Rules::Std140))
            }
            (storage, Some(Place::Block(first))) => {
                let base = if storage == Storage::Buffer { Base::Storage(id) } else { Base::Block };
                Spot::Memory(Memory::new(base, *first, 0, v.ty.clone(), v.layout.packing.into()))
            }
            _ => {
                let global = self.m.global(id);
                Spot::Pointer(self.push(Expression::GlobalVariable(global)))
            }
        })
    }

    pub fn index_memory(&mut self, mut m: Memory, index: &Expr) -> Lowered<Memory> {
        let known = index.constant().map(|v| v[0]);
        let is_block = matches!(m.base, Base::Block | Base::Storage(_)) && m.offset == 0 && m.index.is_none();
        let (stride, element, step) = match m.ty.clone() {
            // The index of an array of blocks chooses a buffer.
            Type::Array(of, len) if is_block && self.is_block_array(&m) => {
                m.ty = (*of).clone();
                match known {
                    Some(i) => m.block += i,
                    None => {
                        let i = self.value(index)?;
                        let i = self.convert(i, naga::Scalar::I32);
                        m.chosen = Some((i, len.unwrap_or(1)));
                    }
                }
                return Ok(m);
            }
            Type::Array(of, _) => (m.stride(&of), (*of).clone(), 4),
            Type::Value(s) if s.is_matrix() => {
                let stride = m.rules.matrix_stride(s, m.row_major);
                let column = Type::Value(s.element());
                if m.row_major { (4, column, stride) } else { (stride, column, 4) }
            }
            Type::Value(s) => (m.step, Type::Value(s.element()), 4),
            other => return Err(format!("a {other} has no elements")),
        };
        (m.ty, m.step, m.corner) = (element, step, None);
        match known {
            Some(i) => m.offset += i * stride,
            None => {
                let index = self.index_value(index)?;
                let stride_value = self.uint(stride);
                let bytes = self.binary(BinaryOperator::Multiply, index, stride_value);
                m.index = Some(match m.index {
                    Some(before) => self.binary(BinaryOperator::Add, before, bytes),
                    None => bytes,
                });
                m.even &= stride % 16 == 0;
            }
        }
        Ok(m)
    }

    fn is_block_array(&self, m: &Memory) -> bool {
        // The type of a block array is an array of the structure of the block, and nothing was taken from it yet.
        let own = |ty: &Type| *ty == m.ty;
        match m.base {
            Base::Storage(id) => own(&self.m.shader.variables[id as usize].ty) && m.chosen.is_none(),
            Base::Block => {
                let mut all = self.m.shader.variables.iter();
                m.chosen.is_none() && all.any(|v| v.block.is_some() && own(&v.ty))
            }
            _ => false,
        }
    }

    /// The pointer to one number in a buffer, and the component if it is a part of a vector.
    fn word(&mut self, m: &Memory, block: u32, offset: u32) -> Lowered<(H, WordPart)> {
        let linked = self.m.linked;
        let (group, binding, bytes, access) = match m.base {
            Base::Default => (UNIFORMS, DEFAULT_BLOCK, linked.uniform_size, Access::Uniform),
            Base::Driver => {
                (UNIFORMS, DRIVER_BLOCK, driver::size(linked.samplers.len()) as u32, Access::Uniform)
            }
            Base::Block => {
                (UNIFORMS, FIRST_BLOCK + block, linked.blocks[block as usize].size, Access::Uniform)
            }
            Base::Storage(id) => {
                let access = if self.m.atomics.contains(&id) {
                    Access::Atomic
                } else if linked.storage[block as usize].readonly {
                    Access::Read
                } else {
                    Access::Write
                };
                (STORAGE, block, 0, access)
            }
            Base::Stages(binding) => (STAGES, binding, 0, Access::Write),
        };
        let global = self.m.buffer(group, binding, bytes, access);
        let base = self.push(Expression::GlobalVariable(global));
        if access != Access::Uniform {
            let pointer = match m.index {
                None => self.push(Expression::AccessIndex { base, index: offset / 4 }),
                Some(index) => {
                    let offset = self.uint(offset);
                    let at = self.binary(BinaryOperator::Add, index, offset);
                    let two = self.uint(2);
                    let index = self.binary(BinaryOperator::ShiftRight, at, two);
                    self.push(Expression::Access { base, index })
                }
            };
            return Ok((pointer, WordPart::Whole));
        }
        let Some(index) = m.index else {
            let index = (offset / 16).min(bytes.div_ceil(16).saturating_sub(1));
            let pointer = self.push(Expression::AccessIndex { base, index });
            return Ok((pointer, WordPart::Known(offset / 4 % 4)));
        };
        let offset_value = self.uint(offset);
        let at = self.binary(BinaryOperator::Add, index, offset_value);
        let four = self.uint(4);
        let vector = self.binary(BinaryOperator::ShiftRight, at, four);
        let pointer = self.push(Expression::Access { base, index: vector });
        if m.even {
            return Ok((pointer, WordPart::Known(offset / 4 % 4)));
        }
        let two = self.uint(2);
        let word = self.binary(BinaryOperator::ShiftRight, at, two);
        let three = self.uint(3);
        Ok((pointer, WordPart::Found(self.binary(BinaryOperator::And, word, three))))
    }

    /// Reads four numbers of a uniform, or takes them from an earlier read.
    fn vector_at(&mut self, m: &Memory, block: u32, offset: u32) -> Lowered<(H, WordPart)> {
        let base = match m.base {
            Base::Default => 0,
            Base::Driver => 1,
            _ => 2,
        };
        let key = (base, block, offset / 16);
        if m.index.is_none()
            && let Some(known) = self.loaded.iter().find_map(|l| l.get(&key))
        {
            return Ok((*known, WordPart::Known(offset / 4 % 4)));
        }
        let (pointer, part) = self.word(m, block, offset)?;
        let value = self.load(pointer);
        if m.index.is_none()
            && let Some(own) = self.loaded.last_mut()
        {
            own.insert(key, value);
        }
        Ok((value, part))
    }

    fn load_vector(&mut self, m: &Memory, block: u32, shape: Shape) -> Lowered<H> {
        let storage = matches!(m.base, Base::Storage(_) | Base::Stages(_));
        let rows = shape.rows;
        let words = if !storage && m.step == 4 && (m.even || m.index.is_none()) {
            // All of it is in one vector.
            let (vector, part) = self.vector_at(m, block, m.offset)?;
            let WordPart::Known(first) = part else { return Err("a uniform has no place".into()) };
            self.components(vector, first, rows, 4)
        } else {
            let mut parts = Vec::with_capacity(rows as usize);
            for i in 0..u32::from(rows) {
                let offset = m.offset + i * m.step;
                parts.push(if storage {
                    let (pointer, _) = self.word(m, block, offset)?;
                    self.load(pointer)
                } else {
                    let (vector, part) = self.vector_at(m, block, offset)?;
                    match part {
                        WordPart::Known(index) => self.push(Expression::AccessIndex { base: vector, index }),
                        WordPart::Found(index) => self.push(Expression::Access { base: vector, index }),
                        WordPart::Whole => vector,
                    }
                });
            }
            self.compose(Shape::vector(Scalar::Uint, rows), parts)
        };
        Ok(self.typed_words(words, shape))
    }

    /// Some components of a vector that stand side by side.
    pub fn components(&mut self, vector: H, first: u32, count: u8, of: u8) -> H {
        if count == 1 {
            return self.push(Expression::AccessIndex { base: vector, index: first });
        }
        if first == 0 && count == of {
            return vector;
        }
        let pattern = std::array::from_fn(|i| component(first as u8 + i as u8));
        self.push(Expression::Swizzle { size: size(count), vector, pattern })
    }

    pub fn compose(&mut self, shape: Shape, mut components: Vec<H>) -> H {
        if shape.is_scalar() && components.len() == 1 {
            return components.remove(0);
        }
        let ty = self.m.ty(&Type::Value(shape));
        self.push(Expression::Compose { ty, components })
    }

    /// Numbers of a buffer with their type.
    fn typed_words(&mut self, words: H, shape: Shape) -> H {
        match shape.scalar {
            Scalar::Uint => words,
            Scalar::Bool => {
                let zero = self.m.ty(&Type::Value(shape.with_scalar(Scalar::Uint)));
                let zero = self.push(Expression::ZeroValue(zero));
                self.binary(BinaryOperator::NotEqual, words, zero)
            }
            _ => {
                let ty = self.m.ty(&Type::Value(shape));
                self.push(Expression::Bitcast { expr: words, ty })
            }
        }
    }

    pub fn as_word(&mut self, value: H, scalar: Scalar) -> H {
        match scalar {
            Scalar::Uint => value,
            Scalar::Bool => self.convert(value, naga::Scalar::U32),
            _ => {
                let ty = self.m.ty(&Type::UINT);
                self.push(Expression::Bitcast { expr: value, ty })
            }
        }
    }

    fn load_memory(&mut self, m: &Memory, block: u32) -> Lowered<H> {
        match &m.ty {
            Type::Value(s) if s.is_matrix() => {
                let columns = (0..s.columns).map(|i| self.load_memory(&column_of(m, i), block));
                let columns = columns.collect::<Lowered<_>>()?;
                Ok(self.compose(*s, columns))
            }
            Type::Value(s) => self.load_vector(m, block, *s),
            Type::Array(of, len) => {
                let stride = m.stride(of);
                let element = |i| Memory {
                    offset: m.offset + i * stride,
                    ty: (**of).clone(),
                    corner: None,
                    ..m.clone()
                };
                let parts = (0..len.unwrap_or(0)).map(|i| self.load_memory(&element(i), block));
                let components = parts.collect::<Lowered<_>>()?;
                let ty = self.m.ty(&m.ty);
                Ok(self.push(Expression::Compose { ty, components }))
            }
            Type::Struct(s) => {
                let mut components = Vec::new();
                for (i, member) in s.members.iter().enumerate() {
                    if has_numbers(&member.ty) {
                        components.push(self.load_memory(&member_of(m.clone(), i as u32), block)?);
                    }
                }
                let ty = self.m.ty(&m.ty);
                Ok(self.push(Expression::Compose { ty, components }))
            }
            other => Err(format!("a {other} has no value")),
        }
    }

    fn store_memory(&mut self, m: &Memory, block: u32, value: H) -> Lowered<()> {
        let part = |w: &mut Self, i: u32| w.push(Expression::AccessIndex { base: value, index: i });
        match &m.ty {
            Type::Value(s) if s.is_matrix() => (0..s.columns).try_for_each(|i| {
                let column = part(self, i.into());
                self.store_memory(&column_of(m, i), block, column)
            }),
            Type::Value(s) => (0..u32::from(s.rows)).try_for_each(|i| {
                let word = if s.is_scalar() { value } else { part(self, i) };
                let word = self.as_word(word, s.scalar);
                let (pointer, _) = self.word(m, block, m.offset + i * m.step)?;
                self.store(pointer, word);
                Ok(())
            }),
            Type::Array(of, len) => {
                let stride = m.stride(of);
                (0..len.unwrap_or(0)).try_for_each(|i| {
                    let element = Memory {
                        offset: m.offset + i * stride,
                        ty: (**of).clone(),
                        corner: None,
                        ..m.clone()
                    };
                    let value = part(self, i);
                    self.store_memory(&element, block, value)
                })
            }
            Type::Struct(s) => (0..s.members.len() as u32).try_for_each(|i| {
                let value = part(self, i);
                self.store_memory(&member_of(m.clone(), i), block, value)
            }),
            other => Err(format!("a {other} has no value")),
        }
    }

    pub fn load_spot(&mut self, spot: &Spot, ty: &Type) -> Lowered<H> {
        match spot {
            Spot::Pointer(p) if self.has_atomics(*p) => self.load_atomics(*p, ty),
            Spot::Pointer(p) => Ok(self.load(*p)),
            Spot::Memory(m) => {
                let loaded =
                    self.choose(m.block, m.chosen, Some(ty), &mut |w, b| w.load_memory(m, b).map(Some))?;
                loaded.ok_or_else(|| "a buffer has no value".into())
            }
            Spot::Swizzle(of, shape, pattern) => {
                let vector = self.load_spot(of, &Type::Value(*shape))?;
                let count = ty.shape().map_or(1, |s| s.rows);
                Ok(self.swizzle(vector, *pattern, count))
            }
        }
    }

    pub fn swizzle(&mut self, vector: H, pattern: [u8; 4], count: u8) -> H {
        if count == 1 {
            return self.push(Expression::AccessIndex { base: vector, index: pattern[0].into() });
        }
        self.push(Expression::Swizzle { size: size(count), vector, pattern: pattern.map(component) })
    }

    pub fn store_spot(&mut self, spot: &Spot, ty: &Type, value: H) -> Lowered<()> {
        match spot {
            Spot::Pointer(p) if self.has_atomics(*p) => return self.store_atomics(*p, ty, value),
            Spot::Pointer(p) => self.store(*p, value),
            Spot::Memory(m) => {
                self.choose(m.block, m.chosen, None, &mut |w, b| w.store_memory(m, b, value).map(|()| None))?;
            }
            Spot::Swizzle(of, shape, pattern) => {
                let count = ty.shape().map_or(1, |s| s.rows);
                for (i, to) in pattern[..count as usize].iter().enumerate() {
                    let part = if count == 1 {
                        value
                    } else {
                        self.push(Expression::AccessIndex { base: value, index: i as u32 })
                    };
                    self.store_component(of, *shape, *to, part)?;
                }
            }
        }
        Ok(())
    }

    fn store_component(&mut self, of: &Spot, shape: Shape, to: u8, value: H) -> Lowered<()> {
        let element = Type::Value(shape.element());
        match of {
            Spot::Pointer(base) => {
                let pointer = self.push(Expression::AccessIndex { base: *base, index: to.into() });
                self.store(pointer, value);
                Ok(())
            }
            Spot::Memory(m) => {
                let part =
                    Memory { offset: m.offset + u32::from(to) * m.step, ty: element.clone(), ..m.clone() };
                self.store_spot(&Spot::Memory(part), &element, value)
            }
            Spot::Swizzle(inner, shape, pattern) => {
                self.store_component(inner, *shape, pattern[to as usize], value)
            }
        }
    }

    /// Whether a pointer leads to a shared variable that atomic functions work on.
    fn has_atomics(&self, pointer: H) -> bool {
        if self.m.atomics.is_empty() {
            return false;
        }
        let mut at = pointer;
        loop {
            match &self.function.expressions[at] {
                Expression::Access { base, .. } | Expression::AccessIndex { base, .. } => at = *base,
                Expression::GlobalVariable(g) => {
                    let known = |id: &VariableId| {
                        self.m.shader.variables[*id as usize].storage == Storage::Shared
                            && self.m.known_global(*id) == Some(*g)
                    };
                    return self.m.atomics.iter().any(known);
                }
                _ => return false,
            }
        }
    }

    /// Values with atomic parts can only be read part by part.
    fn load_atomics(&mut self, pointer: H, ty: &Type) -> Lowered<H> {
        let part = |w: &mut Self, i: u32, ty: &Type| {
            let inner = w.push(Expression::AccessIndex { base: pointer, index: i });
            w.load_atomics(inner, ty)
        };
        let components = match ty {
            Type::Array(of, len) => {
                (0..len.unwrap_or(0)).map(|i| part(self, i, of)).collect::<Lowered<_>>()?
            }
            Type::Struct(s) => {
                let parts = s.members.iter().enumerate().map(|(i, m)| part(self, i as u32, &m.ty));
                parts.collect::<Lowered<_>>()?
            }
            _ => return Ok(self.load(pointer)),
        };
        let ty = self.m.ty(ty);
        Ok(self.push(Expression::Compose { ty, components }))
    }

    fn store_atomics(&mut self, pointer: H, ty: &Type, value: H) -> Lowered<()> {
        let mut part = |i: u32, ty: &Type| {
            let to = self.push(Expression::AccessIndex { base: pointer, index: i });
            let from = self.push(Expression::AccessIndex { base: value, index: i });
            self.store_atomics(to, ty, from)
        };
        match ty {
            Type::Array(of, len) => (0..len.unwrap_or(0)).try_for_each(|i| part(i, of)),
            Type::Struct(s) => s.members.iter().enumerate().try_for_each(|(i, m)| part(i as u32, &m.ty)),
            _ => {
                self.statement(Statement::Store { pointer, value });
                Ok(())
            }
        }
    }

    /// The pointer to one whole number, for an atomic function, and the number of the buffer if it is in one.
    pub fn atomic_pointer(&mut self, spot: &Spot) -> Lowered<H> {
        match spot {
            Spot::Pointer(p) => Ok(*p),
            Spot::Memory(m) if m.chosen.is_none() => Ok(self.word(m, m.block, m.offset)?.0),
            _ => Err("an atomic function needs one place".into()),
        }
    }

    /// The number of elements of the array at the end of a storage buffer.
    pub fn length(&mut self, spot: &Spot) -> Lowered<H> {
        let Spot::Memory(m) = spot else { return Err("this array has no size".into()) };
        let Type::Array(of, _) = &m.ty else { return Err("this is no array".into()) };
        let Base::Storage(id) = m.base else { return Err("this is no storage buffer".into()) };
        let stride = m.rules.array_stride(of, m.row_major);
        let whole = Memory { offset: 0, index: None, ..m.clone() };
        let _ = self.word(&whole, m.block, 0)?;
        let access = if self.m.atomics.contains(&id) { Access::Atomic } else { Access::Write };
        let global = self.m.buffer(STORAGE, m.block, 0, access);
        let global = self.push(Expression::GlobalVariable(global));
        let words = self.push(Expression::ArrayLength(global));
        let before = self.uint(m.offset / 4);
        let words = self.binary(BinaryOperator::Subtract, words, before);
        let stride = self.uint(stride / 4);
        let count = self.binary(BinaryOperator::Divide, words, stride);
        Ok(self.convert(count, naga::Scalar::I32))
    }

    /// The first sampler or image that an expression names, and what is added to its number when the shader runs.
    pub fn opaque(&mut self, e: &Expr) -> Lowered<(u32, Option<(H, u32)>)> {
        match &e.kind {
            ExprKind::Variable(id) => {
                if let Some(first) = self.samplers.get(id) {
                    return Ok((*first, None));
                }
                match self.m.place(*id)? {
                    Place::Uniform { first, .. } => Ok((*first, None)),
                    _ => Err("a sampler has no place".into()),
                }
            }
            ExprKind::Index(of, index) => {
                let (first, chosen) = self.opaque(of)?;
                let stride = opaque_count(&e.ty);
                if let Some(v) = index.constant() {
                    return Ok((first + v[0] * stride, chosen));
                }
                let value = self.value(index)?;
                let value = self.convert(value, naga::Scalar::I32);
                let stride_value = self.int(stride as i32);
                let value = self.binary(BinaryOperator::Multiply, value, stride_value);
                let count = opaque_count(&of.ty);
                Ok((
                    first,
                    Some(match chosen {
                        None => (value, count),
                        Some((before, all)) => (self.binary(BinaryOperator::Add, before, value), all),
                    }),
                ))
            }
            ExprKind::Member(of, i) => {
                let (first, chosen) = self.opaque(of)?;
                let Type::Struct(s) = &of.ty else { return Err("a sampler has no place".into()) };
                let before: u32 = s.members[..*i as usize].iter().map(|m| opaque_count(&m.ty)).sum();
                Ok((first + before, chosen))
            }
            _ => Err("a sampler must be a uniform".into()),
        }
    }
}

/// Which part of a vector a number is.
#[derive(Clone, Copy)]
enum WordPart {
    Whole,
    Known(u32),
    Found(H),
}

pub(super) fn component(i: u8) -> SwizzleComponent {
    [SwizzleComponent::X, SwizzleComponent::Y, SwizzleComponent::Z, SwizzleComponent::W][(i & 3) as usize]
}

/// The place of a member among those that have numbers.
pub(super) fn member_index(ty: &Type, member: u32) -> u32 {
    let Type::Struct(s) = ty else { return member };
    s.members[..member as usize].iter().filter(|m| has_numbers(&m.ty)).count() as u32
}

fn member_of(m: Memory, i: u32) -> Memory {
    let Type::Struct(s) = &m.ty else { return m };
    let (offsets, _) = m.rules.offsets(s, m.row_major);
    let member = &s.members[i as usize];
    let (ty, row_major) = (member.ty.clone(), m.row_major || member.row_major);
    Memory { offset: m.offset + offsets[i as usize], ty, row_major, ..m }
}

fn column_of(m: &Memory, i: u8) -> Memory {
    let shape = m.ty.shape().unwrap_or(Shape::vector(Scalar::Float, 4));
    let stride = m.rules.matrix_stride(shape, m.row_major);
    let (by, step) = if m.row_major { (4, stride) } else { (stride, 4) };
    Memory { offset: m.offset + u32::from(i) * by, ty: Type::Value(shape.element()), step, ..m.clone() }
}
