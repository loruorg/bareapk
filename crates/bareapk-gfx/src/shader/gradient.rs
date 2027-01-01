//! Linear, radial and sweep gradients.

use std::ops::Range;

use super::{Coords, TileMode};
use crate::color::{Color, ColorSpace, Xform};
use crate::geom::{Matrix, Point};
use crate::raster::lanes::{Lanes, N, Quad};
use crate::raster::simd::{kernels, larger, smaller};

/// Where the colours lie.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GradientKind {
    Linear {
        from: Point,
        to: Point,
    },
    Radial {
        center: Point,
        radius: f32,
    },
    /// Between two circles, `RadialGradient` with a focal circle.
    Focal {
        start: Point,
        start_radius: f32,
        end: Point,
        end_radius: f32,
    },
    /// Around a centre, clockwise from the right.
    Sweep {
        center: Point,
    },
}

/// Colours along a line, a radius or an angle.
#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    kind: GradientKind,
    colors: Vec<Color>,
    /// Increasing, from 0 to 1, one for each colour.
    stops: Vec<f32>,
    space: ColorSpace,
    tile: TileMode,
}

impl Gradient {
    pub fn kind(&self) -> &GradientKind {
        &self.kind
    }

    pub fn colors(&self) -> &[Color] {
        &self.colors
    }

    /// Where each colour is, from 0 to 1.
    pub fn stops(&self) -> &[f32] {
        &self.stops
    }

    pub fn space(&self) -> &ColorSpace {
        &self.space
    }

    pub fn tile(&self) -> TileMode {
        self.tile
    }

    /// `positions` may be empty, then the colours are spread evenly. `None` without colours or when the counts
    /// differ.
    pub fn new(
        kind: GradientKind,
        colors: &[Color],
        positions: &[f32],
        space: ColorSpace,
        tile: TileMode,
    ) -> Option<Gradient> {
        if colors.is_empty() || (!positions.is_empty() && positions.len() != colors.len()) {
            return None;
        }
        let mut c = colors.to_vec();
        let mut stops: Vec<f32> = if positions.is_empty() {
            let last = (c.len() - 1).max(1) as f32;
            (0..c.len()).map(|i| i as f32 / last).collect()
        } else {
            let mut low = 0.0f32;
            positions
                .iter()
                .map(|p| {
                    low = p.clamp(low, 1.0);
                    low
                })
                .collect()
        };
        if stops[0] > 0.0 {
            stops.insert(0, 0.0);
            c.insert(0, c[0]);
        }
        if stops[stops.len() - 1] < 1.0 {
            stops.push(1.0);
            c.push(c[c.len() - 1]);
        }
        Some(Gradient { kind, colors: c, stops, space, tile })
    }

    pub fn is_opaque(&self) -> bool {
        self.colors.iter().all(|c| c.is_opaque())
            && self.tile != TileMode::Decal
            && !matches!(self.kind, GradientKind::Focal { .. })
    }

    pub(crate) fn prepare(&self, to_local: &Matrix, space: &ColorSpace) -> Option<PreparedGradient> {
        let xform = Xform::new(&self.space, space);
        let colors: Vec<[f32; 4]> = self
            .colors
            .iter()
            .map(|c| {
                // Android mixes premultiplied colours, so a transparent one adds no tint.
                xform.color(*c).premultiplied()
            })
            .collect();
        const NEARLY: f32 = 1.0 / (1 << 15) as f32;
        let mut shape = Position::Linear;
        let matrix = match self.kind {
            GradientKind::Linear { from, to } => {
                let d = to - from;
                let l = d.length();
                if l.is_nan() || l < NEARLY {
                    return self.degenerate(&colors);
                }
                // Turns and scales the line onto the x axis from zero to one.
                let k = 1.0 / l;
                let u = d * k;
                Matrix([u.x * k, u.y * k, 0.0, -u.y * k, u.x * k, 0.0, 0.0, 0.0, 1.0])
                    .pre_translate(-from.x, -from.y)
            }
            GradientKind::Radial { center, radius } => {
                if radius.is_nan() || radius < NEARLY {
                    return self.degenerate(&colors);
                }
                shape = Position::Radial;
                Matrix::scale(1.0 / radius, 1.0 / radius).pre_translate(-center.x, -center.y)
            }
            GradientKind::Sweep { center } => {
                shape = Position::Sweep;
                Matrix::translate(-center.x, -center.y)
            }
            GradientKind::Focal { start, start_radius, end, end_radius } => {
                let d = end - start;
                if d.length() < NEARLY && (end_radius - start_radius).abs() < NEARLY {
                    return if self.tile == TileMode::Clamp && end_radius > NEARLY {
                        Some(ring(start, end_radius, &colors, to_local))
                    } else {
                        self.degenerate(&colors)
                    };
                }
                shape = Position::Focal { d, r0: start_radius, dr: end_radius - start_radius };
                Matrix::translate(-start.x, -start.y)
            }
        };
        let mut pieces = Vec::with_capacity(self.stops.len());
        for i in 0..self.stops.len().max(2) - 1 {
            let (a, b) = (i, (i + 1).min(self.stops.len() - 1));
            let (t0, t1) = (self.stops[a], self.stops[b]);
            if t1 <= t0 && self.stops.len() > 2 {
                continue;
            }
            let k = if t1 > t0 { 1.0 / (t1 - t0) } else { 0.0 };
            let slope: [f32; 4] = std::array::from_fn(|c| (colors[b][c] - colors[a][c]) * k);
            let base = std::array::from_fn(|c| colors[a][c] - slope[c] * t0);
            pieces.push(Piece { from: t0, base, slope });
        }
        let n = self.stops.len();
        Some(PreparedGradient {
            matrix: matrix.concat(to_local),
            shape,
            pieces,
            first: colors[0],
            last: colors[colors.len() - 1],
            tile: self.tile,
            hard_ends: n > 2 && (self.stops[0] == self.stops[1] || self.stops[n - 2] == self.stops[n - 1]),
        })
    }

    /// What Android draws when start and end are the same.
    fn degenerate(&self, colors: &[[f32; 4]]) -> Option<PreparedGradient> {
        let color = match self.tile {
            TileMode::Decal => return None,
            TileMode::Clamp => colors[colors.len() - 1],
            TileMode::Repeat | TileMode::Mirror => {
                // The average over the whole length.
                let mut sum = [0.0f32; 4];
                for i in 0..self.stops.len() - 1 {
                    let w = (self.stops[i + 1] - self.stops[i]) * 0.5;
                    for (c, s) in sum.iter_mut().enumerate() {
                        *s += w * (colors[i][c] + colors[i + 1][c]);
                    }
                }
                sum
            }
        };
        Some(PreparedGradient {
            matrix: Matrix::IDENTITY,
            shape: Position::Linear,
            pieces: vec![Piece { from: 0.0, base: color, slope: [0.0; 4] }],
            first: color,
            last: color,
            tile: TileMode::Clamp,
            hard_ends: false,
        })
    }
}

/// Two equal circles: the first colour inside of them and the last one outside.
fn ring(center: Point, radius: f32, colors: &[[f32; 4]], to_local: &Matrix) -> PreparedGradient {
    let (first, last) = (colors[0], colors[colors.len() - 1]);
    let flat = |from, base| Piece { from, base, slope: [0.0; 4] };
    PreparedGradient {
        matrix: Matrix::scale(1.0 / radius, 1.0 / radius)
            .pre_translate(-center.x, -center.y)
            .concat(to_local),
        shape: Position::Radial,
        pieces: vec![flat(0.0, first), flat(1.0, last)],
        first,
        last,
        tile: TileMode::Clamp,
        hard_ends: false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Position {
    Linear,
    Radial,
    Sweep,
    Focal { d: Point, r0: f32, dr: f32 },
}

/// Colours between two stops: `base + slope * t`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Piece {
    from: f32,
    base: [f32; 4],
    slope: [f32; 4],
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PreparedGradient {
    matrix: Matrix,
    shape: Position,
    pieces: Vec<Piece>,
    first: [f32; 4],
    last: [f32; 4],
    tile: TileMode,
    /// Two colours lie at the same place at one of the ends.
    hard_ends: bool,
}

/// What is known about a row of pixels without a look at each one.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Stretch {
    /// Pixels that can have a colour. All others are transparent.
    pub seen: Range<i32>,
    /// Some of them, all with this colour.
    pub flat: Option<(Range<i32>, [f32; 4])>,
}

/// Whether nothing is left of a colour in bytes.
fn is_nothing(c: [f32; 4]) -> bool {
    c.iter().all(|v| v.abs() * 255.0 < 0.499)
}

impl PreparedGradient {
    /// From here on everything is transparent, along the line or the radius.
    fn end(&self) -> f32 {
        let last = self.pieces.len() - 1;
        let at = |i: usize, t: f32| -> [f32; 4] {
            std::array::from_fn(|c| self.pieces[i].base[c] + self.pieces[i].slope[c] * t)
        };
        let beyond = match self.tile {
            TileMode::Decal => true,
            TileMode::Clamp => is_nothing(at(last, 1.0)) && (!self.hard_ends || is_nothing(self.last)),
            TileMode::Repeat | TileMode::Mirror => false,
        };
        if !beyond {
            return f32::INFINITY;
        }
        let to = |i: usize| self.pieces.get(i + 1).map_or(1.0, |p| p.from);
        let is_empty = |i: &usize| is_nothing(at(*i, self.pieces[*i].from)) && is_nothing(at(*i, to(*i)));
        (0..=last).rev().take_while(is_empty).last().map_or(1.0, |i| self.pieces[i].from)
    }

    /// The pixels of a row whose place on the line or the radius is at most `t`.
    fn up_to(&self, t: f32, y: i32) -> Option<Range<f64>> {
        const ALL: Range<f64> = f64::NEG_INFINITY..f64::INFINITY;
        let m = self.matrix.0.map(f64::from);
        let (y, t) = (f64::from(y) + 0.5, f64::from(t));
        if t == f64::INFINITY {
            return Some(ALL);
        }
        let u = m[1] * y + m[2];
        if self.shape == Position::Linear {
            let border = (t - u) / m[0];
            return match m[0] {
                0.0 => (u <= t).then_some(ALL),
                right if right > 0.0 => Some(f64::NEG_INFINITY..border),
                _ => Some(border..f64::INFINITY),
            };
        }
        // Where the row cuts the circle.
        let v = m[4] * y + m[5];
        let (a, b, c) = (m[0] * m[0] + m[3] * m[3], m[0] * u + m[3] * v, u * u + v * v - t * t);
        let root = b * b - a * c;
        (a > 0.0 && root >= 0.0).then(|| (-b - root.sqrt()) / a..(-b + root.sqrt()) / a)
    }

    /// Looks at the pixels `x` of a row.
    pub fn stretch(&self, x: Range<i32>, y: i32) -> Stretch {
        let known = self.matrix.is_affine() && matches!(self.shape, Position::Linear | Position::Radial);
        if !known {
            return Stretch { seen: x, flat: None };
        }
        // The centres of the pixels in a part of the row. One more or less on both sides is for the errors of small numbers.
        let pixels = |part: Option<Range<f64>>, more: f64| {
            let part = part.unwrap_or(0.0..f64::NEG_INFINITY);
            let inside = |at: f64| at.clamp(f64::from(x.start), f64::from(x.end)) as i32;
            let (from, to) =
                (inside((part.start - 0.5 - more).ceil()), inside((part.end + 0.5 + more).floor()));
            from..to.max(from)
        };
        let seen = pixels(self.up_to(self.end(), y), 1.0);
        // A disk with one colour.
        let middle = &self.pieces[0];
        let is_flat = self.shape == Position::Radial
            && matches!(self.tile, TileMode::Clamp | TileMode::Decal)
            && middle.slope == [0.0; 4];
        let radius = self.pieces.get(1).map_or(1.0, |p| p.from);
        let flat = is_flat.then(|| pixels(self.up_to(radius, y), -2.0)).filter(|part| !part.is_empty());
        Stretch { seen, flat: flat.map(|part| (part, middle.base)) }
    }

    /// The colour when all of it has the same one.
    pub fn constant(&self) -> Option<[f32; 4]> {
        let everywhere = self.tile != TileMode::Decal && !matches!(self.shape, Position::Focal { .. });
        let same = |p: &Piece| p.slope == [0.0; 4] && p.base == self.first;
        (everywhere && self.last == self.first && self.pieces.iter().all(same)).then_some(self.first)
    }

    /// Whether all pixels of a row have the same colour.
    pub fn is_in_rows(&self) -> bool {
        self.shape == Position::Linear && self.matrix.is_affine() && self.matrix.0[0] == 0.0
    }

    pub fn eval(&self, at: &Coords, n: usize, out: &mut Quad) {
        let p = at.mapped(&self.matrix);
        let mut t = Lanes::default();
        match self.shape {
            Position::Linear => t = p.x,
            Position::Radial => radial(&p, &mut t),
            Position::Sweep => {
                for i in 0..n {
                    let a = p.y.0[i].atan2(p.x.0[i]) * (0.5 / std::f32::consts::PI);
                    t.0[i] = if a < 0.0 { a + 1.0 } else { a };
                }
            }
            Position::Focal { d, r0, dr } => {
                for i in 0..n {
                    t.0[i] = focal(p.point(i), d, r0, dr);
                }
            }
        }
        let holes = matches!(self.shape, Position::Focal { .. }) || self.tile == TileMode::Decal;
        let raw = t;
        match self.tile {
            TileMode::Clamp | TileMode::Decal => clamp(&mut t),
            TileMode::Repeat => repeat(&mut t),
            TileMode::Mirror => mirror(&mut t),
        }
        match &self.pieces[..] {
            [one] => line(one, &t, out),
            many if many.len() <= 8 => {
                line(&many[0], &t, out);
                for p in &many[1..] {
                    line_from(p, &t, out);
                }
            }
            many => {
                for i in 0..n {
                    let k = many.partition_point(|p| p.from <= t.0[i]).max(1) - 1;
                    let p = &many[k];
                    out.set(i, std::array::from_fn(|c| p.base[c] + p.slope[c] * t.0[i]));
                }
            }
        }
        if self.tile == TileMode::Clamp && self.hard_ends {
            // Exactly at the ends a hard stop shows the outer colour.
            ends(&raw, &self.first, &self.last, out);
        }
        if holes {
            for i in 0..n {
                let v = raw.0[i];
                if v.is_nan() || (self.tile == TileMode::Decal && !(0.0..=1.0).contains(&v)) {
                    out.set(i, [0.0; 4]);
                }
            }
        }
    }
}

/// The largest `t` whose circle goes through the point and has a radius that is not negative.
fn focal(p: Point, d: Point, r0: f32, dr: f32) -> f32 {
    let a = d.dot(d) - dr * dr;
    let b = p.dot(d) + r0 * dr;
    let c = p.dot(p) - r0 * r0;
    let ok = |t: f32| r0 + t * dr >= 0.0;
    if a.abs() < 1e-6 {
        let t = c / (2.0 * b);
        return if t.is_finite() && ok(t) { t } else { f32::NAN };
    }
    let disc = b * b - a * c;
    if disc < 0.0 {
        return f32::NAN;
    }
    let root = disc.sqrt();
    let (t0, t1) = ((b + root) / a, (b - root) / a);
    let (high, low) = (t0.max(t1), t0.min(t1));
    if ok(high) {
        high
    } else if ok(low) {
        low
    } else {
        f32::NAN
    }
}

kernels! {
    fn radial(p: &Coords, t: &mut Lanes) {
        for i in 0..N {
            t.0[i] = (p.x.0[i] * p.x.0[i] + p.y.0[i] * p.y.0[i]).sqrt();
        }
    }

    fn clamp(t: &mut Lanes) {
        for v in &mut t.0 {
            *v = smaller(larger(*v, 0.0), 1.0);
        }
    }

    fn repeat(t: &mut Lanes) {
        for v in &mut t.0 {
            *v -= v.floor();
        }
    }

    fn mirror(t: &mut Lanes) {
        for v in &mut t.0 {
            let u = *v - 1.0;
            *v = (u - 2.0 * (u * 0.5).floor() - 1.0).abs();
        }
    }

    fn line(p: &Piece, t: &Lanes, out: &mut Quad) {
        for i in 0..N {
            let t = t.0[i];
            out.r.0[i] = p.base[0] + p.slope[0] * t;
            out.g.0[i] = p.base[1] + p.slope[1] * t;
            out.b.0[i] = p.base[2] + p.slope[2] * t;
            out.a.0[i] = p.base[3] + p.slope[3] * t;
        }
    }

    fn ends(raw: &Lanes, first: &[f32; 4], last: &[f32; 4], out: &mut Quad) {
        for (c, ch) in [&mut out.r, &mut out.g, &mut out.b, &mut out.a].into_iter().enumerate() {
            for i in 0..N {
                let v = if raw.0[i] < 0.0 { first[c] } else { ch.0[i] };
                ch.0[i] = if raw.0[i] > 1.0 { last[c] } else { v };
            }
        }
    }

    fn line_from(p: &Piece, t: &Lanes, out: &mut Quad) {
        for (c, ch) in [&mut out.r, &mut out.g, &mut out.b, &mut out.a].into_iter().enumerate() {
            for i in 0..N {
                let v = p.base[c] + p.slope[c] * t.0[i];
                ch.0[i] = if t.0[i] >= p.from { v } else { ch.0[i] };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::pt;

    fn at(g: &Gradient, p: Point) -> [f32; 4] {
        let g = g.prepare(&Matrix::IDENTITY, &ColorSpace::SRGB).unwrap();
        let mut c = Coords::default();
        c.x.0[0] = p.x;
        c.y.0[0] = p.y;
        let mut q = Quad::default();
        g.eval(&c, 1, &mut q);
        q.get(0)
    }

    fn near(a: [f32; 4], b: [f32; 4]) {
        assert!(a.iter().zip(b).all(|(a, b)| (a - b).abs() < 2e-3), "{a:?} != {b:?}");
    }

    const RED: Color = Color::new(1.0, 0.0, 0.0, 1.0);
    const BLUE: Color = Color::new(0.0, 0.0, 1.0, 1.0);

    fn make(kind: GradientKind, colors: &[Color], stops: &[f32], tile: TileMode) -> Gradient {
        Gradient::new(kind, colors, stops, ColorSpace::SRGB, tile).unwrap()
    }

    #[test]
    fn linear_with_each_tile_mode() {
        let kind = GradientKind::Linear { from: pt(10.0, 0.0), to: pt(20.0, 0.0) };
        let g = |t| make(kind, &[RED, BLUE], &[], t);
        near(at(&g(TileMode::Clamp), pt(12.5, 9.0)), [0.75, 0.0, 0.25, 1.0]);
        near(at(&g(TileMode::Clamp), pt(0.0, 9.0)), [1.0, 0.0, 0.0, 1.0]);
        near(at(&g(TileMode::Repeat), pt(22.5, 0.0)), [0.75, 0.0, 0.25, 1.0]);
        near(at(&g(TileMode::Mirror), pt(22.5, 0.0)), [0.25, 0.0, 0.75, 1.0]);
        near(at(&g(TileMode::Decal), pt(22.5, 0.0)), [0.0; 4]);
    }

    #[test]
    fn stops_and_transparency() {
        let kind = GradientKind::Linear { from: pt(0.0, 0.0), to: pt(1.0, 0.0) };
        let clear = Color::new(0.0, 0.0, 1.0, 0.0);
        let g = make(kind, &[RED, RED, BLUE, clear], &[0.0, 0.5, 0.5, 1.0], TileMode::Clamp);
        near(at(&g, pt(0.49, 0.0)), [1.0, 0.0, 0.0, 1.0]);
        near(at(&g, pt(0.5, 0.0)), [0.0, 0.0, 1.0, 1.0]);
        near(at(&g, pt(0.75, 0.0)), [0.0, 0.0, 0.5, 0.5]);
        let many: Vec<Color> = (0..20).map(|i| Color::new(i as f32 / 19.0, 0.0, 0.0, 1.0)).collect();
        near(at(&make(kind, &many, &[], TileMode::Clamp), pt(0.35, 0.0)), [0.35, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn round_kinds() {
        let g = make(
            GradientKind::Radial { center: pt(5.0, 5.0), radius: 10.0 },
            &[RED, BLUE],
            &[],
            TileMode::Clamp,
        );
        near(at(&g, pt(5.0, 10.0)), [0.5, 0.0, 0.5, 1.0]);
        let g = make(GradientKind::Sweep { center: pt(0.0, 0.0) }, &[RED, BLUE], &[], TileMode::Clamp);
        near(at(&g, pt(0.0, 3.0)), [0.75, 0.0, 0.25, 1.0]);
        near(at(&g, pt(0.0, -3.0)), [0.25, 0.0, 0.75, 1.0]);
        let kind = GradientKind::Focal {
            start: pt(0.0, 0.0),
            start_radius: 0.0,
            end: pt(0.0, 0.0),
            end_radius: 10.0,
        };
        near(at(&make(kind, &[RED, BLUE], &[], TileMode::Clamp), pt(5.0, 0.0)), [0.5, 0.0, 0.5, 1.0]);
        let cone = GradientKind::Focal {
            start: pt(0.0, 0.0),
            start_radius: 1.0,
            end: pt(10.0, 0.0),
            end_radius: 1.0,
        };
        let g = make(cone, &[RED, BLUE], &[], TileMode::Clamp);
        near(at(&g, pt(5.0, 1.0)), [0.5, 0.0, 0.5, 1.0]);
        near(at(&g, pt(5.0, 1.5)), [0.0; 4]);
        let equal = GradientKind::Focal {
            start: pt(2.0, 0.0),
            start_radius: 3.0,
            end: pt(2.0, 0.0),
            end_radius: 3.0,
        };
        let g = make(equal, &[RED, BLUE], &[], TileMode::Clamp);
        near(at(&g, pt(4.9, 0.0)), [1.0, 0.0, 0.0, 1.0]);
        near(at(&g, pt(5.1, 0.0)), [0.0, 0.0, 1.0, 1.0]);
    }
}
