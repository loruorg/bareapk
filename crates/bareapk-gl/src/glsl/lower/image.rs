//! Images, atomic functions and barriers.

use naga::{
    AtomicFunction, Barrier, BinaryOperator as Op, Expression, ImageClass, ImageDimension, ImageQuery,
    MathFunction as M, PredeclaredType, Statement, StorageAccess, StorageFormat, TypeInner,
};

use super::function::{H, Writer};
use super::memory::Spot;
use super::module::Access;
use super::{COUNTERS, Lowered, STORAGE};
use crate::glsl::builtin::{AtomicOp, BarrierKind, CounterOp, Function};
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
            Function::InterpolateAtCentroid | Function::InterpolateAtSample => self.value(&args[0]).map(Some),
            Function::InterpolateAtOffset => {
                let mut value = self.value(&args[0])?;
                let offset = self.value(&args[1])?;
                let rows = args[0].shape().map_or(1, |s| s.rows);
                let start = value;
                for (i, axis) in [naga::DerivativeAxis::X, naga::DerivativeAxis::Y].into_iter().enumerate() {
                    let ctrl = naga::DerivativeControl::None;
                    let slope = self.push(Expression::Derivative { axis, ctrl, expr: start });
                    let by = self.push(Expression::AccessIndex { base: offset, index: i as u32 });
                    let by = self.splat(by, rows);
                    let part = self.binary(Op::Multiply, slope, by);
                    value = self.binary(Op::Add, value, part);
                }
                Ok(Some(value))
            }
            _ => Err(format!("the function {f:?} is not written")),
        }
    }

    fn image(&mut self, f: Function, args: &[Expr], result: &Type) -> Lowered<Option<H>> {
        let Type::Image(ty) = args[0].ty else { return Err("this is no image".into()) };
        let (first, chosen) = self.opaque(&args[0])?;
        let values = args[1..].iter().map(|a| self.value(a)).collect::<Lowered<Vec<_>>>()?;
        let wanted = Some(result).filter(|r| **r != Type::Void);
        self.choose(first, chosen, wanted, &mut |w, slot| {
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
                _ => return Err("this computer cannot count in images".into()),
            })
        })
    }

    fn image_global(&mut self, slot: u32, ty: Image) -> Lowered<naga::Handle<naga::GlobalVariable>> {
        if let Some(known) = self.m.images.get(&slot) {
            return Ok(*known);
        }
        let own = &self.m.linked.images[slot as usize];
        // An image that is only written needs no format in the text. The unit of the program has it then.
        let gl = if own.format != 0 { own.format } else { default_format(ty.scalar) };
        let format = storage_format(gl).ok_or("an image has an unknown format")?;
        let mut access = StorageAccess::LOAD | StorageAccess::STORE;
        if own.readonly {
            access.remove(StorageAccess::STORE);
        }
        if own.writeonly {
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

fn default_format(scalar: Scalar) -> u32 {
    match scalar {
        Scalar::Int => 0x8d82,
        Scalar::Uint => 0x8d70,
        _ => 0x8058,
    }
}
