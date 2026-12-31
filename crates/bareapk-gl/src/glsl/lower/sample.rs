//! Samples from single texels, for what the samplers of the cards cannot do: whole numbers, colors of a border, and levels of
//! textures that compare depth.

use naga::{BinaryOperator as Op, Expression, ImageQuery, MathFunction as M};

use super::Lowered;
use super::driver::flags::{COMPARES, LARGE_IS_SMOOTH, MIPS, MIXES_MIPS, SMALL_IS_SMOOTH};
use super::function::{H, Writer};
use super::texture::Place;
use crate::glsl::Stage;
use crate::glsl::builtin::{TextureCall, TextureOp};
use crate::glsl::types::{Dim, Sampler, Scalar, Type};

/// The texture of a call and what the back end says about it.
struct Seen<'a> {
    image: H,
    s: Sampler,
    /// Of a flat picture: a side of a cube is a layer.
    coordinate: H,
    layer: Option<H>,
    n: u8,
    /// The four numbers of the driver: directions and filters, the lowest and the highest level, texels.
    info: H,
    flags: H,
    border: H,
    /// Added to the numbers of the texels.
    offset: Option<H>,
    compare: Option<H>,
    depth: bool,
    values: &'a [Option<H>],
}

impl Writer<'_, '_> {
    fn seen<'a>(
        &mut self,
        image: H,
        slot: u32,
        s: Sampler,
        call: TextureCall,
        place: &Place,
        values: &'a [Option<H>],
    ) -> Lowered<Seen<'a>> {
        let (mut coordinate, mut layer, mut n) = (place.coordinate, place.layer, s.dimensions());
        if s.dim == Dim::Cube {
            let (at, face) = self.cube_face(coordinate);
            (coordinate, layer, n) = (at, Some(self.cube_layer(face, layer)), 2);
        }
        if let Some(value) = layer {
            let layers = self.push(Expression::ImageQuery { image, query: ImageQuery::NumLayers });
            let layers = self.convert(layers, naga::Scalar::I32);
            let one = self.int(1);
            let last = self.binary(Op::Subtract, layers, one);
            layer = Some(self.math(M::Min, &[value, last]));
        }
        let (info, border) = self.driver_texture(slot)?;
        let flags = self.push(Expression::AccessIndex { base: info, index: 0 });
        let offset = call.offset.filter(|_| !call.offsets).and_then(|i| values[i as usize]);
        let (compare, depth) = (place.compare, self.m.is_depth(slot));
        Ok(Seen { image, s, coordinate, layer, n, info, flags, border, offset, compare, depth, values })
    }

    /// Whether a bit of the flags is set.
    fn flag(&mut self, flags: H, bit: u32) -> H {
        let bit = self.uint(1 << bit);
        let own = self.binary(Op::And, flags, bit);
        let zero = self.uint(0);
        self.binary(Op::NotEqual, own, zero)
    }

    fn choose_value(&mut self, condition: H, accept: H, reject: H) -> H {
        self.push(Expression::Select { condition, accept, reject })
    }

    fn size_of(&mut self, image: H, level: H) -> H {
        let size =
            self.push(Expression::ImageQuery { image, query: ImageQuery::Size { level: Some(level) } });
        self.convert(size, naga::Scalar::I32)
    }

    /// The level between texels and pixels, inside of the limits of the sampler.
    fn level_of_detail(&mut self, t: &Seen<'_>, call: TextureCall) -> H {
        let at = |i: Option<u8>| i.and_then(|i| t.values[i as usize]);
        let differences = match call.op {
            TextureOp::Grad if t.s.dim != Dim::Cube => at(call.grad).zip(at(call.grad.map(|g| g + 1))),
            TextureOp::Lod => None,
            _ if self.m.shader.stage == Stage::Fragment => {
                let d = |w: &mut Self, axis| {
                    let ctrl = naga::DerivativeControl::None;
                    w.push(Expression::Derivative { axis, ctrl, expr: t.coordinate })
                };
                Some((d(self, naga::DerivativeAxis::X), d(self, naga::DerivativeAxis::Y)))
            }
            _ => None,
        };
        let mut lod = match (at(call.lod), differences) {
            (Some(lod), _) => lod,
            (None, Some((x, y))) => {
                let zero = self.int(0);
                let largest = self.size_of(t.image, zero);
                let size = self.convert(largest, naga::Scalar::F32);
                let square = |w: &mut Self, d| {
                    let d = w.binary(Op::Multiply, d, size);
                    w.math(M::Dot, &[d, d])
                };
                let (x, y) = (square(self, x), square(self, y));
                let largest = self.math(M::Max, &[x, y]);
                let log = self.math(M::Log2, &[largest]);
                let half = self.float(0.5);
                self.binary(Op::Multiply, log, half)
            }
            (None, None) => self.float(0.0),
        };
        if let Some(bias) = at(call.bias) {
            lod = self.binary(Op::Add, lod, bias);
        }
        let float_type = self.m.ty(&Type::FLOAT);
        let limit = |w: &mut Self, index| {
            let bits = w.push(Expression::AccessIndex { base: t.info, index });
            w.push(Expression::Bitcast { expr: bits, ty: float_type })
        };
        let (lowest, highest) = (limit(self, 1), limit(self, 2));
        self.math(M::Clamp, &[lod, lowest, highest])
    }

    /// The number of the last level.
    fn last_level(&mut self, image: H) -> H {
        let levels = self.push(Expression::ImageQuery { image, query: ImageQuery::NumLevels });
        let levels = self.convert(levels, naga::Scalar::I32);
        let one = self.int(1);
        self.binary(Op::Subtract, levels, one)
    }

    /// What a sampler would give: four numbers, or one for depth.
    pub(super) fn sample_by_hand(
        &mut self,
        image: H,
        slot: u32,
        s: Sampler,
        call: TextureCall,
        place: &Place,
        values: &[Option<H>],
    ) -> Lowered<H> {
        let t = self.seen(image, slot, s, call, place, values)?;
        let lod = self.level_of_detail(&t, call);
        let (zero, last) = (self.int(0), self.last_level(image));
        let round = |w: &mut Self, v: H| {
            let v = w.math(M::Floor, &[v]);
            let v = w.convert(v, naga::Scalar::I32);
            w.math(M::Clamp, &[v, zero, last])
        };
        let half = self.float(0.5);
        let near = self.binary(Op::Add, lod, half);
        let near = round(self, near);
        let mips = self.flag(t.flags, MIPS);
        if s.scalar != Scalar::Float {
            // Whole numbers are not mixed.
            let level = self.choose_value(mips, near, zero);
            let none = self.float(0.0);
            let corner = self.first_texel(&t, level, none).0;
            return Ok(self.one_texel(&t, level, corner));
        }
        let low = round(self, lod);
        let mixes = self.flag(t.flags, MIXES_MIPS);
        let level = self.choose_value(mixes, low, near);
        let level = self.choose_value(mips, level, zero);
        let (nothing, one) = (self.float(0.0), self.float(1.0));
        let is_large = self.binary(Op::LessEqual, lod, nothing);
        let (small, large) = (self.flag(t.flags, SMALL_IS_SMOOTH), self.flag(t.flags, LARGE_IS_SMOOTH));
        let smooth = self.choose_value(is_large, large, small);
        let smooth = self.choose_value(smooth, one, nothing);
        let first = self.level_by_hand(&t, level, smooth);
        // The next level counts only between two levels that exist.
        let step = self.int(1);
        let next = self.binary(Op::Add, level, step);
        let next = self.math(M::Min, &[next, last]);
        let second = self.level_by_hand(&t, next, smooth);
        let low = self.convert(low, naga::Scalar::F32);
        let part = self.binary(Op::Subtract, lod, low);
        let part = self.math(M::Clamp, &[part, nothing, one]);
        let both = self.binary(Op::LogicalAnd, mips, mixes);
        let part = self.choose_value(both, part, nothing);
        Ok(self.mix(first, second, part, !t.depth))
    }

    /// Between two colors, or between two numbers.
    fn mix(&mut self, a: H, b: H, part: H, colors: bool) -> H {
        let part = if colors { self.splat(part, 4) } else { part };
        self.math(M::Mix, &[a, b, part])
    }

    /// The number of the first texel of a group, and how far the place is from it. `smooth` is 1 or 0.
    fn first_texel(&mut self, t: &Seen<'_>, level: H, smooth: H) -> (H, H) {
        let size = self.size_of(t.image, level);
        let size = self.convert(size, naga::Scalar::F32);
        let at = self.binary(Op::Multiply, t.coordinate, size);
        let half = self.float(0.5);
        let back = self.binary(Op::Multiply, smooth, half);
        let back = self.splat(back, t.n);
        let at = self.binary(Op::Subtract, at, back);
        let first = self.math(M::Floor, &[at]);
        let rest = self.binary(Op::Subtract, at, first);
        let whole = self.splat(smooth, t.n);
        let rest = self.binary(Op::Multiply, rest, whole);
        let mut first = self.convert(first, naga::Scalar::I32);
        if let Some(offset) = t.offset {
            first = self.binary(Op::Add, first, offset);
        }
        (first, rest)
    }

    /// The texel that lies some steps after another one.
    fn step(&mut self, first: H, steps: [i32; 3], n: u8) -> H {
        let words = steps.map(|s| s as u32);
        let steps = self.constant(&Type::vector(Scalar::Int, n), &words[..usize::from(n)]);
        self.binary(Op::Add, first, steps)
    }

    fn level_by_hand(&mut self, t: &Seen<'_>, level: H, smooth: H) -> H {
        let (first, rest) = self.first_texel(t, level, smooth);
        let mut all: Vec<H> = (0..1i32 << t.n)
            .map(|i| {
                let at = self.step(first, [i & 1, i >> 1 & 1, i >> 2], t.n);
                self.one_texel(t, level, at)
            })
            .collect();
        for axis in 0..u32::from(t.n) {
            let part = self.push(Expression::AccessIndex { base: rest, index: axis });
            all = all.chunks(2).map(|two| self.mix(two[0], two[1], part, !t.depth)).collect();
        }
        all[0]
    }

    /// A texel, the border, or the answer of the test. The number of the texel can lie outside.
    fn one_texel(&mut self, t: &Seen<'_>, level: H, at: H) -> H {
        let size = self.size_of(t.image, level);
        let (mut parts, mut outside) = (Vec::new(), None);
        for i in 0..u32::from(t.n) {
            let value = self.push(Expression::AccessIndex { base: at, index: i });
            let count = self.push(Expression::AccessIndex { base: size, index: i });
            let shift = self.uint(4 * i);
            let mode = self.binary(Op::ShiftRight, t.flags, shift);
            let mask = self.uint(3);
            let mode = self.binary(Op::And, mode, mask);
            let own = self.wrap(value, count, mode);
            parts.push(own);
            // The third way: what lies outside has the color of the border.
            let moved = self.binary(Op::NotEqual, own, value);
            let is_border = self.binary(Op::Equal, mode, mask);
            let gone = self.binary(Op::LogicalAnd, moved, is_border);
            outside = Some(match outside {
                Some(before) => self.binary(Op::LogicalOr, before, gone),
                None => gone,
            });
        }
        let ty = self.m.ty(&Type::vector(Scalar::Int, t.n));
        let coordinate = self.push(Expression::Compose { ty, components: parts });
        let (image, array_index, sample, level) = (t.image, t.layer, None, Some(level));
        let mut texel = self.push(Expression::ImageLoad { image, coordinate, array_index, sample, level });
        let mut border = t.border;
        if t.s.scalar != Scalar::Uint {
            let ty = self.m.ty(&Type::vector(t.s.scalar, 4));
            border = self.push(Expression::Bitcast { expr: border, ty });
        }
        if t.depth {
            border = self.push(Expression::AccessIndex { base: border, index: 0 });
        }
        if let Some(outside) = outside {
            texel = self.choose_value(outside, border, texel);
        }
        let Some(reference) = t.compare else { return texel };
        let mut passes = self.uint(0);
        for (bit, op) in [Op::Less, Op::Equal, Op::Greater].into_iter().enumerate() {
            let yes = self.binary(op, reference, texel);
            let (own, nothing) = (self.uint(1 << bit), self.uint(0));
            let own = self.choose_value(yes, own, nothing);
            passes = self.binary(Op::InclusiveOr, passes, own);
        }
        let shift = self.uint(COMPARES);
        let wanted = self.binary(Op::ShiftRight, t.flags, shift);
        let good = self.binary(Op::And, wanted, passes);
        let zero = self.uint(0);
        let good = self.binary(Op::NotEqual, good, zero);
        let (one, nothing) = (self.float(1.0), self.float(0.0));
        self.choose_value(good, one, nothing)
    }

    /// `textureGather` with a border. `component` is that of a texel with four numbers.
    pub(super) fn gather_by_hand(
        &mut self,
        image: H,
        slot: u32,
        s: Sampler,
        call: TextureCall,
        place: &Place,
        values: &[Option<H>],
        component: u32,
    ) -> Lowered<H> {
        let t = self.seen(image, slot, s, call, place, values)?;
        let (level, one) = (self.int(0), self.float(1.0));
        let (first, _) = self.first_texel(&t, level, one);
        let offsets = call.offset.filter(|_| call.offsets).and_then(|i| values[i as usize]);
        let mut parts = Vec::new();
        for (i, (x, y)) in (0u32..).zip([(0, 1), (1, 1), (1, 0), (0, 0)]) {
            // With four offsets, each result is the texel at the place itself, moved.
            let at = match offsets {
                Some(all) => {
                    let by = self.push(Expression::AccessIndex { base: all, index: i });
                    self.binary(Op::Add, first, by)
                }
                None => self.step(first, [x, y, 0], t.n),
            };
            let texel = self.one_texel(&t, level, at);
            parts.push(if t.depth {
                texel
            } else {
                self.push(Expression::AccessIndex { base: texel, index: component })
            });
        }
        let ty = self.m.ty(&Type::vector(s.scalar, 4));
        Ok(self.push(Expression::Compose { ty, components: parts }))
    }

    /// Brings the number of a texel into the texture: 0 repeats, 1 and 3 stay at the edge, 2 goes back and forth.
    fn wrap(&mut self, value: H, count: H, mode: H) -> H {
        let positive_rest = |w: &mut Self, value: H, count: H| {
            let rest = w.binary(Op::Modulo, value, count);
            let rest = w.binary(Op::Add, rest, count);
            w.binary(Op::Modulo, rest, count)
        };
        let (zero, one, two) = (self.int(0), self.int(1), self.int(2));
        let repeated = positive_rest(self, value, count);
        let last = self.binary(Op::Subtract, count, one);
        let at_edge = self.math(M::Clamp, &[value, zero, last]);
        let double = self.binary(Op::Multiply, count, two);
        let there = positive_rest(self, value, double);
        let back = self.binary(Op::Subtract, double, there);
        let back = self.binary(Op::Subtract, back, one);
        let mirrored = self.math(M::Min, &[there, back]);
        let stays = self.flag(mode, 0);
        let rest = self.choose_value(stays, at_edge, mirrored);
        let none = self.uint(0);
        let repeats = self.binary(Op::Equal, mode, none);
        self.choose_value(repeats, repeated, rest)
    }
}
