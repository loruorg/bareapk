//! Shaders: functions from a position to a colour.

pub mod gradient;
pub mod image;
pub(crate) mod pixels;
pub mod runtime;

use std::sync::Arc;

use crate::bitmap::Bitmap;
use crate::color::{Color, ColorFilter, ColorSpace, Xform};
use crate::geom::{Matrix, Point, pt};
use crate::raster::blend::{BlendMode, blend};
use crate::raster::blit::Px;
use crate::raster::lanes::{Lanes, N, Quad};
use crate::raster::simd::kernels;
use gradient::{Gradient, PreparedGradient};
use image::PreparedImage;
use pixels::AsPixels;
use runtime::{PreparedEffect, RuntimeEffect};

/// `Shader.TileMode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TileMode {
    #[default]
    Clamp,
    Repeat,
    Mirror,
    Decal,
}

/// How a bitmap is read between its pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Filter {
    Nearest,
    #[default]
    Linear,
}

/// `android.graphics.Shader` and its subclasses, each with its local matrix.
#[derive(Clone, Debug)]
pub enum Shader {
    /// A colour that is given in the space.
    Color(Color, ColorSpace),
    Gradient(Arc<Gradient>, Matrix),
    Image {
        bitmap: Bitmap,
        tile: (TileMode, TileMode),
        filter: Filter,
        local: Matrix,
    },
    /// `ComposeShader`.
    Compose {
        dst: Arc<Shader>,
        src: Arc<Shader>,
        mode: BlendMode,
        local: Matrix,
    },
    Runtime(Arc<RuntimeEffect>, Matrix),
    /// A shader whose colours go through a filter.
    Filtered(Arc<Shader>, Arc<ColorFilter>),
    /// A shader in the place of a picture with its colours. They have the range that pixels have.
    /// The number is the width of the picture.
    Pixels(Arc<Shader>, usize),
}

impl Shader {
    /// True when every pixel is opaque.
    pub fn is_opaque(&self) -> bool {
        match self {
            Shader::Color(c, _) => c.is_opaque(),
            Shader::Gradient(g, _) => g.is_opaque(),
            Shader::Image { bitmap, tile, .. } => {
                bitmap.info().alpha == crate::bitmap::AlphaType::Opaque
                    && tile.0 != TileMode::Decal
                    && tile.1 != TileMode::Decal
            }
            Shader::Filtered(s, f) => s.is_opaque() && f.keeps_opaque(),
            Shader::Pixels(s, _) => s.is_opaque(),
            Shader::Compose { .. } | Shader::Runtime(..) => false,
        }
    }

    /// The same shader with one more matrix that applies first to positions of the caller.
    pub fn with_local(&self, m: &Matrix) -> Shader {
        let mut s = self.clone();
        match &mut s {
            Shader::Color(..) => {}
            Shader::Gradient(_, l) | Shader::Runtime(_, l) => *l = m.concat(l),
            Shader::Image { local, .. } => *local = m.concat(local),
            // The own matrix of the pair stays the first one, see [`Shader::prepare`].
            Shader::Compose { dst, src, .. } => {
                *dst = Arc::new(dst.with_local(m));
                *src = Arc::new(src.with_local(m));
            }
            Shader::Filtered(inner, _) | Shader::Pixels(inner, _) => *inner = Arc::new(inner.with_local(m)),
        }
        s
    }

    /// The same shader with copies of all bitmaps that share memory with `target`, or `None` when there is none.
    /// A bitmap that is drawn on itself needs this.
    pub(crate) fn detached(&self, target: &Bitmap) -> Option<Shader> {
        Some(match self {
            Shader::Color(..) | Shader::Gradient(..) => return None,
            Shader::Image { bitmap, tile, filter, local } => {
                if !bitmap.shares_pixels(target) {
                    return None;
                }
                Shader::Image {
                    bitmap: bitmap.converted(*bitmap.info())?.with_gain(bitmap.gain.clone()),
                    tile: *tile,
                    filter: *filter,
                    local: *local,
                }
            }
            Shader::Compose { dst, src, mode, local } => {
                let (d, s) = (dst.detached(target), src.detached(target));
                if d.is_none() && s.is_none() {
                    return None;
                }
                Shader::Compose {
                    dst: d.map_or(dst.clone(), Arc::new),
                    src: s.map_or(src.clone(), Arc::new),
                    mode: *mode,
                    local: *local,
                }
            }
            Shader::Runtime(e, local) => Shader::Runtime(Arc::new(e.detached(target)?), *local),
            Shader::Filtered(s, f) => Shader::Filtered(Arc::new(s.detached(target)?), f.clone()),
            Shader::Pixels(s, width) => Shader::Pixels(Arc::new(s.detached(target)?), *width),
        })
    }

    /// Makes the shader ready for a matrix and a target colour space. `None` when a matrix has no inverse, so
    /// that nothing can be drawn. `color` tints bitmaps that have only alpha.
    pub(crate) fn prepare(&self, m: &Matrix, space: &ColorSpace, color: Color) -> Option<Prepared> {
        self.prepare_part(m, &Matrix::IDENTITY, space, color)
    }

    /// The same for a part of a composed shader. Android applies the matrix of the pair, `outer`, before that of the part.
    fn prepare_part(&self, m: &Matrix, outer: &Matrix, space: &ColorSpace, color: Color) -> Option<Prepared> {
        let placed = |local: &Matrix| m.concat(local).concat(outer);
        Some(match self {
            Shader::Color(c, from) => Prepared::Color(Xform::new(from, space).color(*c).premultiplied()),
            Shader::Gradient(g, local) => {
                Prepared::Gradient(Box::new(g.prepare(&placed(local).invert()?, space)?))
            }
            Shader::Image { bitmap, tile, filter, local } => {
                let to_image = placed(local).invert()?;
                let headroom = space.headroom();
                let gain = bitmap.gain.as_ref().filter(|_| headroom > 1.0);
                let lit = gain.and_then(|g| g.applied(bitmap, headroom, *filter));
                let bitmap = lit.as_ref().unwrap_or(bitmap);
                Prepared::Image(Box::new(PreparedImage::new(
                    bitmap, *tile, *filter, &to_image, space, color,
                )?))
            }
            Shader::Compose { dst, src, mode, local } => {
                let outer = local.concat(outer);
                let part = |s: &Shader| s.prepare_part(m, &outer, space, color);
                let both = (part(dst)?, part(src)?);
                Prepared::Compose(Box::new(both), *mode)
            }
            Shader::Runtime(e, local) => {
                let mut program = e.prepare(&placed(local).invert()?, space, color)?;
                match program.take_picture() {
                    Some(picture) => Prepared::Image(Box::new(picture)),
                    None => Prepared::Runtime(Box::new(program)),
                }
            }
            Shader::Filtered(s, f) => {
                Prepared::Filtered(Box::new(s.prepare_part(m, outer, space, color)?), f.clone(), *space)
            }
            Shader::Pixels(s, width) => {
                Prepared::Pixels(Box::new(AsPixels::new(s.prepare_part(m, outer, space, color)?, *width)))
            }
        })
    }
}

/// A shader that knows the way from the pixels of the target to its own space.
#[derive(Debug)]
pub(crate) enum Prepared {
    Color([f32; 4]),
    Gradient(Box<PreparedGradient>),
    Image(Box<PreparedImage>),
    Compose(Box<(Prepared, Prepared)>, BlendMode),
    Runtime(Box<PreparedEffect>),
    Filtered(Box<Prepared>, Arc<ColorFilter>, ColorSpace),
    Pixels(Box<AsPixels>),
}

impl Prepared {
    /// The colour of a shader that has only one.
    pub(crate) fn constant(&self) -> Option<[f32; 4]> {
        match self {
            Prepared::Color(c) => Some(*c),
            Prepared::Gradient(g) => g.constant(),
            Prepared::Image(i) => i.constant(),
            _ => None,
        }
    }

    /// The caller is a program, which looks at any place and not only at the centres of target pixels.
    pub(crate) fn read_anywhere(&mut self) {
        match self {
            Prepared::Image(i) => i.read_anywhere(),
            Prepared::Compose(both, _) => {
                both.0.read_anywhere();
                both.1.read_anywhere();
            }
            Prepared::Filtered(s, ..) => s.read_anywhere(),
            Prepared::Pixels(s) => s.read_anywhere(),
            // A program has done this for its own children.
            Prepared::Color(_) | Prepared::Gradient(_) | Prepared::Runtime(_) => {}
        }
    }

    /// Premultiplied colours at `n` positions.
    pub fn eval(&self, at: &Coords, n: usize, out: &mut Quad) {
        match self {
            Prepared::Color(c) => *out = Quad::splat(*c),
            Prepared::Gradient(g) => g.eval(at, n, out),
            Prepared::Image(i) => i.eval(at, n, out),
            Prepared::Compose(both, mode) => {
                let mut dst = Quad::default();
                both.0.eval(at, n, &mut dst);
                both.1.eval(at, n, out);
                blend(*mode, out, &dst, n);
            }
            Prepared::Runtime(e) => e.eval(at, n, out),
            Prepared::Filtered(s, f, space) => {
                s.eval(at, n, out);
                f.apply(out, n, space);
            }
            Prepared::Pixels(s) => s.eval(at, n, out),
        }
    }

    /// Whether [`bytes`](Self::bytes) is worth a question.
    pub fn has_bytes(&self) -> bool {
        match self {
            Prepared::Image(_) => true,
            Prepared::Runtime(e) => e.is_samples(),
            Prepared::Pixels(s) => s.has_bytes(),
            _ => false,
        }
    }

    /// Fills a row with the colours as bytes, which is faster than one block after the other. False when it needs those.
    pub fn bytes(&self, x: i32, y: i32, out: &mut [Px]) -> bool {
        match self {
            Prepared::Image(i) => i.bytes(x, y, out),
            Prepared::Runtime(e) => e.bytes(x, y, out),
            Prepared::Pixels(s) => s.bytes(x, y, out),
            _ => false,
        }
    }

    /// Colours of the pixels that start at `x`, `y`.
    pub fn row(&self, x: i32, y: i32, n: usize, out: &mut Quad) {
        if let Prepared::Color(c) = self {
            *out = Quad::splat(*c);
            return;
        }
        let mut at = Coords::default();
        at.pixels(x, y);
        self.eval(&at, n, out);
    }
}

/// Positions of a block of pixels.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Coords {
    pub x: Lanes,
    pub y: Lanes,
}

impl Coords {
    /// The centres of the pixels from `x` on.
    pub fn pixels(&mut self, x: i32, y: i32) {
        for (i, v) in self.x.0.iter_mut().enumerate() {
            *v = (x + i as i32) as f32 + 0.5;
        }
        self.y.0 = [y as f32 + 0.5; N];
    }

    /// The first pixel when these are the centres of a whole block of neighbours.
    pub fn pixel(&self) -> Option<(i32, i32)> {
        const NEAR: f32 = 1e-3;
        let (x, y) = (self.x.0[0] - 0.5, self.y.0[0] - 0.5);
        let (column, row) = (x.round(), y.round());
        let exact = (x - column).abs() < NEAR && (y - row).abs() < NEAR && image::is_row(&self.x, &self.y);
        exact.then_some((column as i32, row as i32))
    }

    pub fn mapped(&self, m: &Matrix) -> Coords {
        let mut out = Coords::default();
        if m.is_affine() {
            affine(&m.0, self, &mut out);
        } else {
            perspective(&m.0, self, &mut out);
        }
        out
    }

    pub fn point(&self, i: usize) -> Point {
        pt(self.x.0[i], self.y.0[i])
    }
}

kernels! {
    fn affine(m: &[f32; 9], from: &Coords, to: &mut Coords) {
        for i in 0..N {
            let (x, y) = (from.x.0[i], from.y.0[i]);
            to.x.0[i] = m[0] * x + m[1] * y + m[2];
            to.y.0[i] = m[3] * x + m[4] * y + m[5];
        }
    }

    fn perspective(m: &[f32; 9], from: &Coords, to: &mut Coords) {
        for i in 0..N {
            let (x, y) = (from.x.0[i], from.y.0[i]);
            let k = 1.0 / (m[6] * x + m[7] * y + m[8]);
            to.x.0[i] = (m[0] * x + m[1] * y + m[2]) * k;
            to.y.0[i] = (m[3] * x + m[4] * y + m[5]) * k;
        }
    }
}
