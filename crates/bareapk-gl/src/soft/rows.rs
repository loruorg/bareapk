//! Draws whole rows of pixels at once, for shaders that only color a texture.
//!
//! The numbers of a color have 8 bits here all the time. The result differs from the one of the shader by the rounding.

use std::ops::Range;

use super::flat::Flat;
use super::raster::pixel::{Paint, Surface};
use super::raster::{Edge, FOUR_SAMPLES, Plane, STEPS, Shape};
use super::sample::{Pictures, Sight};
use super::shader::frame::Part;
use super::shader::plain::{Factor, Plain, Product};
use super::vertex::Varying;
use crate::device::{Blend, BlendEquation, BlendFactor, Channel, Compare, Rect};
use crate::pixels::format::{Base, Format};

/// Pixels that are made before they are stored.
const ROW: usize = 256;
/// Behind this many bits a place in a texture is a whole texel.
pub const WHOLE: u32 = 32;

/// What a draw needs for whole rows.
pub struct Rows<'a> {
    plain: &'a Plain,
    sight: Option<&'a Sight<'a>>,
    paint: &'a Paint,
    mix: Option<Mix>,
    /// The picture with the depths, whether the test writes, and the test.
    depth: Option<(Surface, bool, Compare)>,
    parts: &'a [Part],
    varyings: &'a [Varying],
}

/// Where the texels of a shape come from.
struct Texels {
    near: Flat,
    /// The next smaller level, and how much of it is in the color, of 256.
    far: Option<(Flat, u32)>,
    format: Format,
    /// The plane of each coordinate.
    place: [[f64; 3]; 2],
}

/// What all pixels of a shape have in common.
struct Look {
    texels: Option<Texels>,
    order: Option<Order>,
    by: [u32; 4],
    /// The color without a texture.
    color: u32,
}

/// Blending as numbers that a loop without branches can use. A factor is `alpha & mask | rest`, first for red, green and
/// blue, and then for alpha.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Mix {
    source: [(u32, u32); 2],
    /// The same with 255 - alpha.
    target: [(u32, u32); 2],
}

impl Mix {
    /// None for blending that needs something else than the new alpha.
    fn new(b: &Blend) -> Option<Self> {
        if b.equation != [BlendEquation::Add; 2] {
            return None;
        }
        let source = |f| match f {
            BlendFactor::One => Some((0, 255)),
            BlendFactor::Zero => Some((0, 0)),
            BlendFactor::SrcAlpha => Some((255, 0)),
            _ => None,
        };
        let target = |f| match f {
            BlendFactor::One => Some((0, 255)),
            BlendFactor::Zero => Some((0, 0)),
            BlendFactor::OneMinusSrcAlpha => Some((255, 0)),
            _ => None,
        };
        Some(Self {
            source: [source(b.source[0])?, source(b.source[1])?],
            target: [target(b.target[0])?, target(b.target[1])?],
        })
    }

    /// Whether new colors take the place of the old ones as they are.
    #[inline(always)]
    fn is_copy(&self, new: &[u32]) -> bool {
        let takes = self.source.iter().all(|(mask, rest)| mask | rest == 255);
        let hides = self.target.iter().all(|(_, rest)| *rest == 0);
        // One number for the whole row, so that the compiler can use vectors.
        takes && hides && new.iter().fold(u32::MAX, |all, p| all & p) >> 24 == 255
    }

    /// Joins new colors with those of a row.
    #[inline(always)]
    fn run(&self, row: &mut [[u8; 4]], new: &[u32], opaque: bool) {
        let ([(sm, sr), (sam, sar)], [(tm, tr), (tam, tar)]) = (self.source, self.target);
        let full = if opaque { 0xff00_0000 } else { 0 };
        for (to, s) in row.iter_mut().zip(new) {
            let old = u32::from_le_bytes(*to) | full;
            let (a, rest) = (s >> 24, 255 - (s >> 24));
            let (fs, ft) = (a & sm | sr, rest & tm | tr);
            let (fsa, fta) = (a & sam | sar, rest & tam | tar);
            let part = |shift: u32, fs: u32, ft: u32| {
                let sum = (s >> shift & 255) * fs + (old >> shift & 255) * ft + 128;
                ((sum + (sum >> 8)) >> 8).min(255) << shift
            };
            let made = part(0, fs, ft) | part(8, fs, ft) | part(16, fs, ft) | part(24, fsa, fta) | full;
            *to = made.to_le_bytes();
        }
    }
}

/// Multiplies colors with four numbers up to 256, where 256 changes nothing.
#[inline(always)]
fn tint(row: &mut [u32], by: [u32; 4]) {
    let [r, g, b, a] = by;
    for p in row {
        let part = |shift: u32, by: u32| (((*p >> shift & 255) * by + 128) >> 8) << shift;
        *p = part(0, r) | part(8, g) | part(16, b) | part(24, a);
    }
}

/// Mixes the colors of two rows. `part` is how much of the second one counts, of 256.
#[inline(always)]
fn mix(row: &mut [u32], other: &[u32], part: u32) {
    for (a, b) in row.iter_mut().zip(other) {
        // Two bytes at a time, with room between them.
        let two = |shift: u32| {
            let (a, b) = (*a >> shift & 0x00ff_00ff, *b >> shift & 0x00ff_00ff);
            (a * (256 - part) + b * part + 0x0080_0080) >> 8 & 0x00ff_00ff
        };
        *a = two(0) | two(8) << 8;
    }
}

/// How the bytes of a texel become the numbers that the program wants: a shift, a mask and a number for each.
type Order = [(u32, u32, u32); 4];

fn order(channels: [Channel; 4]) -> Option<Order> {
    (channels != Channel::PLAIN).then(|| {
        channels.map(|c| match c {
            Channel::R => (0, 255, 0),
            Channel::G => (8, 255, 0),
            Channel::B => (16, 255, 0),
            Channel::A => (24, 255, 0),
            Channel::Zero => (0, 0, 0),
            Channel::One => (0, 0, 255),
        })
    })
}

#[inline(always)]
fn put_in_order(row: &mut [u32], order: &Order) {
    let [r, g, b, a] = *order;
    for p in row {
        let part = |(shift, mask, more): (u32, u32, u32)| *p >> shift & mask | more;
        *p = part(r) | part(g) << 8 | part(b) << 16 | part(a) << 24;
    }
}

/// The pixels of a row that a shape covers.
fn span(shape: &Shape, y: i32, left: i32, right: i32) -> (i32, i32) {
    // The number in the middle of pixel 0.
    between(shape, left..right, |e| e.at(STEPS / 2, i64::from(y) * STEPS + STEPS / 2))
}

/// The pixels of two rows from `y` on with samples in a shape: first those with any, then those with all.
fn spans(shape: &Shape, y: i32, left: i32, right: i32) -> [(i32, i32); 2] {
    let of = |all: bool| {
        between(shape, left..right, |e| {
            let samples = FOUR_SAMPLES.iter().flat_map(|(x, y)| [(*x, *y), (*x, *y + STEPS)]);
            let numbers = samples.map(|(sx, sy)| e.at(sx, i64::from(y) * STEPS + sy));
            if all { numbers.min().unwrap_or(-1) } else { numbers.max().unwrap_or(-1) }
        })
    };
    [of(false), of(true)]
}

/// The pixels of a row on the inside of all edges. `start` gives the number of an edge at pixel 0.
fn between(shape: &Shape, row: Range<i32>, start: impl Fn(&Edge) -> i64) -> (i32, i32) {
    let (left, right) = (row.start, row.end);
    let (mut from, mut to) = (i64::from(left), i64::from(right));
    for e in &shape.edges {
        // What the number gains with each pixel.
        let (start, gain) = (start(e), e.a * STEPS);
        if gain > 0 {
            from = from.max(-start.div_euclid(gain));
        } else if gain < 0 {
            to = to.min(start.div_euclid(-gain) + 1);
        } else if start < 0 {
            return (left, left);
        }
    }
    (from.min(i64::from(right)) as i32, to.max(i64::from(left)) as i32)
}

impl<'a> Rows<'a> {
    /// None when the draw needs more than colors, or stores something else than bytes.
    pub fn new(
        plain: &'a Plain,
        pictures: &'a Pictures<'a>,
        paint: &'a Paint,
        depth: Option<(Surface, bool, Compare)>,
        parts: &'a [Part],
        varyings: &'a [Varying],
    ) -> Option<Self> {
        let sight = match plain.texture {
            None => None,
            Some((slot, _)) => Some(pictures.samplers.get(slot as usize)?.as_ref().filter(|s| s.is_flat())?),
        };
        let mix = match paint.blend() {
            None => None,
            Some(blend) => Some(Mix::new(blend)?),
        };
        // Depths of 16 bits have a rounding of their own.
        let has_floats = depth.is_none_or(|(s, ..)| s.format != Format::Depth16);
        (paint.takes_bytes() && has_floats).then_some(Self {
            plain,
            sight,
            paint,
            mix,
            depth,
            parts,
            varyings,
        })
    }

    /// The plane of an input, divided by the distance, which is the same in the whole shape.
    fn plane(&self, planes: &[Plane], shape: &Shape, at: u32) -> Option<[f64; 3]> {
        let i = self.varyings.iter().position(|v| v.at == at)?;
        let own = planes.get(shape.planes + i)?.map(f64::from);
        if self.varyings[i].flat {
            return Some([own[0], 0.0, 0.0]);
        }
        Some(own.map(|v| v / f64::from(shape.w[0])))
    }

    /// The value of a product, when it is the same in the whole shape.
    fn value(&self, planes: &[Plane], shape: &Shape, product: &Product) -> Option<f64> {
        let mut all = 1.0;
        for f in &product.factors {
            all *= match f {
                Factor::Known(v) => f64::from(*v),
                Factor::Uniform { buffer, at } => {
                    f64::from(f32::from_bits(self.parts.get(*buffer as usize)?.load(*at)))
                }
                Factor::Input(at) => {
                    let [v, right, up] = self.plane(planes, shape, *at)?;
                    // Rounding of the corners leaves a rest that no byte shows.
                    let most = |g: f64, size: i32| g.abs() * f64::from(size);
                    if most(right, shape.bounds.width) + most(up, shape.bounds.height) > 1e-4 {
                        return None;
                    }
                    v
                }
            };
        }
        Some(all)
    }

    /// The number for a component. A byte has it only between 0 and 1.
    fn number(&self, planes: &[Plane], shape: &Shape, product: &Product) -> Option<f64> {
        self.value(planes, shape, product).filter(|v| (0.0..=1.000_01).contains(v))
    }

    /// Whether a shape stands upright in front of the eye. Most of these shapes can be drawn here.
    pub fn is_flat(shape: &Shape) -> bool {
        shape.w[1] == 0.0 && shape.w[2] == 0.0 && shape.w[0] > 0.0 && shape.sprite.is_none()
    }

    /// None when the pixels of the shape need the shader.
    fn look(&self, planes: &[Plane], shape: &Shape) -> Option<Look> {
        if !Self::is_flat(shape) || (self.depth.is_some() && shape.z[1..] != [0.0; 2]) {
            return None;
        }
        let mut numbers = [0.0; 4];
        for (to, product) in numbers.iter_mut().zip(&self.plain.color) {
            *to = self.number(planes, shape, product)?;
        }
        // Components that have no texel start from white.
        let mut channels = [Channel::One; 4];
        for (to, product) in channels.iter_mut().zip(&self.plain.color) {
            if let (Some(c), Some(sight)) = (product.texel, self.sight) {
                *to = sight.order[usize::from(c & 3)];
            }
        }
        let by = numbers.map(|v| (v * 256.0).round() as u32);
        let mut texels = None;
        if let (Some((_, [u, v])), Some(sight)) = (self.plain.texture, self.sight) {
            let (u, v) = (self.plane(planes, shape, u)?, self.plane(planes, shape, v)?);
            let slope = |i: usize| [u[i] as f32, v[i] as f32, 0.0];
            let bias = match &self.plain.bias {
                Some(bias) => self.value(planes, shape, bias)?,
                None => 0.0,
            };
            let (near, far) = sight.flat_levels(slope(1), slope(2), bias as f32);
            texels = Some(Texels { near, far, format: sight.format(), place: [u, v] });
        }
        let color = by.iter().rev().fold(0, |all, v| all << 8 | ((v * 255 + 128) >> 8));
        Some(Look { texels, order: order(channels), by, color })
    }

    /// Draws a shape inside of an area. False when it is no flat one, and then nothing is drawn.
    #[inline(always)]
    pub fn draw(&self, planes: &[Plane], shape: &Shape, area: &Rect) -> bool {
        let Some(look) = self.look(planes, shape) else { return false };
        let area = area.intersect(&shape.bounds);
        for y in area.y..area.y + area.height {
            let (from, to) = span(shape, y, area.x, area.x + area.width);
            self.row(&look, shape, y, from..to);
        }
        true
    }

    /// The same for pictures with several samples. It draws the groups of four pixels whose samples are all in the shape and are
    /// all the same, and calls `other` with the rest.
    #[inline(always)]
    pub fn draw_groups(
        &self,
        planes: &[Plane],
        shape: &Shape,
        area: &Rect,
        mut other: impl FnMut(&Rect),
    ) -> bool {
        let Some(look) = self.look(planes, shape) else { return false };
        let area = area.intersect(&shape.bounds);
        let (right, top) = (area.x + area.width, area.y + area.height);
        let pictures = [Some(self.paint.surface()), self.depth.as_ref().map(|d| &d.0)];
        for y in (area.y & !1..top).step_by(2) {
            let [any, all] = spans(shape, y, area.x, right);
            // Only whole groups, and no part of one that the area cuts.
            let is_whole = y >= area.y && y + 2 <= top;
            let (from, to) = ((all.0 + 1) & !1, if is_whole { all.1 & !1 } else { 0 });
            let rest = |from: i32, to: i32| Rect::new(from, y, to - from, 2).intersect(&area);
            if from >= to {
                other(&rest(any.0, any.1));
                continue;
            }
            for rest in [rest(any.0, from), rest(to, any.1)].iter().filter(|r| !r.is_empty()) {
                other(rest);
            }
            let is_split = |x: i32| pictures.iter().flatten().any(|s| s.is_split(x, y));
            let mut x = from;
            while x < to {
                let split = is_split(x);
                let mut end = x + 2;
                while end < to && is_split(end) == split {
                    end += 2;
                }
                if split {
                    other(&rest(x, end));
                } else {
                    self.row(&look, shape, y, x..end);
                    self.row(&look, shape, y + 1, x..end);
                }
                x = end;
            }
        }
        true
    }

    /// Draws pixels of a row that lie in the shape.
    #[inline(always)]
    fn row(&self, look: &Look, shape: &Shape, y: i32, pixels: Range<i32>) {
        let mut x = pixels.start;
        while x < pixels.end {
            let count = ((pixels.end - x) as usize).min(ROW);
            match &self.depth {
                None => self.run(look, shape, x, y, count),
                Some((surface, writes, test)) => {
                    let mut passes = [false; ROW];
                    let passes = &mut passes[..count];
                    test_row(surface, *test, *writes, (x, y), shape.z[0].clamp(0.0, 1.0), passes);
                    let mut at = x;
                    for run in passes.chunk_by(|a, b| a == b) {
                        if run[0] {
                            self.run(look, shape, at, y, run.len());
                        }
                        at += run.len() as i32;
                    }
                }
            }
            x += count as i32;
        }
    }

    /// Puts colors into some pixels of a row, at most [`ROW`].
    #[inline(always)]
    fn run(&self, look: &Look, shape: &Shape, x: i32, y: i32, count: usize) {
        let mut row = [0u32; ROW];
        let new = &mut row[..count];
        match &look.texels {
            None => new.fill(look.color),
            Some(Texels { near, far, format, place: [u, v] }) => {
                let (dx, dy) = (f64::from(x - shape.origin.0), f64::from(y - shape.origin.1));
                let at = |p: &[f64; 3]| p[0] + p[1] * dx + p[2] * dy;
                near.row_of(*format, [at(u), at(v)], [u[1], v[1]], new);
                if let Some((far, part)) = far {
                    let mut row = [0u32; ROW];
                    let small = &mut row[..count];
                    far.row_of(*format, [at(u), at(v)], [u[1], v[1]], small);
                    mix(new, small, *part);
                }
                if let Some(order) = &look.order {
                    put_in_order(new, order);
                }
                if look.by != [256; 4] {
                    tint(new, look.by);
                }
            }
        }
        let opaque = self.paint.base() == Base::Rgb;
        // SAFETY: the pixels lie inside of the picture, because the area does, and only this thread uses the row.
        let to = unsafe { std::slice::from_raw_parts_mut(self.paint.at(x, y), count) };
        match &self.mix {
            Some(mix) if !mix.is_copy(new) => mix.run(to, new, opaque),
            _ => {
                let full = if opaque { 0xff00_0000 } else { 0 };
                to.iter_mut().zip(new).for_each(|(to, p)| *to = (*p | full).to_le_bytes());
            }
        }
    }
}

/// Compares one depth with those of a row of pixels, which are floats, and writes it where it passes.
#[inline(always)]
fn test_row(surface: &Surface, test: Compare, writes: bool, (x, y): (i32, i32), z: f32, passes: &mut [bool]) {
    let at = |i: usize| surface.sample(x, y, 0).wrapping_add(i * surface.pixel).cast::<f32>();
    let mut old = [0.0f32; ROW];
    for (i, old) in old.iter_mut().enumerate().take(passes.len()) {
        // SAFETY: the pixel lies in the picture and starts with a float, and only this thread uses the row.
        *old = unsafe { at(i).read_unaligned() };
    }
    // One question for the whole row, so that the compiler can use vectors.
    macro_rules! all {
        ($holds:tt) => {
            passes.iter_mut().zip(&old).for_each(|(p, old)| *p = z $holds *old)
        };
    }
    match test {
        Compare::Never => passes.fill(false),
        Compare::Less => all!(<),
        Compare::Equal => all!(==),
        Compare::LessEqual => all!(<=),
        Compare::Greater => all!(>),
        Compare::NotEqual => all!(!=),
        Compare::GreaterEqual => all!(>=),
        Compare::Always => passes.fill(true),
    }
    if writes {
        for i in (0..passes.len()).filter(|i| passes[*i]) {
            // SAFETY: as above.
            unsafe { at(i).write_unaligned(z) };
        }
    }
}

/// A place in a texture as a whole number, with the texel above the lowest [`WHOLE`] bits.
pub fn fixed(v: f64) -> i64 {
    (v * (1u64 << WHOLE) as f64) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_are_blended_as_the_numbers_say() {
        let over = Blend {
            source: [BlendFactor::SrcAlpha, BlendFactor::One],
            target: [BlendFactor::OneMinusSrcAlpha; 2],
            equation: [BlendEquation::Add; 2],
        };
        let mut row = [[100, 200, 0, 255], [10, 20, 30, 40]];
        Mix::new(&over).unwrap().run(&mut row, &[0x8000_ff00, 0xff01_0203], false);
        assert_eq!(row, [[50, 228, 0, 255], [3, 2, 1, 255]]);
        let add = Blend { source: [BlendFactor::One; 2], target: [BlendFactor::One; 2], ..over };
        let mut row = [[200, 1, 0, 7]];
        Mix::new(&add).unwrap().run(&mut row, &[0x0102_0364], true);
        assert_eq!(row, [[255, 4, 2, 255]]);
        assert!(Mix::new(&Blend { source: [BlendFactor::DstColor; 2], ..over }).is_none());
    }

    #[test]
    fn a_copy_is_what_blending_gives() {
        let factors = [BlendFactor::One, BlendFactor::Zero, BlendFactor::SrcAlpha];
        let targets = [BlendFactor::One, BlendFactor::Zero, BlendFactor::OneMinusSrcAlpha];
        let rows: [&[u32]; 3] = [&[0xff01_80fe, 0xff00_0000], &[0xff01_80fe, 0xfe00_0000], &[0, 0x0001_0203]];
        let mut copies = 0;
        for (source, target) in factors.iter().flat_map(|s| targets.map(|t| (*s, t))) {
            let mix = Mix::new(&Blend {
                source: [source; 2],
                target: [target; 2],
                equation: [BlendEquation::Add; 2],
            });
            let mix = mix.unwrap();
            for new in rows.iter().filter(|r| mix.is_copy(r)) {
                let mut row = [[9, 200, 77, 130], [255, 1, 0, 255]];
                mix.run(&mut row, new, false);
                assert_eq!(row.map(u32::from_le_bytes), **new);
                copies += 1;
            }
        }
        // The full row, once for each source that takes it and each target that then vanishes.
        assert_eq!(copies, 4);
    }

    #[test]
    fn two_rows_are_mixed_by_their_parts() {
        let start = [0xff80_00ff, 0x0000_0000];
        for (part, wanted) in
            [(0, start), (128, [0xc060_8080, 0x807f_8080]), (256, [0x8040_ff00, 0xffff_ffff])]
        {
            let mut row = start;
            mix(&mut row, &[0x8040_ff00, 0xffff_ffff], part);
            let near = row
                .iter()
                .zip(wanted)
                .all(|(a, b)| a.to_le_bytes().iter().zip(b.to_le_bytes()).all(|(a, b)| a.abs_diff(b) <= 1));
            assert!(near, "{part}: {row:x?}");
        }
    }

    #[test]
    fn a_tint_of_one_changes_nothing() {
        let mut row = [0xff80_7f01, 0x0000_00ff];
        tint(&mut row, [256; 4]);
        assert_eq!(row, [0xff80_7f01, 0x0000_00ff]);
        tint(&mut row, [128, 256, 0, 256]);
        assert_eq!(row, [0xff00_7f01, 0x0000_0080]);
        put_in_order(&mut row, &order([Channel::One, Channel::G, Channel::R, Channel::A]).unwrap());
        assert_eq!(row, [0xff01_7fff, 0x0080_00ff]);
    }
}
