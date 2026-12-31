//! Colours for the pixels of a shape, and how they are mixed with those of the target.

use std::sync::Arc;

use super::blend::{BlendMode, blend};
use super::blit::{self, Px};
use super::coverage::Cov;
use super::format::{self, PixelFormat};
use super::lanes::{N, Quad};
use super::simd::kernels;
use crate::color::{ColorFilter, ColorSpace};
use crate::shader::Prepared;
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
        let mut q = Quad::default();
        let mut bytes = [[0u8; 4]; N];
        for (i, part) in dst.chunks_mut(N).enumerate() {
            let at = i * N;
            self.colors(x + at as i32, y, part.len(), &mut q);
            format::pack_8888(&q, &mut bytes);
            let cov = match cov {
                Cov::Mask(m) => Cov::Mask(&m[at..at + part.len()]),
                c => c,
            };
            mix_row(part, &bytes[..part.len()], over, cov);
        }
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
            let cov = match cov {
                Cov::Mask(m) => Cov::Mask(&m[at..at + n]),
                c => c,
            };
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
