//! Pixels at any places of a bitmap, for shaders that scale or turn it.

use super::PreparedImage;
use crate::bitmap::AlphaType;
use crate::raster::format::PixelFormat;
use crate::raster::lanes::{Lanes, N, Quad};
use crate::raster::simd::{kernels, to_int};
use crate::shader::{Coords, Filter, TileMode};

/// The neighbours of each place of a block: the columns to the left and to the right, the first pixels of the rows above and
/// below, and how near the place is to those that come second.
struct Cells {
    left: [i32; N],
    right: [i32; N],
    top: [i32; N],
    bottom: [i32; N],
    x: Lanes,
    y: Lanes,
}

/// What a kernel must know of a bitmap.
#[derive(Clone, Copy)]
struct Size {
    last_column: i32,
    last_row: i32,
    /// Pixels from one row to the next.
    stride: i32,
    /// Neighbours to each side: none without a filter.
    reach: i32,
}

impl PreparedImage {
    /// Reads a block of pixels at any places. False when a place needs more than the border of the bitmap around it, or when
    /// the bytes of the bitmap are neither the colours of the shader nor their alpha.
    pub(super) fn eval_places(&self, p: &Coords, n: usize, out: &mut Quad) -> bool {
        /// Blocks with less are not worth the work for all of them.
        const FEWEST: usize = 8;
        let is_mask = self.format == PixelFormat::Alpha8;
        let has_colors = self.plain && matches!(self.alpha, AlphaType::Premultiplied | AlphaType::Opaque);
        let pixel = self.format.bytes();
        let stride = self.stride / pixel;
        let fits = self.stride.is_multiple_of(pixel) && i32::try_from(stride * self.height as usize).is_ok();
        if n < FEWEST || !(is_mask || has_colors) || !fits {
            return false;
        }
        let size = Size {
            last_column: self.width - 1,
            last_row: self.height - 1,
            stride: stride as i32,
            reach: i32::from(self.filter == Filter::Linear),
        };
        let zero = Lanes([0.0; N]);
        let mut cells = Cells { left: [0; N], right: [0; N], top: [0; N], bottom: [0; N], x: zero, y: zero };
        let is_inside = find_cells(p, size, &mut cells);
        if !is_inside && self.tile != (TileMode::Clamp, TileMode::Clamp) {
            return false;
        }
        let bytes = self.pixels.bytes();
        if is_mask {
            let four = cells.four(|at| bytes.get(at).map_or(0, |alpha| u32::from(*alpha)));
            // Without a filter it does not count where in its pixel a place is.
            let (x, y) = if size.reach == 0 { (zero, zero) } else { (cells.x, cells.y) };
            mix_mask(&four, &x, &y, &self.tint, out);
            return true;
        }
        let (pixels, _) = bytes.as_chunks::<4>();
        let read = |at: usize| u32::from_le_bytes(pixels.get(at).copied().unwrap_or_default());
        if size.reach == 0 {
            unpack(&Cells::one(&cells.top, &cells.left, read), out);
        } else {
            mix(&cells.four(read), &cells.x, &cells.y, out);
        }
        if self.alpha == AlphaType::Opaque {
            out.a = Lanes([1.0; N]);
        }
        true
    }
}

impl Cells {
    /// One neighbour of each place.
    #[inline(always)]
    fn one(row: &[i32; N], column: &[i32; N], read: impl Fn(usize) -> u32) -> [u32; N] {
        std::array::from_fn(|i| read((row[i] + column[i]) as usize))
    }

    /// All neighbours: those above from left to right, and those below.
    #[inline(always)]
    fn four(&self, read: impl Fn(usize) -> u32) -> [[u32; N]; 4] {
        [
            Cells::one(&self.top, &self.left, &read),
            Cells::one(&self.top, &self.right, &read),
            Cells::one(&self.bottom, &self.left, &read),
            Cells::one(&self.bottom, &self.right, &read),
        ]
    }
}

const ONE_BYTE: f32 = 1.0 / 255.0;

#[inline(always)]
fn channel(pixel: u32, shift: u32) -> f32 {
    (pixel >> shift & 255) as i32 as f32
}

/// One channel of a pixel between its four neighbours.
#[inline(always)]
fn between(four: &[[u32; N]; 4], i: usize, shift: u32, x: &Lanes, y: &Lanes) -> f32 {
    let (a, b) = (channel(four[0][i], shift), channel(four[1][i], shift));
    let (c, d) = (channel(four[2][i], shift), channel(four[3][i], shift));
    let top = a + (b - a) * x.0[i];
    let bottom = c + (d - c) * x.0[i];
    (top + (bottom - top) * y.0[i]) * ONE_BYTE
}

kernels! {
    /// Finds the neighbours. Places outside of the bitmap have those at its border. True when there are none.
    fn find_cells(p: &Coords, size: Size, out: &mut Cells) -> bool {
        let half = size.reach as f32 * 0.5;
        let mut outside = 0u32;
        for i in 0..N {
            let (u, v) = (p.x.0[i] - half, p.y.0[i] - half);
            let (x, y) = (u.floor(), v.floor());
            out.x.0[i] = u - x;
            out.y.0[i] = v - y;
            let (x, y) = (to_int(x), to_int(y));
            let (right, bottom) = (x + size.reach, y + size.reach);
            outside |= u32::from(x < 0) | u32::from(y < 0);
            outside |= u32::from(right > size.last_column) | u32::from(bottom > size.last_row);
            out.left[i] = x.max(0).min(size.last_column);
            out.right[i] = right.max(0).min(size.last_column);
            out.top[i] = y.max(0).min(size.last_row) * size.stride;
            out.bottom[i] = bottom.max(0).min(size.last_row) * size.stride;
        }
        outside == 0
    }

    fn unpack(from: &[u32; N], out: &mut Quad) {
        for (shift, to) in [(0, &mut out.r), (8, &mut out.g), (16, &mut out.b), (24, &mut out.a)] {
            for i in 0..N {
                to.0[i] = channel(from[i], shift) * ONE_BYTE;
            }
        }
    }

    /// Each pixel from its four neighbours.
    fn mix(four: &[[u32; N]; 4], x: &Lanes, y: &Lanes, out: &mut Quad) {
        for (shift, to) in [(0, &mut out.r), (8, &mut out.g), (16, &mut out.b), (24, &mut out.a)] {
            for i in 0..N {
                to.0[i] = between(four, i, shift, x, y);
            }
        }
    }

    /// The same for a bitmap that has only alpha, with the colour that it gets.
    fn mix_mask(four: &[[u32; N]; 4], x: &Lanes, y: &Lanes, tint: &[f32; 4], out: &mut Quad) {
        let mut alpha = Lanes([0.0; N]);
        for i in 0..N {
            alpha.0[i] = between(four, i, 0, x, y);
        }
        for (to, tint) in [&mut out.r, &mut out.g, &mut out.b, &mut out.a].into_iter().zip(tint) {
            for i in 0..N {
                to.0[i] = alpha.0[i] * tint;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::ramp;
    use super::*;
    use crate::bitmap::{Bitmap, ImageInfo};
    use crate::color::{Color, ColorSpace};
    use crate::geom::Matrix;

    #[test]
    fn places_are_like_single_pixels() {
        let mask: Vec<u8> = (0..16).map(|i| i * 17).collect();
        let mask = Bitmap::from_bytes(ImageInfo::rgba(4, 4).with_format(PixelFormat::Alpha8), &mask).unwrap();
        for b in [ramp(), mask] {
            // All places with a border that goes on, and those inside with the other two.
            assert_eq!(compare(&b), 2 * 4 + 2 * 2);
        }
    }

    /// Compares blocks with their single pixels. Gives the number of blocks that were read at once.
    fn compare(b: &Bitmap) -> usize {
        let mut hits = 0;
        for tile in [TileMode::Clamp, TileMode::Repeat, TileMode::Decal] {
            for filter in [Filter::Nearest, Filter::Linear] {
                let (tile, tint) = ((tile, tile), Color::new(0.2, 1.0, 0.0, 0.7));
                let to_image = Matrix::IDENTITY;
                let image = PreparedImage::new(b, tile, filter, &to_image, &ColorSpace::SRGB, tint);
                let mut image = image.unwrap();
                image.read_anywhere();
                // The last one stays inside, the first one does not, and one is no number at all.
                for (from, step) in [(-3.3, 0.21), (900.0, -40.7), (f32::NAN, 0.0), (0.6, 0.04)] {
                    let mut at = Coords::default();
                    for i in 0..N {
                        (at.x.0[i], at.y.0[i]) = (from + step * i as f32, from + step * (N - i) as f32);
                    }
                    let mut all = Quad::default();
                    if !image.eval_places(&at, N, &mut all) {
                        continue;
                    }
                    hits += 1;
                    for i in 0..N {
                        let mut one = Quad::default();
                        let place = Coords { x: Lanes([at.x.0[i]; N]), y: Lanes([at.y.0[i]; N]) };
                        image.eval(&place, 1, &mut one);
                        let near = |(a, b): (f32, f32)| (a - b).abs() < 1e-5 || a.is_nan() && b.is_nan();
                        let same = all.get(i).into_iter().zip(one.get(0)).all(near);
                        assert!(same, "{tile:?} {filter:?} {from} {i}: {:?} {:?}", all.get(i), one.get(0));
                    }
                }
            }
        }
        hits
    }
}
