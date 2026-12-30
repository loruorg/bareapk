//! Draws whole rows of pixels at once, for shaders that only color a texture.
//!
//! The numbers of a color have 8 bits here all the time. The result differs from the one of the shader by the rounding.

use super::raster::pixel::Paint;
use super::raster::{Plane, Shape};
use super::sample::{Pictures, Sight};
use super::shader::frame::Part;
use super::shader::plain::{Factor, Plain, Product};
use super::vertex::Varying;
use crate::device::{Blend, BlendEquation, BlendFactor, Channel, Rect};
use crate::pixels::format::Base;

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
    parts: &'a [Part],
    varyings: &'a [Varying],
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
    let (mut from, mut to) = (i64::from(left), i64::from(right));
    for e in &shape.edges {
        // The number in the middle of pixel 0, and what it gains with each pixel.
        let (start, gain) = (e.at(128, i64::from(y) * 256 + 128), e.a * 256);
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
        paint.takes_bytes().then_some(Self { plain, sight, paint, mix, parts, varyings })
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

    /// The number for a component, when it is the same in the whole shape and lies between 0 and 1.
    fn number(&self, planes: &[Plane], shape: &Shape, product: &Product) -> Option<f64> {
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
        (0.0..=1.000_01).contains(&all).then_some(all)
    }

    /// Whether a shape stands upright in front of the eye. Most of these shapes can be drawn here.
    pub fn is_flat(shape: &Shape) -> bool {
        shape.w[1] == 0.0 && shape.w[2] == 0.0 && shape.w[0] > 0.0 && shape.sprite.is_none()
    }

    /// Draws a shape inside of an area. False when it is no flat one, and then nothing is drawn.
    #[inline(always)]
    pub fn draw(&self, planes: &[Plane], shape: &Shape, area: &Rect) -> bool {
        if !Self::is_flat(shape) {
            return false;
        }
        let mut numbers = [0.0; 4];
        for (to, product) in numbers.iter_mut().zip(&self.plain.color) {
            let Some(v) = self.number(planes, shape, product) else { return false };
            *to = v;
        }
        // Components that have no texel start from white.
        let mut channels = [Channel::One; 4];
        for (to, product) in channels.iter_mut().zip(&self.plain.color) {
            if let (Some(c), Some(sight)) = (product.texel, self.sight) {
                *to = sight.order[usize::from(c & 3)];
            }
        }
        let (order, by) = (order(channels), numbers.map(|v| (v * 256.0).round() as u32));
        let is_tinted = by != [256; 4];
        let mut texels = None;
        if let (Some((_, [u, v])), Some(sight)) = (self.plain.texture, self.sight) {
            let (Some(u), Some(v)) = (self.plane(planes, shape, u), self.plane(planes, shape, v)) else {
                return false;
            };
            let slope = |i: usize| [u[i] as f32, v[i] as f32, 0.0];
            let Some(flat) = sight.flat_level(slope(1), slope(2)) else { return false };
            texels = Some((flat, sight.format(), u, v));
        }
        let area = area.intersect(&shape.bounds);
        let opaque = self.paint.base() == Base::Rgb;
        let color = by.iter().rev().fold(0, |all, v| all << 8 | ((v * 255 + 128) >> 8));
        let mut row = [0u32; ROW];
        for y in area.y..area.y + area.height {
            let (from, to) = span(shape, y, area.x, area.x + area.width);
            let mut x = from;
            while x < to {
                let count = ((to - x) as usize).min(ROW);
                let new = &mut row[..count];
                match &texels {
                    None => new.fill(color),
                    Some((flat, format, u, v)) => {
                        let (dx, dy) = (f64::from(x - shape.origin.0), f64::from(y - shape.origin.1));
                        let at = |p: &[f64; 3]| p[0] + p[1] * dx + p[2] * dy;
                        flat.row_of(*format, [at(u), at(v)], [u[1], v[1]], new);
                        if let Some(order) = &order {
                            put_in_order(new, order);
                        }
                        if is_tinted {
                            tint(new, by);
                        }
                    }
                }
                // SAFETY: the pixels lie inside of the picture, because the area does, and only this thread uses the row.
                let to = unsafe { std::slice::from_raw_parts_mut(self.paint.at(x, y), count) };
                match &self.mix {
                    Some(mix) => mix.run(to, new, opaque),
                    None => {
                        let full = if opaque { 0xff00_0000 } else { 0 };
                        to.iter_mut().zip(new).for_each(|(to, p)| *to = (*p | full).to_le_bytes());
                    }
                }
                x += count as i32;
            }
        }
        true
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
