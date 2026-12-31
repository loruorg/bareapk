//! Reading textures.

use naga::{BinaryOperator as Op, Expression, ImageQuery, MathFunction as M, SampleLevel, SwizzleComponent};

use super::function::{H, Writer};
use super::memory::{Memory, Spot, component};
use super::{BUFFER_TEXTURE_WIDTH, Component, Lowered, driver};
use crate::glsl::Stage;
use crate::glsl::builtin::{TextureCall, TextureOp};
use crate::glsl::tree::Expr;
use crate::glsl::types::{Dim, Sampler, Scalar, Type};

/// The parts of the coordinates of a call.
pub(super) struct Place {
    pub coordinate: H,
    pub layer: Option<H>,
    /// The depth to compare with.
    pub compare: Option<H>,
}

const FLOAT4: Type = Type::vector(Scalar::Float, 4);

impl Writer<'_, '_> {
    pub fn texture(&mut self, call: TextureCall, args: &[Expr], result: &Type) -> Lowered<H> {
        let Type::Sampler(s) = args[0].ty else { return Err("this is no sampler".into()) };
        let (first, chosen) = self.opaque(&args[0])?;
        // All arguments run once, whichever sampler it is.
        let mut values = vec![None];
        for a in &args[1..] {
            values.push(Some(self.value(a)?));
        }
        let made = self.choose(first, chosen, Some(result), &mut |w, slot| {
            // A structure can have samplers of other types between those of this one.
            if w.m.linked.samplers.get(slot as usize).is_none_or(|own| own.ty != s) {
                return Ok(None);
            }
            w.one_texture(slot, s, call, args, &values).map(Some)
        })?;
        made.ok_or_else(|| "a sampler has no place".into())
    }

    fn one_texture(
        &mut self,
        slot: u32,
        s: Sampler,
        call: TextureCall,
        args: &[Expr],
        values: &[Option<H>],
    ) -> Lowered<H> {
        let (image, sampler) = self.m.texture(slot);
        let image = self.push(Expression::GlobalVariable(image));
        let sampler = self.push(Expression::GlobalVariable(sampler));
        let at = |i: Option<u8>| i.and_then(|i| values[i as usize]);
        match call.op {
            TextureOp::Size => return self.texture_size(image, slot, s, at(call.lod)),
            TextureOp::Fetch => {
                let place = values[1].ok_or("a texel has no place")?;
                let texel = self.fetch(image, slot, s, place, at(call.lod), at(call.offset));
                return Ok(self.finish_texel(texel, slot));
            }
            _ => {}
        }
        let place = self.split_place(s, call, args, values)?;
        if call.op == TextureOp::Gather {
            return self.gather(image, sampler, slot, s, call, &place, args, values);
        }
        let named_level = matches!(call.op, TextureOp::Lod | TextureOp::Grad);
        let gpu = self.m.options.gpu;
        // The side of a cube continues on the next one, so a cube has no border.
        let by_hand = s.dim != Dim::Cube
            && (self.m.options.by_hand >> slot & 1 != 0 || (gpu && s.shadow && named_level));
        if by_hand || s.scalar != Scalar::Float {
            let texel = self.sample_by_hand(image, slot, s, call, &place, values)?;
            return Ok(if s.shadow { texel } else { self.finish_texel(texel, slot) });
        }
        let depth = self.m.is_depth(slot);
        let fragment = self.m.shader.stage == Stage::Fragment;
        let level = match call.op {
            TextureOp::Lod if s.shadow && (gpu || is_first(call, args)) => SampleLevel::Zero,
            TextureOp::Lod => {
                let level = at(call.lod).ok_or("a level is missing")?;
                if depth && gpu {
                    let near = self.math(M::Round, &[level]);
                    SampleLevel::Exact(self.convert(near, naga::Scalar::I32))
                } else {
                    SampleLevel::Exact(level)
                }
            }
            TextureOp::Grad if !(s.shadow && gpu) => {
                let x = at(call.grad).ok_or("a difference is missing")?;
                let y = at(call.grad.map(|g| g + 1)).ok_or("a difference is missing")?;
                SampleLevel::Gradient { x, y }
            }
            _ if !fragment => SampleLevel::Zero,
            _ => match at(call.bias).filter(|_| !depth) {
                Some(bias) => SampleLevel::Bias(bias),
                None => SampleLevel::Auto,
            },
        };
        let offset = self.constant_offset(call, args);
        let texel = self.push(Expression::ImageSample {
            image,
            sampler,
            gather: None,
            coordinate: place.coordinate,
            array_index: place.layer,
            offset,
            level,
            depth_ref: place.compare,
            clamp_to_edge: false,
        });
        Ok(if s.shadow { texel } else { self.finish_texel(texel, slot) })
    }

    fn constant_offset(&mut self, call: TextureCall, args: &[Expr]) -> Option<H> {
        let arg = &args[call.offset? as usize];
        let value = arg.constant()?.to_vec();
        Some(self.constant(&arg.ty, &value))
    }

    /// Takes the coordinates of a call apart.
    fn split_place(
        &mut self,
        s: Sampler,
        call: TextureCall,
        args: &[Expr],
        values: &[Option<H>],
    ) -> Lowered<Place> {
        let whole = values[1].ok_or("a texture has no coordinates")?;
        let of = args[1].shape().map_or(1, |s| s.rows);
        let n = s.dimensions();
        let part = |w: &mut Self, i: u8| w.push(Expression::AccessIndex { base: whole, index: i.into() });
        let mut coordinate = self.components(whole, 0, n, of);
        let mut layer = None;
        if s.array {
            let value = part(self, n);
            let value = self.math(M::Round, &[value]);
            let value = self.convert(value, naga::Scalar::I32);
            let zero = self.int(0);
            layer = Some(self.math(M::Max, &[value, zero]));
        }
        let mut compare = match call.compare {
            Some(i) => values[i as usize],
            None if s.shadow => Some(part(self, n + u8::from(s.array))),
            None => None,
        };
        if call.proj {
            let divisor = part(self, of - 1);
            if let Some(value) = compare {
                compare = Some(self.binary(Op::Divide, value, divisor));
            }
            let all = self.splat(divisor, n);
            coordinate = self.binary(Op::Divide, coordinate, all);
        }
        Ok(Place { coordinate, layer, compare })
    }

    /// Gives a texel its four components in the order that the texture wants.
    fn finish_texel(&mut self, texel: H, slot: u32) -> H {
        let mut texel = texel;
        if self.m.is_depth(slot) {
            let one = self.float(1.0);
            let (g, b) = if self.m.shader.version < 300 {
                // The old extension for depth gives the same number in three components.
                (texel, texel)
            } else {
                let zero = self.float(0.0);
                (zero, zero)
            };
            let ty = self.m.ty(&FLOAT4);
            texel = self.push(Expression::Compose { ty, components: vec![texel, g, b, one] });
        }
        let Some(order) = self.m.options.swizzles.iter().find(|s| s.0 == slot).map(|s| s.1) else {
            return texel;
        };
        let scalar = self.m.linked.samplers[slot as usize].ty.scalar;
        let one = if scalar == Scalar::Float { 1.0f32.to_bits() } else { 1 };
        let number = Type::vector(scalar, 1);
        let components = order
            .iter()
            .map(|c| match c {
                Component::Zero => self.constant(&number, &[0]),
                Component::One => self.constant(&number, &[one]),
                other => self.push(Expression::AccessIndex { base: texel, index: *other as u32 }),
            })
            .collect();
        let ty = self.m.ty(&Type::vector(scalar, 4));
        self.push(Expression::Compose { ty, components })
    }

    /// What the back end says about a texture, and the bits of the color of its border.
    pub(super) fn driver_texture(&mut self, slot: u32) -> Lowered<(H, H)> {
        let ty = Type::vector(Scalar::Uint, 4);
        let offset = driver::TEXTURES + driver::TEXTURE_SIZE * slot;
        let mut load = |offset| self.load_spot(&Spot::Memory(Memory::driver(offset, ty.clone())), &ty);
        Ok((load(offset)?, load(offset + 16)?))
    }

    fn texture_size(&mut self, image: H, slot: u32, s: Sampler, level: Option<H>) -> Lowered<H> {
        if s.dim == Dim::Buffer {
            let (info, _) = self.driver_texture(slot)?;
            let count = self.push(Expression::AccessIndex { base: info, index: 3 });
            return Ok(self.convert(count, naga::Scalar::I32));
        }
        let size = self.push(Expression::ImageQuery { image, query: ImageQuery::Size { level } });
        let size = self.convert(size, naga::Scalar::I32);
        if !s.array {
            return Ok(size);
        }
        let layers = self.push(Expression::ImageQuery { image, query: ImageQuery::NumLayers });
        let mut layers = self.convert(layers, naga::Scalar::I32);
        if s.dim == Dim::Cube && s.scalar != Scalar::Float {
            let six = self.int(6);
            layers = self.binary(Op::Divide, layers, six);
        }
        let ty = self.m.ty(&Type::vector(Scalar::Int, 3));
        Ok(self.push(Expression::Compose { ty, components: vec![size, layers] }))
    }

    /// One texel by its number. `level` is the number of the sample for textures that have some.
    fn fetch(
        &mut self,
        image: H,
        _slot: u32,
        s: Sampler,
        place: H,
        level: Option<H>,
        offset: Option<H>,
    ) -> H {
        let n = s.dimensions();
        let (mut coordinate, mut array_index) = (place, None);
        if s.dim == Dim::Buffer {
            let width = self.int(BUFFER_TEXTURE_WIDTH as i32);
            let x = self.binary(Op::Modulo, place, width);
            let y = self.binary(Op::Divide, place, width);
            let ty = self.m.ty(&Type::vector(Scalar::Int, 2));
            coordinate = self.push(Expression::Compose { ty, components: vec![x, y] });
        } else if s.array {
            coordinate = self.components(place, 0, n, n + 1);
            array_index = Some(self.push(Expression::AccessIndex { base: place, index: n.into() }));
        }
        if let Some(offset) = offset {
            coordinate = self.binary(Op::Add, coordinate, offset);
        }
        let (sample, level) = if s.multisample { (level, None) } else { (None, level) };
        let level = if s.dim == Dim::Buffer { Some(self.int(0)) } else { level };
        self.push(Expression::ImageLoad { image, coordinate, array_index, sample, level })
    }

    #[allow(clippy::too_many_arguments)] // They are the parts of one call.
    fn gather(
        &mut self,
        image: H,
        sampler: H,
        slot: u32,
        s: Sampler,
        call: TextureCall,
        place: &Place,
        args: &[Expr],
        values: &[Option<H>],
    ) -> Lowered<H> {
        let wanted = call.component.and_then(|i| args[i as usize].constant()).map_or(0, |v| v[0] as u8);
        let mut taken = component(wanted);
        if let Some((_, order)) = self.m.options.swizzles.iter().find(|s| s.0 == slot) {
            let one = if s.scalar == Scalar::Float { 1.0f32.to_bits() } else { 1 };
            let ty = Type::vector(s.scalar, 4);
            match order[wanted as usize] {
                Component::Zero => return Ok(self.constant(&ty, &[0; 4])),
                Component::One => return Ok(self.constant(&ty, &[one; 4])),
                other => taken = component(other as u8),
            }
        }
        if self.m.is_depth(slot) && !s.shadow {
            match wanted {
                0 => taken = SwizzleComponent::X,
                3 => return Ok(self.constant(&FLOAT4, &[1.0f32.to_bits(); 4])),
                _ => return Ok(self.constant(&FLOAT4, &[0; 4])),
            }
        }
        if self.m.options.by_hand >> slot & 1 != 0 && s.dim != Dim::Cube {
            return self.gather_by_hand(image, slot, s, call, place, values, taken as u32);
        }
        let (mut coordinate, mut layer) = (place.coordinate, place.layer);
        if s.dim == Dim::Cube && s.scalar != Scalar::Float {
            let (at, face) = self.cube_face(coordinate);
            (coordinate, layer) = (at, Some(self.cube_layer(face, layer)));
        }
        let one = |w: &mut Self, coordinate, offset| {
            w.push(Expression::ImageSample {
                image,
                sampler,
                gather: Some(taken),
                coordinate,
                array_index: layer,
                offset,
                level: SampleLevel::Zero,
                depth_ref: place.compare,
                clamp_to_edge: false,
            })
        };
        let Some(i) = call.offset else { return Ok(one(self, coordinate, None)) };
        let arg = &args[i as usize];
        let known = arg.constant().map(<[u32]>::to_vec);
        let pair = Type::vector(Scalar::Int, 2);
        // Without a constant, the place itself moves.
        let shifted = |w: &mut Self, by: H| {
            let zero = w.int(0);
            let query = ImageQuery::Size { level: Some(zero) };
            let size = w.push(Expression::ImageQuery { image, query });
            let size = w.convert(size, naga::Scalar::F32);
            let by = w.convert(by, naga::Scalar::F32);
            let by = w.binary(Op::Divide, by, size);
            w.binary(Op::Add, coordinate, by)
        };
        if !call.offsets {
            let value = values[i as usize].ok_or("an offset is missing")?;
            return Ok(match known {
                Some(v) => {
                    let offset = self.constant(&pair, &v);
                    one(self, coordinate, Some(offset))
                }
                None => {
                    let at = shifted(self, value);
                    one(self, at, None)
                }
            });
        }
        // Four offsets: each result has one number of its own call, that of the texel at the place itself.
        let value = values[i as usize].ok_or("the offsets are missing")?;
        let mut parts = Vec::new();
        for i in 0..4u32 {
            let four = match &known {
                Some(v) => {
                    let offset = self.constant(&pair, &v[i as usize * 2..][..2]);
                    one(self, coordinate, Some(offset))
                }
                None => {
                    let by = self.push(Expression::AccessIndex { base: value, index: i });
                    let at = shifted(self, by);
                    one(self, at, None)
                }
            };
            parts.push(self.push(Expression::AccessIndex { base: four, index: 3 }));
        }
        let ty = self.m.ty(&Type::vector(s.scalar, 4));
        Ok(self.push(Expression::Compose { ty, components: parts }))
    }

    /// The place on a side of a cube, from 0 to 1, and the number of the side.
    pub(super) fn cube_face(&mut self, direction: H) -> (H, H) {
        let part = |w: &mut Self, i| w.push(Expression::AccessIndex { base: direction, index: i });
        let (x, y, z) = (part(self, 0), part(self, 1), part(self, 2));
        let absolute = self.math(M::Abs, &[direction]);
        let size = |w: &mut Self, i| w.push(Expression::AccessIndex { base: absolute, index: i });
        let (ax, ay, az) = (size(self, 0), size(self, 1), size(self, 2));
        let negate = |w: &mut Self, expr| w.push(Expression::Unary { op: naga::UnaryOperator::Negate, expr });
        let (nx, ny, nz) = (negate(self, x), negate(self, y), negate(self, z));
        let zero = self.float(0.0);
        let select = |w: &mut Self, condition, accept, reject| {
            w.push(Expression::Select { condition, accept, reject })
        };
        let pair = self.m.ty(&Type::vector(Scalar::Float, 2));
        let side = |w: &mut Self, of: H, sides: [(H, H, i32); 2]| {
            let positive = w.binary(Op::GreaterEqual, of, zero);
            let [a, b] = sides.map(|(s, t, face)| {
                let at = w.push(Expression::Compose { ty: pair, components: vec![s, t] });
                (at, w.int(face))
            });
            (select(w, positive, a.0, b.0), select(w, positive, a.1, b.1))
        };
        let on_x = side(self, x, [(nz, ny, 0), (z, ny, 1)]);
        let on_y = side(self, y, [(x, z, 2), (x, nz, 3)]);
        let on_z = side(self, z, [(x, ny, 4), (nx, ny, 5)]);
        let y_wins = self.binary(Op::GreaterEqual, ay, az);
        let at_yz = select(self, y_wins, on_y.0, on_z.0);
        let face_yz = select(self, y_wins, on_y.1, on_z.1);
        let largest_yz = self.math(M::Max, &[ay, az]);
        let x_wins = self.binary(Op::GreaterEqual, ax, largest_yz);
        let at = select(self, x_wins, on_x.0, at_yz);
        let face = select(self, x_wins, on_x.1, face_yz);
        let largest = self.math(M::Max, &[ax, largest_yz]);
        let half = self.float(0.5);
        let scale = self.binary(Op::Divide, half, largest);
        let at = self.binary(Op::Multiply, at, scale);
        let half = self.splat(half, 2);
        (self.binary(Op::Add, at, half), face)
    }

    pub(super) fn cube_layer(&mut self, face: H, layer: Option<H>) -> H {
        let Some(layer) = layer else { return face };
        let six = self.int(6);
        let first = self.binary(Op::Multiply, layer, six);
        self.binary(Op::Add, first, face)
    }
}

/// The call names the first level, for all pixels.
fn is_first(call: &TextureCall, args: &[Expr]) -> bool {
    let level = call.lod.and_then(|i| args.get(i as usize)?.constant());
    level.is_some_and(|v| v.iter().all(|v| f32::from_bits(*v) == 0.0))
}
