//! Colours for the pixels of a shape, and how they are mixed with those of the target.

use std::ops::Range;
use std::sync::Arc;

use super::blend::{BlendMode, blend};
use super::blit::{self, Px};
use super::coverage::Cov;
use super::format::{self, PixelFormat};
use super::lanes::{N, Quad};
use super::simd::kernels;
use crate::color::{ColorFilter, ColorSpace};
use crate::shader::Prepared;
use crate::shader::gradient::{PreparedGradient, Stretch};
use crate::shader::runtime::PreparedEffect;

/// How the colours of a brush meet those of the target.
#[derive(Debug)]
pub(crate) enum Mix {
    Mode(BlendMode),
    Program(Box<PreparedEffect>),
}

/// Everything that decides the colour of a pixel but for the shape.
#[derive(Debug)]
pub(crate) struct Brush {
    source: Prepared,
    /// Applies to colours of a shader. For single colours it is already in the colour.
    alpha: f32,
    filter: Option<Arc<ColorFilter>>,
    mix: Mix,
    space: ColorSpace,
    /// The colour as bytes, when the bytes are all that is needed.
    solid: Option<Px>,
    /// The colour of all pixels that are fully covered, whatever was there.
    fill: Option<Px>,
    /// Source over or source with a shader, so that a row of bytes can be mixed.
    rows: bool,
    /// Every colour of the source is opaque.
    opaque: bool,
}

/// Buffers of one thread.
#[derive(Default)]
pub(crate) struct Scratch {
    row: Vec<Px>,
}

/// A row of pixels in memory: the target of a brush.
pub(crate) struct Row<'a> {
    pub bytes: &'a mut [u8],
    pub format: PixelFormat,
}

impl Brush {
    /// `opaque` tells that the source has no transparent pixel.
    pub fn new(
        source: Prepared,
        opaque: bool,
        alpha: f32,
        filter: Option<Arc<ColorFilter>>,
        mix: Mix,
        space: ColorSpace,
    ) -> Brush {
        let mut b =
            Brush { source, alpha, filter, mix, space, solid: None, fill: None, rows: false, opaque: false };
        b.opaque = opaque && alpha >= 1.0 && b.filter.as_ref().is_none_or(|f| f.keeps_opaque());
        if let Prepared::Color(c) = b.source {
            // A filter needs to run only once on a single colour.
            let mut q = Quad::splat(c.map(|v| v * alpha));
            if let Some(f) = b.filter.take() {
                f.apply(&mut q, 1, &space);
            }
            let c = q.get(0);
            b.source = Prepared::Color(c);
            b.alpha = 1.0;
            b.opaque = c[3] >= 1.0;
            let simple = match b.mix {
                Mix::Mode(BlendMode::SrcOver) => true,
                Mix::Mode(BlendMode::Src) => b.opaque,
                _ => false,
            };
            // Colours outside of the range of bytes need the long way.
            let bytes = c.map(|v| (v * 255.0 + 0.5) as u8);
            if simple && c.iter().all(|v| (0.0..=1.0).contains(v)) {
                b.solid = Some(bytes);
            }
            b.fill = match b.mix {
                Mix::Mode(BlendMode::Src) => Some(bytes),
                Mix::Mode(BlendMode::Clear) => Some([0; 4]),
                _ => None,
            };
        } else {
            b.rows = match b.mix {
                Mix::Mode(BlendMode::SrcOver) => true,
                Mix::Mode(BlendMode::Src) => b.opaque,
                _ => false,
            };
        }
        b
    }

    /// For layers and meshes, which bring their own colours.
    pub fn for_colors(alpha: f32, filter: Option<Arc<ColorFilter>>, mix: Mix, space: ColorSpace) -> Brush {
        let source = Prepared::Color([0.0; 4]);
        Brush { source, alpha, filter, mix, space, solid: None, fill: None, rows: false, opaque: false }
    }

    /// True when a fully covered pixel hides what was there.
    pub fn hides(&self) -> bool {
        match self.mix {
            Mix::Mode(BlendMode::SrcOver) => self.opaque,
            Mix::Mode(BlendMode::Src | BlendMode::Clear) => true,
            _ => false,
        }
    }

    /// True when a transparent source changes nothing.
    pub fn keeps_dst(&self) -> bool {
        self.filter.is_none() && matches!(self.mix, Mix::Mode(m) if m.transparent_keeps_dst())
    }

    /// The alpha for layers that are only laid over what is below.
    pub fn row_alpha(&self) -> Option<u8> {
        let plain = self.filter.is_none() && matches!(self.mix, Mix::Mode(BlendMode::SrcOver));
        plain.then_some((self.alpha.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
    }

    /// Paints `len` pixels. `row` starts at the pixel `x`.
    pub fn paint(&self, row: Row<'_>, x: i32, y: i32, len: usize, cov: Cov<'_>, scratch: &mut Scratch) {
        if row.format == PixelFormat::Rgba8888 {
            let dst = &mut row.bytes[..len * 4].as_chunks_mut::<4>().0[..];
            if let Some(c) = self.solid {
                solid(dst, c, cov);
                return;
            }
            if let (Some(c), Cov::Full | Cov::Const(255)) = (self.fill, cov) {
                blit::fill_row(dst, c);
                return;
            }
            let replaces = matches!(self.mix, Mix::Mode(BlendMode::Src))
                && matches!(cov, Cov::Full | Cov::Const(255))
                && !matches!(self.source, Prepared::Color(_));
            if self.rows || replaces {
                self.paint_row(dst, x, y, cov, self.opaque || replaces, scratch);
                return;
            }
        }
        self.paint_slow(row, x, y, len, cov);
    }

    /// `over` tells that nothing of the target shows through where it is covered.
    fn paint_row(&self, dst: &mut [Px], x: i32, y: i32, cov: Cov<'_>, over: bool, scratch: &mut Scratch) {
        let n = dst.len();
        if self.filter.is_none() && self.source.has_bytes() {
            if self.alpha >= 1.0
                && let Prepared::Image(i) = &self.source
                && let Some(src) = i.direct(x, y, n)
            {
                return mix_row(dst, src, over, cov);
            }
            if scratch.row.len() < n {
                scratch.row.resize(n, [0; 4]);
            }
            let src = &mut scratch.row[..n];
            if self.source.bytes(x, y, src) {
                if self.alpha < 1.0 {
                    blit::scale_row(src, (self.alpha.max(0.0) * 255.0 + 0.5) as u8);
                }
                return mix_row(dst, src, over, cov);
            }
        }
        if let Prepared::Gradient(g) = &self.source
            && self.paint_gradient(g, dst, x, y, cov, over)
        {
            return;
        }
        self.paint_blocks(dst, x, y, cov, over);
    }

    fn paint_blocks(&self, dst: &mut [Px], x: i32, y: i32, cov: Cov<'_>, over: bool) {
        let mut q = Quad::default();
        let mut bytes = [[0u8; 4]; N];
        for (i, part) in dst.chunks_mut(N).enumerate() {
            let at = i * N;
            self.colors(x + at as i32, y, part.len(), &mut q);
            format::pack_8888(&q, &mut bytes);
            let cov = cov.part(at..at + part.len());
            mix_row(part, &bytes[..part.len()], over, cov);
        }
    }

    /// Takes the short ways of a gradient: one colour for a row or a part of it, and no work where it is transparent. False when
    /// there is none.
    fn paint_gradient(
        &self,
        g: &PreparedGradient,
        dst: &mut [Px],
        x: i32,
        y: i32,
        cov: Cov<'_>,
        over: bool,
    ) -> bool {
        // Pixels that are covered alike in part have another rounding for one colour.
        if matches!(cov, Cov::Const(k) if k < 255) {
            return false;
        }
        let one = |mut q: Quad| {
            self.finish(&mut q, N);
            let mut bytes = [[0u8; 4]; N];
            format::pack_8888(&q, &mut bytes);
            bytes[0]
        };
        if g.is_in_rows() {
            let mut q = Quad::default();
            self.source.row(x, y, 1, &mut q);
            mix_color(dst, one(q), over, cov);
            return true;
        }
        if dst.len() < N {
            return false;
        }
        let all = x..x + dst.len() as i32;
        let Stretch { mut seen, flat } = g.stretch(all.clone(), y);
        if self.filter.is_some() || !matches!(self.mix, Mix::Mode(BlendMode::SrcOver)) {
            // Transparent pixels change the target too.
            seen = all.clone();
        }
        if seen == all && flat.is_none() {
            return false;
        }
        let flat = flat.filter(|(part, _)| part.start >= seen.start && part.end <= seen.end);
        let (middle, color) = flat.map_or((seen.end..seen.end, None), |(part, c)| (part, Some(c)));
        let mut paint = |part: Range<i32>, color: Option<Px>| {
            if part.is_empty() {
                return;
            }
            let places = (part.start - x) as usize..(part.end - x) as usize;
            let (to, cov) = (&mut dst[places.clone()], cov.part(places));
            match color {
                Some(c) => mix_color(to, c, over, cov),
                None => self.paint_blocks(to, part.start, y, cov, over),
            }
        };
        paint(seen.start..middle.start, None);
        paint(middle.clone(), color.map(|c| one(Quad::splat(c))));
        paint(middle.end..seen.end, None);
        true
    }

    /// The colours before they meet the target.
    fn colors(&self, x: i32, y: i32, n: usize, q: &mut Quad) {
        self.source.row(x, y, n, q);
        self.finish(q, n);
    }

    fn finish(&self, q: &mut Quad, n: usize) {
        if self.alpha < 1.0 {
            q.scale(self.alpha, n);
        }
        if let Some(f) = &self.filter {
            f.apply(q, n, &self.space);
        }
    }

    fn paint_slow(&self, row: Row<'_>, x: i32, y: i32, len: usize, cov: Cov<'_>) {
        let size = row.format.bytes();
        let mut q = Quad::default();
        for (i, part) in row.bytes[..len * size].chunks_mut(N * size).enumerate() {
            let n = part.len() / size;
            let at = i * N;
            self.colors(x + at as i32, y, n, &mut q);
            let cov = cov.part(at..at + n);
            self.meet(Row { bytes: part, format: row.format }, n, &mut q, cov);
        }
    }

    /// Mixes up to a block of given colours with the target. Alpha and filter of the brush are applied first.
    pub fn paint_colors(&self, row: Row<'_>, n: usize, q: &mut Quad, cov: Cov<'_>) {
        self.finish(q, n);
        self.meet(row, n, q, cov);
    }

    fn meet(&self, row: Row<'_>, n: usize, q: &mut Quad, cov: Cov<'_>) {
        let mut d = Quad::default();
        format::load(row.format, row.bytes, n, &mut d);
        match &self.mix {
            Mix::Mode(m) => {
                if row.format != PixelFormat::RgbaF16 {
                    // A target that has no brighter colours does not mix with them either.
                    q.clamp01(n);
                }
                blend(*m, q, &d, n);
            }
            Mix::Program(p) => p.blend(q, &d, n),
        }
        match cov {
            Cov::Full | Cov::Const(255) => {}
            Cov::Const(c) => weigh(q, &d, &[c as f32 * (1.0 / 255.0); N]),
            Cov::Mask(m) => {
                let mut k = [0.0f32; N];
                for (k, m) in k.iter_mut().zip(m) {
                    *k = *m as f32 * (1.0 / 255.0);
                }
                weigh(q, &d, &k);
            }
        }
        format::store(row.format, row.bytes, n, q);
    }
}

fn solid(dst: &mut [Px], c: Px, cov: Cov<'_>) {
    match cov {
        Cov::Full | Cov::Const(255) => {
            if c[3] == 255 {
                blit::fill_row(dst, c);
            } else if c[3] > 0 || c != [0; 4] {
                blit::over_color(dst, c);
            }
        }
        Cov::Const(k) => {
            if c[3] == 255 {
                let k16 = k as u32;
                // One weight for all pixels is a colour with that alpha.
                let c = c.map(|v| blit::mul255(v as u32, k16) as u8);
                blit::over_color(dst, c);
            } else {
                blit::over_color(dst, c.map(|v| blit::mul255(v as u32, k as u32) as u8));
            }
        }
        Cov::Mask(m) => {
            if c[3] == 255 {
                blit::mix_color_mask(dst, c, m);
            } else {
                blit::over_color_mask(dst, c, m);
            }
        }
    }
}

/// The same as [`mix_row`] with a row of one colour. Each pixel is covered completely or has a place in a mask.
fn mix_color(dst: &mut [Px], c: Px, opaque: bool, cov: Cov<'_>) {
    match (cov, opaque) {
        (Cov::Mask(m), true) => blit::mix_color_mask(dst, c, m),
        (Cov::Mask(m), false) => blit::over_color_mask(dst, c, m),
        (_, true) => blit::fill_row(dst, c),
        (_, false) => blit::over_color(dst, c),
    }
}

/// Mixes a row of premultiplied bytes with the target.
pub(crate) fn mix_row(dst: &mut [Px], src: &[Px], opaque: bool, cov: Cov<'_>) {
    match (cov, opaque) {
        (Cov::Full | Cov::Const(255), true) => dst.copy_from_slice(src),
        (Cov::Full | Cov::Const(255), false) => blit::over_row(dst, src),
        (Cov::Const(k), true) => blit::mix_row_alpha(dst, src, k),
        (Cov::Const(k), false) => blit::over_row_alpha(dst, src, k),
        (Cov::Mask(m), true) => blit::mix_row_mask(dst, src, m),
        (Cov::Mask(m), false) => blit::over_row_mask(dst, src, m),
    }
}

kernels! {
    /// The target where the weight is zero, the new colour where it is one.
    fn weigh(q: &mut Quad, d: &Quad, k: &[f32; N]) {
        for (q, d) in [(&mut q.r, &d.r), (&mut q.g, &d.g), (&mut q.b, &d.b), (&mut q.a, &d.a)] {
            for i in 0..N {
                q.0[i] = d.0[i] + (q.0[i] - d.0[i]) * k[i];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Color;
    use crate::geom::{Matrix, pt};
    use crate::shader::gradient::{Gradient, GradientKind};
    use crate::shader::{Shader, TileMode};

    const WIDTH: usize = 400;

    /// Paints rows of a gradient in the short way where there is one, and block after block. Gives how many pixels were painted
    /// without blocks.
    fn same(gradient: &Gradient, m: &Matrix, alpha: f32, mode: BlendMode) -> usize {
        let space = ColorSpace::SRGB;
        let shader = Shader::Gradient(Arc::new(gradient.clone()), Matrix::IDENTITY);
        let Some(source) = shader.prepare(m, &space, Color::BLACK) else { return 0 };
        let brush = Brush::new(source, gradient.is_opaque(), alpha, None, Mix::Mode(mode), space);
        let over = brush.opaque || mode == BlendMode::Src;
        let Prepared::Gradient(g) = &brush.source else { panic!("a gradient") };
        let back: Vec<Px> = (0..WIDTH).map(|i| [i as u8 / 2, 90, 255 - i as u8 / 2, 255]).collect();
        let mask: Vec<u8> = (0..WIDTH).map(|i| (i * 7) as u8).collect();
        let mut short = 0;
        for y in (-40..440).step_by(13) {
            for (x, len) in [(0, WIDTH), (-170, WIDTH), (37, 65), (250, 20)] {
                for cov in [Cov::Full, Cov::Const(255), Cov::Const(99), Cov::Mask(&mask[..len])] {
                    let (mut a, mut b) = (back[..len].to_vec(), back[..len].to_vec());
                    brush.paint_blocks(&mut a, x, y, cov, over);
                    brush.paint_row(&mut b, x, y, cov, over, &mut Scratch::default());
                    let wrong = a.iter().zip(&b).position(|(a, b)| a != b);
                    assert_eq!(wrong, None, "{gradient:?} {m:?} {alpha} {mode:?} {x},{y} {cov:?}");
                    short += usize::from(brush.paint_gradient(g, &mut b, x, y, cov, over)) * len;
                }
            }
        }
        short
    }

    #[test]
    fn short_ways_change_nothing() {
        let (red, blue, none) =
            (Color::from_argb(0xffea4335), Color::from_argb(0x801a73e8), Color::from_argb(0x0000_00ff));
        let kinds = [
            GradientKind::Linear { from: pt(10.0, 20.0), to: pt(10.0, 300.0) },
            GradientKind::Linear { from: pt(300.0, 20.0), to: pt(40.0, 20.0) },
            GradientKind::Linear { from: pt(30.0, 0.0), to: pt(200.0, 350.0) },
            GradientKind::Radial { center: pt(180.0, 210.0), radius: 150.0 },
            GradientKind::Radial { center: pt(-20.0, 90.0), radius: 260.3 },
            GradientKind::Sweep { center: pt(100.0, 100.0) },
            GradientKind::Focal {
                start: pt(90.0, 90.0),
                start_radius: 0.0,
                end: pt(120.0, 120.0),
                end_radius: 200.0,
            },
        ];
        let colors: [(&[Color], &[f32]); 6] = [
            (&[red, red], &[]),
            (&[blue, none], &[]),
            (&[red, red, none, none], &[0.0, 0.3, 0.6, 1.0]),
            (&[none, blue, none], &[0.2, 0.5, 0.7]),
            (&[red, blue, blue, none], &[0.0, 0.5, 0.5, 1.0]),
            (&[blue, none, none], &[0.0, 1.0, 1.0]),
        ];
        let turned = Matrix::rotate(20.0).concat(&Matrix::scale(1.3, 0.6));
        let mut short = Vec::new();
        for kind in kinds {
            let before = short.iter().sum::<usize>();
            for (colors, stops) in colors {
                for tile in [TileMode::Clamp, TileMode::Decal, TileMode::Repeat, TileMode::Mirror] {
                    let g = Gradient::new(kind, colors, stops, ColorSpace::SRGB, tile).unwrap();
                    for (m, alpha, mode) in [
                        (Matrix::IDENTITY, 1.0, BlendMode::SrcOver),
                        (turned, 0.6, BlendMode::SrcOver),
                        (Matrix::IDENTITY, 1.0, BlendMode::Src),
                    ] {
                        short.push(same(&g, &m, alpha, mode));
                    }
                }
            }
            let found = short.iter().sum::<usize>() - before;
            let is_known = matches!(kind, GradientKind::Linear { .. } | GradientKind::Radial { .. });
            assert_eq!(found > 0, is_known, "{kind:?}");
        }
    }
}
