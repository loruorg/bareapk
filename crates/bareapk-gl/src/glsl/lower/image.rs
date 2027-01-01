//! Images, atomic functions and barriers.

use naga::{
    AtomicFunction, Barrier, BinaryOperator as Op, Expression, ImageClass, ImageDimension, ImageQuery,
    MathFunction as M, PredeclaredType, Statement, StorageAccess, StorageFormat, TypeInner,
};

use super::function::{H, Writer};
use super::memory::{Memory, Spot};
use super::module::Access;
use super::{COUNTERS, Lowered, STORAGE, driver};
use crate::glsl::builtin::{AtomicOp, BarrierKind, CounterOp, Function};
use crate::glsl::link::{IMAGE_HEAD, ImageSlot};
use crate::glsl::tree::Expr;
use crate::glsl::types::{Dim, Image, Scalar, Type};

/// The format of an image from the number that OpenGL has for it.
pub fn storage_format(gl: u32) -> Option<StorageFormat> {
    Some(match gl {
        0x8814 => StorageFormat::Rgba32Float,
        0x881a => StorageFormat::Rgba16Float,
        0x822e => StorageFormat::R32Float,
        0x8058 => StorageFormat::Rgba8Unorm,
        0x8f97 => StorageFormat::Rgba8Snorm,
        0x8d82 => StorageFormat::Rgba32Sint,
        0x8d88 => StorageFormat::Rgba16Sint,
        0x8d8e => StorageFormat::Rgba8Sint,
        0x8235 => StorageFormat::R32Sint,
        0x8d70 => StorageFormat::Rgba32Uint,
        0x8d76 => StorageFormat::Rgba16Uint,
        0x8d7c => StorageFormat::Rgba8Uint,
        0x8236 => StorageFormat::R32Uint,
        0x8230 => StorageFormat::Rg32Float,
        0x822f => StorageFormat::Rg16Float,
        0x822d => StorageFormat::R16Float,
        0x8229 => StorageFormat::R8Unorm,
        _ => return None,
    })
}

fn atomic(op: AtomicOp, compare: Option<H>) -> AtomicFunction {
    match op {
        AtomicOp::Add => AtomicFunction::Add,
        AtomicOp::Min => AtomicFunction::Min,
        AtomicOp::Max => AtomicFunction::Max,
        AtomicOp::And => AtomicFunction::And,
        AtomicOp::Or => AtomicFunction::InclusiveOr,
        AtomicOp::Xor => AtomicFunction::ExclusiveOr,
        AtomicOp::Exchange => AtomicFunction::Exchange { compare: None },
        AtomicOp::CompareSwap => AtomicFunction::Exchange { compare },
    }
}

impl Writer<'_, '_> {
    pub fn special(&mut self, f: Function, args: &[Expr], result: &Type) -> Lowered<Option<H>> {
        match f {
            Function::ImageSize | Function::ImageLoad | Function::ImageStore | Function::ImageAtomic(_) => {
                self.image(f, args, result)
            }
            Function::Atomic(op) => self.atomic(op, args).map(Some),
            Function::Counter(op) => self.counter(op, &args[0]).map(Some),
            Function::EmitVertex => self.emit_vertex().map(|()| None),
            Function::EndPrimitive => {
                self.end_primitive();
                Ok(None)
            }
            Function::Barrier(kind) => {
                let all = Barrier::STORAGE | Barrier::WORK_GROUP | Barrier::TEXTURE;
                self.statement(match kind {
                    BarrierKind::Control => Statement::ControlBarrier(all),
                    BarrierKind::Storage => Statement::MemoryBarrier(Barrier::STORAGE),
                    BarrierKind::Shared => Statement::MemoryBarrier(Barrier::WORK_GROUP),
                    BarrierKind::Image => Statement::MemoryBarrier(Barrier::TEXTURE),
                    BarrierKind::Group => Statement::MemoryBarrier(Barrier::STORAGE | Barrier::TEXTURE),
                });
                Ok(None)
            }
            // The value at the middle of the pixel stands for those beside it.
            Function::InterpolateAtCentroid => self.value(&args[0]).map(Some),
            Function::InterpolateAtOffset => {
                let value = self.value(&args[0])?;
                let offset = self.value(&args[1])?;
                Ok(Some(self.beside(value, offset, args[0].shape().map_or(1, |s| s.rows))))
            }
            Function::InterpolateAtSample => {
                let value = self.value(&args[0])?;
                let sample = self.value(&args[1])?;
                let place = self.place_of_sample(sample)?;
                let middle = self.constant(&Type::vector(Scalar::Float, 2), &[0.5f32.to_bits(); 2]);
                let offset = self.binary(Op::Subtract, place, middle);
                Ok(Some(self.beside(value, offset, args[0].shape().map_or(1, |s| s.rows))))
            }
            _ => Err(format!("the function {f:?} is not written")),
        }
    }

    /// An input at another place of the pixel, from the way in which it changes there.
    fn beside(&mut self, start: H, offset: H, rows: u8) -> H {
        let mut value = start;
        for (i, axis) in [naga::DerivativeAxis::X, naga::DerivativeAxis::Y].into_iter().enumerate() {
            let ctrl = naga::DerivativeControl::None;
            let slope = self.push(Expression::Derivative { axis, ctrl, expr: start });
            let by = self.push(Expression::AccessIndex { base: offset, index: i as u32 });
            let by = self.splat(by, rows);
            let part = self.binary(Op::Multiply, slope, by);
            value = self.binary(Op::Add, value, part);
        }
        value
    }

    /// Where a sample lies in its pixel, from 0 to 1. A pixel with one sample has it in the middle.
    pub fn place_of_sample(&mut self, sample: H) -> Lowered<H> {
        let pair = Type::vector(Scalar::Float, 2);
        let count = Memory::driver(driver::DEPTH_RANGE + 12, Type::INT);
        let count = self.load_spot(&Spot::Memory(count), &Type::INT)?;
        let one = self.int(1);
        let mut place = self.constant(&pair, &[0.5f32.to_bits(); 2]);
        for (i, at) in crate::limits::SAMPLE_PLACES.iter().enumerate() {
            let own = self.constant(&pair, &at.map(f32::to_bits));
            let number = self.int(i as i32);
            let is_own = self.binary(Op::Equal, sample, number);
            let several = self.binary(Op::Greater, count, one);
            let condition = self.binary(Op::LogicalAnd, is_own, several);
            place = self.push(Expression::Select { condition, accept: own, reject: place });
        }
        Ok(place)
    }

    fn image(&mut self, f: Function, args: &[Expr], result: &Type) -> Lowered<Option<H>> {
        let Type::Image(ty) = args[0].ty else { return Err("this is no image".into()) };
        let (first, chosen) = self.opaque(&args[0])?;
        let values = args[1..].iter().map(|a| self.value(a)).collect::<Lowered<Vec<_>>>()?;
        let wanted = Some(result).filter(|r| **r != Type::Void);
        self.choose(first, chosen, wanted, &mut |w, slot| {
            if f == Function::ImageSize && ty.dim == Dim::Buffer {
                let count = Memory::driver(driver::IMAGES + 4 * slot, Type::INT);
                return w.load_spot(&Spot::Memory(count), &Type::INT).map(Some);
            }
            if let Some(block) = w.m.linked.images[slot as usize].block {
                return w.counted_image(f, block, ty, &values);
            }
            let image = w.image_global(slot, ty)?;
            let image = w.push(Expression::GlobalVariable(image));
            if f == Function::ImageSize {
                return w.image_size(image, ty).map(Some);
            }
            let (coordinate, array_index) = w.image_place(values[0], ty);
            Ok(match f {
                Function::ImageLoad => {
                    let (sample, level) = (None, None);
                    Some(w.push(Expression::ImageLoad { image, coordinate, array_index, sample, level }))
                }
                Function::ImageStore => {
                    w.statement(Statement::ImageStore { image, coordinate, array_index, value: values[1] });
                    None
                }
                _ => return Err("nobody has said that the shader counts in this image".into()),
            })
        })
    }

    /// A function on an image whose texels lie in a buffer as words, behind its size.
    fn counted_image(&mut self, f: Function, block: u32, ty: Image, values: &[H]) -> Lowered<Option<H>> {
        let global = self.m.buffer(STORAGE, block, 0, Access::Atomic);
        let base = self.push(Expression::GlobalVariable(global));
        let mut size = [0; 3].map(|_| base);
        for (i, size) in size.iter_mut().enumerate() {
            let pointer = self.push(Expression::AccessIndex { base, index: i as u32 });
            let value = self.load(pointer);
            *size = self.convert(value, naga::Scalar::I32);
        }
        if f == Function::ImageSize {
            if ty.array && ty.dim == Dim::Cube {
                let six = self.int(6);
                size[2] = self.binary(Op::Divide, size[2], six);
            }
            let count = if ty.array || ty.dim == Dim::D3 { 3 } else { 2 };
            let ty = self.m.ty(&Type::vector(Scalar::Int, count));
            let components = size[..usize::from(count)].to_vec();
            return Ok(Some(self.push(Expression::Compose { ty, components })));
        }
        let (place, layer) = if ty.dim == Dim::D3 {
            let z = self.push(Expression::AccessIndex { base: values[0], index: 2 });
            (values[0], Some(z))
        } else {
            self.image_place(values[0], ty)
        };
        let x = self.push(Expression::AccessIndex { base: place, index: 0 });
        let mut row = self.push(Expression::AccessIndex { base: place, index: 1 });
        if let Some(layer) = layer {
            let rows = self.binary(Op::Multiply, layer, size[1]);
            row = self.binary(Op::Add, row, rows);
        }
        let start = self.binary(Op::Multiply, row, size[0]);
        let texel = self.binary(Op::Add, start, x);
        let head = self.int(IMAGE_HEAD as i32 / 4);
        let index = self.binary(Op::Add, texel, head);
        let index = self.convert(index, naga::Scalar::U32);
        let pointer = self.push(Expression::Access { base, index });
        let number = Type::vector(ty.scalar, 1);
        let handle = self.m.ty(&number);
        let from_word = |w: &mut Self, word: H| {
            if ty.scalar == Scalar::Uint {
                word
            } else {
                w.push(Expression::Bitcast { expr: word, ty: handle })
            }
        };
        match f {
            Function::ImageLoad => {
                let word = self.load(pointer);
                let red = from_word(self, word);
                let zero = self.constant(&number, &[0]);
                let one =
                    self.constant(&number, &[if ty.scalar == Scalar::Float { 1.0f32.to_bits() } else { 1 }]);
                let ty = self.m.ty(&Type::vector(ty.scalar, 4));
                Ok(Some(self.push(Expression::Compose { ty, components: vec![red, zero, zero, one] })))
            }
            Function::ImageStore => {
                let red = self.push(Expression::AccessIndex { base: values[1], index: 0 });
                let word = self.as_word(red, ty.scalar);
                self.store(pointer, word);
                Ok(None)
            }
            Function::ImageAtomic(op) => {
                let words: Vec<H> = values[1..].iter().map(|v| self.as_word(*v, ty.scalar)).collect();
                let before = self.count_at(op, pointer, &words, ty.scalar == Scalar::Int)?;
                Ok(Some(from_word(self, before)))
            }
            _ => Err("this function does not work on images".into()),
        }
    }

    /// An atomic function on a word in memory. Gives the old one.
    fn count_at(&mut self, op: AtomicOp, pointer: H, words: &[H], signed: bool) -> Lowered<H> {
        let scalar = naga::Scalar::U32;
        if signed && matches!(op, AtomicOp::Min | AtomicOp::Max) {
            return self.signed_atomic(op, pointer, words[0]);
        }
        Ok(match (op, words) {
            (AtomicOp::CompareSwap, [compare, value]) => self.exchange(pointer, *compare, *value, scalar).0,
            _ => self.run_atomic(pointer, atomic(op, None), words[0], scalar),
        })
    }

    fn image_global(&mut self, slot: u32, ty: Image) -> Lowered<naga::Handle<naga::GlobalVariable>> {
        if let Some(known) = self.m.images.get(&slot) {
            return Ok(*known);
        }
        let own = &self.m.linked.images[slot as usize];
        let other = self.m.options.images.iter().find(|(i, _)| *i == slot).map(|(_, format)| *format);
        let format = other.or_else(|| format_of(own)).ok_or("an image has an unknown format")?;
        let mut access = StorageAccess::LOAD | StorageAccess::STORE;
        if own.readonly {
            access.remove(StorageAccess::STORE);
        }
        if own.writeonly && !own.readonly {
            access.remove(StorageAccess::LOAD);
        }
        let (dim, arrayed) = match ty.dim {
            Dim::D3 => (ImageDimension::D3, false),
            Dim::D2 => (ImageDimension::D2, ty.array),
            Dim::Cube => (ImageDimension::D2, true),
            Dim::Buffer => (ImageDimension::D2, false),
        };
        let class = ImageClass::Storage { format, access };
        Ok(self.m.add_image(slot, TypeInner::Image { dim, arrayed, class }))
    }

    fn image_place(&mut self, place: H, ty: Image) -> (H, Option<H>) {
        let layers = ty.array || ty.dim == Dim::Cube;
        if ty.dim == Dim::Buffer {
            let width = self.int(super::BUFFER_TEXTURE_WIDTH as i32);
            let x = self.binary(Op::Modulo, place, width);
            let y = self.binary(Op::Divide, place, width);
            let ty = self.m.ty(&Type::vector(Scalar::Int, 2));
            return (self.push(Expression::Compose { ty, components: vec![x, y] }), None);
        }
        if !layers {
            return (place, None);
        }
        let layer = self.push(Expression::AccessIndex { base: place, index: 2 });
        (self.components(place, 0, 2, 3), Some(layer))
    }

    fn image_size(&mut self, image: H, ty: Image) -> Lowered<H> {
        let size = self.push(Expression::ImageQuery { image, query: ImageQuery::Size { level: None } });
        let size = self.convert(size, naga::Scalar::I32);
        if !ty.array {
            return Ok(size);
        }
        let layers = self.push(Expression::ImageQuery { image, query: ImageQuery::NumLayers });
        let mut layers = self.convert(layers, naga::Scalar::I32);
        if ty.dim == Dim::Cube {
            let six = self.int(6);
            layers = self.binary(Op::Divide, layers, six);
        }
        let ty = self.m.ty(&Type::vector(Scalar::Int, 3));
        Ok(self.push(Expression::Compose { ty, components: vec![size, layers] }))
    }

    fn atomic(&mut self, op: AtomicOp, args: &[Expr]) -> Lowered<H> {
        let spot = self.spot(&args[0])?.ok_or("an atomic function needs a place")?;
        // Storage buffers hold numbers without a sign.
        let in_buffer = matches!(spot, Spot::Memory(_));
        let signed = args[0].ty == Type::INT;
        let mut values = Vec::new();
        for a in &args[1..] {
            let value = self.value(a)?;
            values.push(if in_buffer && signed { self.as_word(value, Scalar::Int) } else { value });
        }
        let pointer = self.atomic_pointer(&spot)?;
        let scalar = if in_buffer || !signed { naga::Scalar::U32 } else { naga::Scalar::I32 };
        let before = if in_buffer && signed && matches!(op, AtomicOp::Min | AtomicOp::Max) {
            self.signed_atomic(op, pointer, values[0])?
        } else if op == AtomicOp::CompareSwap {
            self.exchange(pointer, values[0], values[1], scalar).0
        } else {
            self.run_atomic(pointer, atomic(op, None), values[0], scalar)
        };
        if in_buffer && signed {
            let ty = self.m.ty(&Type::INT);
            return Ok(self.push(Expression::Bitcast { expr: before, ty }));
        }
        Ok(before)
    }

    fn run_atomic(&mut self, pointer: H, fun: AtomicFunction, value: H, scalar: naga::Scalar) -> H {
        let ty = self.m.insert(TypeInner::Scalar(scalar));
        let result = self.push(Expression::AtomicResult { ty, comparison: false });
        self.statement(Statement::Atomic { pointer, fun, value, result: Some(result) });
        result
    }

    /// Writes a value if the old one is as expected. Gives the old value, and whether it was.
    fn exchange(&mut self, pointer: H, compare: H, value: H, scalar: naga::Scalar) -> (H, H) {
        let special = PredeclaredType::AtomicCompareExchangeWeakResult(scalar);
        let ty = self.m.module.generate_predeclared_type(special);
        let result = self.push(Expression::AtomicResult { ty, comparison: true });
        let fun = AtomicFunction::Exchange { compare: Some(compare) };
        self.statement(Statement::Atomic { pointer, fun, value, result: Some(result) });
        let old = self.push(Expression::AccessIndex { base: result, index: 0 });
        (old, self.push(Expression::AccessIndex { base: result, index: 1 }))
    }

    /// The smaller or larger one of two numbers with a sign, in memory without one: tries until nobody was faster.
    fn signed_atomic(&mut self, op: AtomicOp, pointer: H, value: H) -> Lowered<H> {
        let seen = self.local(&Type::UINT);
        let first = self.load(pointer);
        self.store(seen, first);
        let fun = if op == AtomicOp::Min { M::Min } else { M::Max };
        let int = self.m.ty(&Type::INT);
        let uint = self.m.ty(&Type::UINT);
        let body = self.inner(|w| {
            let old = w.load(seen);
            let a = w.push(Expression::Bitcast { expr: old, ty: int });
            let b = w.push(Expression::Bitcast { expr: value, ty: int });
            let new = w.math(fun, &[a, b]);
            let new = w.push(Expression::Bitcast { expr: new, ty: uint });
            let (found, done) = w.exchange(pointer, old, new, naga::Scalar::U32);
            w.store(seen, found);
            let accept = w.inner(|w| {
                w.statement(Statement::Break);
                Ok(())
            })?;
            let reject = w.inner(|_| Ok(()))?;
            w.statement(Statement::If { condition: done, accept, reject });
            Ok(())
        })?;
        self.statement(Statement::Loop { body, continuing: naga::Block::new(), break_if: None });
        Ok(self.load(seen))
    }

    fn counter(&mut self, op: CounterOp, counter: &Expr) -> Lowered<H> {
        let (first, chosen) = self.opaque(counter)?;
        let own = &self.m.linked.counters[first as usize];
        let (binding, offset) = (COUNTERS + own.binding, own.offset / 4);
        let global = self.m.buffer(STORAGE, binding, 0, Access::Atomic);
        let base = self.push(Expression::GlobalVariable(global));
        // The counters of an array lie side by side.
        let pointer = match chosen {
            None => self.push(Expression::AccessIndex { base, index: offset }),
            Some((index, _)) => {
                let index = self.convert(index, naga::Scalar::U32);
                let start = self.uint(offset);
                let index = self.binary(Op::Add, index, start);
                self.push(Expression::Access { base, index })
            }
        };
        let one = self.uint(1);
        Ok(match op {
            CounterOp::Read => self.load(pointer),
            CounterOp::Increment => self.run_atomic(pointer, AtomicFunction::Add, one, naga::Scalar::U32),
            CounterOp::Decrement => {
                let before = self.run_atomic(pointer, AtomicFunction::Subtract, one, naga::Scalar::U32);
                self.binary(Op::Subtract, before, one)
            }
        })
    }
}

/// The format of an image for the shader.
pub fn format_of(image: &ImageSlot) -> Option<StorageFormat> {
    // An image that is only written needs no format in the text. The unit of the program has it then.
    match (image.format, image.ty.scalar) {
        (0, Scalar::Int) => Some(StorageFormat::Rgba32Sint),
        (0, Scalar::Uint) => Some(StorageFormat::Rgba32Uint),
        (0, _) => Some(StorageFormat::Rgba8Unorm),
        (name, _) => storage_format(name),
    }
}
