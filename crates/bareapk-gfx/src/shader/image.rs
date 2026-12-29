//! Bitmaps as shaders.

use super::{Coords, Filter, TileMode};
use crate::bitmap::{AlphaType, Bitmap, PixelsRead};
use crate::color::{Color, ColorSpace, Xform};
use crate::geom::{Matrix, Point};
use crate::raster::blit::Px;
use crate::raster::format::{self, PixelFormat};
use crate::raster::lanes::Quad;

/// A bitmap whose pixels are locked for reading, with the way to them.
pub(crate) struct PreparedImage {
    pixels: PixelsRead,
    stride: usize,
    width: i32,
    height: i32,
    format: PixelFormat,
    alpha: AlphaType,
    /// From the target to the pixels of the bitmap.
    matrix: Matrix,
    tile: (TileMode, TileMode),
    filter: Filter,
    xform: Xform,
    /// The colour of bitmaps that have only alpha, premultiplied.
    tint: [f32; 4],
    /// The bytes can be used as they are.
    plain: bool,
}

impl std::fmt::Debug for PreparedImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PreparedImage({}x{} {:?})", self.width, self.height, self.format)
    }
}

impl PreparedImage {
    pub fn new(
        bitmap: &Bitmap,
        tile: (TileMode, TileMode),
        filter: Filter,
        to_image: &Matrix,
        space: &ColorSpace,
        tint: Color,
    ) -> Option<PreparedImage> {
        let mut matrix = *to_image;
        let level;
        let mut bitmap = bitmap;
        if bitmap.mipmaps && filter == Filter::Linear {
            // The level whose pixels are nearest to those of the target.
            let step = matrix.max_scale(Point::ZERO);
            let wanted = if step > 1.0 { step.log2().round() as usize } else { 0 };
            if wanted > 0 {
                let levels = bitmap.levels();
                if let Some(b) = levels.get(wanted.min(levels.len()).wrapping_sub(1)) {
                    level = b.clone();
                    let (sx, sy) = (
                        level.width() as f32 / bitmap.width() as f32,
                        level.height() as f32 / bitmap.height() as f32,
                    );
                    matrix = Matrix::scale(sx, sy).concat(&matrix);
                    bitmap = &level;
                }
            }
        }
        let info = bitmap.info();
        if info.width == 0 || info.height == 0 {
            return None;
        }
        let xform = Xform::new(&info.space, space);
        let xform = if info.format == PixelFormat::Alpha8 { Xform::NONE } else { xform };
        let m = &mut matrix.0;
        // A way that is whole pixels but for rounding needs no filter.
        for k in [2, 5] {
            if (m[k] - m[k].round()).abs() < 1.0 / 1024.0 {
                m[k] = m[k].round();
            }
        }
        let whole = matrix.is_translate() && matrix.0[2].fract() == 0.0 && matrix.0[5].fract() == 0.0;
        Some(PreparedImage {
            stride: bitmap.stride(),
            width: info.width as i32,
            height: info.height as i32,
            format: info.format,
            alpha: info.alpha,
            matrix,
            tile,
            filter: if whole { Filter::Nearest } else { filter },
            plain: info.format == PixelFormat::Rgba8888
                && info.alpha != AlphaType::Unpremultiplied
                && xform.is_none(),
            xform,
            tint: tint.premultiplied(),
            pixels: bitmap.read(),
        })
    }

    #[inline(always)]
    fn fetch(&self, x: i32, y: i32) -> [f32; 4] {
        let (Some(x), Some(y)) = (index(x, self.width, self.tile.0), index(y, self.height, self.tile.1))
        else {
            return [0.0; 4];
        };
        let at = y * self.stride + x * self.format.bytes();
        let mut c = format::load_one(self.format, &self.pixels.bytes()[at..]);
        match self.alpha {
            _ if self.format == PixelFormat::Alpha8 => return self.tint.map(|t| t * c[3]),
            AlphaType::Opaque => c[3] = 1.0,
            AlphaType::Unpremultiplied => {
                for k in 0..3 {
                    c[k] *= c[3];
                }
            }
            AlphaType::Premultiplied => {}
        }
        c
    }

    pub fn eval(&self, at: &Coords, n: usize, out: &mut Quad) {
        let p = at.mapped(&self.matrix);
        match self.filter {
            Filter::Nearest => {
                for i in 0..n {
                    out.set(i, self.fetch(floor(p.x.0[i]), floor(p.y.0[i])));
                }
            }
            Filter::Linear => {
                for i in 0..n {
                    let (u, v) = (p.x.0[i] - 0.5, p.y.0[i] - 0.5);
                    let (x, y) = (floor(u), floor(v));
                    let (fx, fy) = (u - x as f32, v - y as f32);
                    let (a, b) = (self.fetch(x, y), self.fetch(x + 1, y));
                    let (c, d) = (self.fetch(x, y + 1), self.fetch(x + 1, y + 1));
                    out.set(
                        i,
                        std::array::from_fn(|k| {
                            let top = a[k] + (b[k] - a[k]) * fx;
                            let bottom = c[k] + (d[k] - c[k]) * fx;
                            top + (bottom - top) * fy
                        }),
                    );
                }
            }
        }
        self.xform.premultiplied(out, n);
    }

    fn row(&self, y: usize) -> &[Px] {
        self.pixels.bytes()[y * self.stride..][..self.width as usize * 4].as_chunks().0
    }

    /// The pixels of the bitmap themselves, when they lie exactly on those of the target.
    pub fn direct(&self, x: i32, y: i32, n: usize) -> Option<&[Px]> {
        if !self.plain || self.alpha != AlphaType::Premultiplied && self.alpha != AlphaType::Opaque {
            return None;
        }
        let m = &self.matrix;
        if !m.is_translate() || self.filter != Filter::Nearest {
            return None;
        }
        let (sx, sy) = (x + floor(m.0[2] + 0.5), y + floor(m.0[5] + 0.5));
        if sx < 0 || sy < 0 || sy >= self.height || sx as i64 + n as i64 > self.width as i64 {
            return None;
        }
        Some(&self.row(sy as usize)[sx as usize..][..n])
    }

    /// Fills a row with bytes when the matrix only scales and moves. False when it does more.
    pub fn bytes(&self, x: i32, y: i32, out: &mut [Px]) -> bool {
        if !self.plain || !self.matrix.is_scale_translate() {
            return false;
        }
        let m = &self.matrix.0;
        let v = (y as f32 + 0.5) * m[4] + m[5];
        // Fixed point with 16 bits after the point is exact enough for the widest target.
        let fixed = |f: f32| (f as f64 * 65536.0) as i64;
        let step = fixed(m[0]);
        let first = ((x as f64 + 0.5) * m[0] as f64 + m[2] as f64) * 65536.0;
        if !first.is_finite() || first.abs() > 1e14 || !v.is_finite() {
            return false;
        }
        match self.filter {
            Filter::Nearest => {
                let Some(row) = index(floor(v), self.height, self.tile.1) else {
                    out.fill([0; 4]);
                    return true;
                };
                let row = self.row(row);
                let mut u = first.floor() as i64;
                for p in out.iter_mut() {
                    *p = index((u >> 16) as i32, self.width, self.tile.0).map_or([0; 4], |i| row[i]);
                    u += step;
                }
            }
            Filter::Linear => {
                let v = v - 0.5;
                let vy = floor(v);
                let fy = ((v - vy as f32) * 256.0) as u32;
                let empty: &[Px] = &[];
                let line = |y: i32| index(y, self.height, self.tile.1).map_or(empty, |y| self.row(y));
                let (top, bottom) = (line(vy), line(vy + 1));
                let mut u = first.floor() as i64 - 32768;
                let last = u + step * (out.len() as i64 - 1);
                let inside = |u: i64| u >= 0 && (u >> 16) + 1 < self.width as i64;
                if inside(u) && inside(last) && !top.is_empty() && !bottom.is_empty() {
                    for p in out.iter_mut() {
                        let i = (u >> 16) as usize;
                        let fx = (u >> 8) as u32 & 255;
                        *p = mix4([top[i], top[i + 1], bottom[i], bottom[i + 1]], fx, fy);
                        u += step;
                    }
                } else {
                    let get = |row: &[Px], x: i32| {
                        index(x, self.width, self.tile.0).and_then(|x| row.get(x)).copied().unwrap_or([0; 4])
                    };
                    for p in out.iter_mut() {
                        let i = (u >> 16) as i32;
                        let fx = (u >> 8) as u32 & 255;
                        let four = [get(top, i), get(top, i + 1), get(bottom, i), get(bottom, i + 1)];
                        *p = mix4(four, fx, fy);
                        u += step;
                    }
                }
            }
        }
        if self.alpha == AlphaType::Opaque && self.tile.0 != TileMode::Decal && self.tile.1 != TileMode::Decal
        {
            for p in out {
                p[3] = 255;
            }
        }
        true
    }
}

#[inline(always)]
fn floor(v: f32) -> i32 {
    v.floor() as i32
}

/// The pixel that a position outside of the bitmap shows.
#[inline(always)]
fn index(i: i32, size: i32, mode: TileMode) -> Option<usize> {
    if i >= 0 && i < size {
        return Some(i as usize);
    }
    Some(match mode {
        TileMode::Clamp => i.clamp(0, size - 1),
        TileMode::Repeat => i.rem_euclid(size),
        TileMode::Mirror => {
            let k = i.rem_euclid(size.saturating_mul(2));
            if k < size { k } else { 2 * size - 1 - k }
        }
        TileMode::Decal => return None,
    } as usize)
}

/// Mixes four pixels with weights of eight bits, two channels in one word.
#[inline(always)]
fn mix4(p: [Px; 4], fx: u32, fy: u32) -> Px {
    const EVEN: u64 = 0x00ff_00ff_00ff_00ff;
    // All four channels with 16 bits of room each.
    let wide = |p: Px| {
        let v = u32::from_le_bytes(p) as u64;
        let v = (v | v << 16) & 0x0000_ffff_0000_ffff;
        (v | v << 8) & EVEN
    };
    let (fx, fy) = (fx as u64, fy as u64);
    // The horizontal step keeps its eight extra bits only for the sum, so nothing overflows.
    let top = (wide(p[0]) * (256 - fx) + wide(p[1]) * fx + 0x0080_0080_0080_0080) >> 8 & EVEN;
    let bottom = (wide(p[2]) * (256 - fx) + wide(p[3]) * fx + 0x0080_0080_0080_0080) >> 8 & EVEN;
    let v = (top * (256 - fy) + bottom * fy + 0x0080_0080_0080_0080) >> 8 & EVEN;
    let v = (v | v >> 8) & 0x0000_ffff_0000_ffff;
    ((v | v >> 16) as u32).to_le_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bitmap::ImageInfo;
    use crate::shader::Prepared;

    fn ramp() -> Bitmap {
        let bytes: Vec<u8> = (0..16).flat_map(|i| [(i * 16) as u8, (i % 4 * 80) as u8, 7, 255]).collect();
        Bitmap::from_bytes(ImageInfo::rgba(4, 4), &bytes).unwrap()
    }

    fn image(b: &Bitmap, m: Matrix, tile: TileMode, filter: Filter) -> PreparedImage {
        let inv = m.invert().unwrap();
        PreparedImage::new(b, (tile, tile), filter, &inv, &ColorSpace::SRGB, Color::BLACK).unwrap()
    }

    #[test]
    fn bytes_agree_with_floats() {
        let b = ramp();
        for tile in [TileMode::Clamp, TileMode::Repeat, TileMode::Mirror, TileMode::Decal] {
            for filter in [Filter::Nearest, Filter::Linear] {
                for m in [
                    Matrix::IDENTITY,
                    Matrix::translate(3.0, 2.0),
                    Matrix::scale(2.3, 1.7).post_translate(1.3, 0.4),
                    Matrix::scale(-1.5, 0.6).post_translate(9.0, 0.0),
                ] {
                    for y in 0..12 {
                        let mut row = [[0u8; 4]; 20];
                        assert!(image(&b, m, tile, filter).bytes(0, y, &mut row));
                        let mut q = Quad::default();
                        Prepared::Image(Box::new(image(&b, m, tile, filter))).row(0, y, 20, &mut q);
                        let inv = m.invert().unwrap();
                        for (i, p) in row.iter().enumerate() {
                            // On the border between two pixels both answers are right.
                            let at = inv.map_point(crate::geom::pt(i as f32 + 0.5, y as f32 + 0.5));
                            let border = |v: f32| (v - v.round()).abs() < 1e-3;
                            if filter == Filter::Nearest && (border(at.x) || border(at.y)) {
                                continue;
                            }
                            for (a, b) in p.iter().zip(q.get(i)) {
                                assert!(
                                    (*a as f32 - b * 255.0).abs() < 2.1,
                                    "{tile:?} {filter:?} {m:?} {i} {y}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn whole_pixels_are_used_as_they_are() {
        let b = ramp();
        let i = image(&b, Matrix::translate(2.0, 1.0), TileMode::Clamp, Filter::Linear);
        assert_eq!(i.direct(2, 1, 4).unwrap()[1], [16, 80, 7, 255]);
        assert!(i.direct(1, 1, 4).is_none());
        assert!(i.direct(2, 5, 4).is_none());
    }

    #[test]
    fn mixing_is_exact_at_the_ends() {
        let p = [[255, 0, 10, 255], [0, 255, 20, 255], [255; 4], [0; 4]];
        assert_eq!(mix4(p, 0, 0), p[0]);
        assert_eq!(mix4([p[2]; 4], 77, 200), p[2]);
        assert_eq!(mix4(p, 128, 0), [128, 128, 15, 255]);
    }
}
