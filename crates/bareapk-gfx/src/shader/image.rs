//! Bitmaps as shaders.

use super::{Coords, Filter, TileMode};
use crate::bitmap::{AlphaType, Bitmap, PixelsRead};
use crate::color::{Color, ColorSpace, Xform};
use crate::geom::{Matrix, Point};
use crate::raster::blit::Px;
use crate::raster::format::{self, PixelFormat};
use crate::raster::lanes::{Lanes, N, Quad};
use crate::raster::simd::kernels;

mod places;

/// Neighbours in a row of the target that show neighbours of the bitmap, or all the same pixel.
struct Run {
    /// None is transparent.
    from: Option<usize>,
    moves: bool,
    count: i64,
}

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
    /// The filter for places between pixels. `filter` leaves it out when there are none.
    between: Filter,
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
        let image = PreparedImage {
            stride: bitmap.stride(),
            width: info.width as i32,
            height: info.height as i32,
            format: info.format,
            alpha: info.alpha,
            matrix,
            tile,
            filter,
            between: filter,
            plain: info.format == PixelFormat::Rgba8888
                && info.alpha != AlphaType::Unpremultiplied
                && xform.is_none(),
            xform,
            tint: tint.premultiplied(),
            pixels: bitmap.read(),
        };
        Some(image.placed(matrix))
    }

    /// The same pixels with another way from the target to them.
    fn placed(mut self, mut matrix: Matrix) -> PreparedImage {
        let m = &mut matrix.0;
        // A way that is whole pixels but for rounding needs no filter.
        for k in [2, 5] {
            if (m[k] - m[k].round()).abs() < 1.0 / 1024.0 {
                m[k] = m[k].round();
            }
        }
        let whole = matrix.is_translate() && matrix.0[2].fract() == 0.0 && matrix.0[5].fract() == 0.0;
        self.filter = if whole { Filter::Nearest } else { self.between };
        self.matrix = matrix;
        self
    }

    /// The picture as a target sees it that goes this way first.
    pub fn after(self, way: &Matrix) -> PreparedImage {
        let matrix = self.matrix.concat(way);
        self.placed(matrix)
    }

    /// The image is read at any place, and not only at the centres of target pixels.
    pub fn read_anywhere(&mut self) {
        self.filter = self.between;
    }

    /// The colour of a bitmap with one pixel that covers everything.
    pub fn constant(&self) -> Option<[f32; 4]> {
        let everywhere =
            self.tile.0 != TileMode::Decal && self.tile.1 != TileMode::Decal && self.xform.is_none();
        ((self.width, self.height) == (1, 1) && everywhere).then(|| self.fetch(0, 0))
    }

    /// The way to the pixels of the bitmap when it only moves them, and the filter. None for images whose bytes are not the
    /// colours that a shader gives.
    pub fn moved(&self) -> Option<(f32, f32, Filter)> {
        let premultiplied = matches!(self.alpha, AlphaType::Premultiplied | AlphaType::Opaque);
        let m = &self.matrix;
        (self.plain && premultiplied && m.is_translate()).then_some((m.0[2], m.0[5], self.filter))
    }

    /// `out.len()` pixels of a row, also outside of the bitmap. `limits` are the first and the last column that may be read;
    /// what lies beyond shows them. None when the whole row is transparent.
    pub fn pixels<'a>(&'a self, x: i32, y: i32, limits: (i32, i32), out: &'a mut [Px]) -> Option<&'a [Px]> {
        let row = self.row(index(y, self.height, self.tile.1)?);
        let n = out.len() as i32;
        let opaque = self.alpha == AlphaType::Opaque;
        let inside = x >= limits.0.max(0) && x + n - 1 <= limits.1.min(self.width - 1);
        if inside && !opaque {
            return Some(&row[x as usize..][..n as usize]);
        }
        let mut left = &mut out[..];
        let mut x = x;
        while !left.is_empty() {
            let run = self.run(x, limits);
            let count = run.count.clamp(1, left.len() as i64) as usize;
            let (part, rest) = left.split_at_mut(count);
            match run.from {
                Some(from) if run.moves => part.copy_from_slice(&row[from..from + count]),
                Some(from) => part.fill(row[from]),
                None => part.fill([0; 4]),
            }
            if opaque && run.from.is_some() {
                part.iter_mut().for_each(|p| p[3] = 255);
            }
            (left, x) = (rest, x + count as i32);
        }
        Some(out)
    }

    /// What the columns from `x` on show.
    fn run(&self, x: i32, limits: (i32, i32)) -> Run {
        let (at, width) = (i64::from(x), i64::from(self.width));
        let fixed = |x: i32, count: i64| Run { from: index(x, self.width, self.tile.0), moves: false, count };
        if x < limits.0 {
            return fixed(limits.0, i64::from(limits.0) - at);
        }
        if x > limits.1 {
            return fixed(limits.1, i64::MAX);
        }
        let most = i64::from(limits.1) - at + 1;
        let moving =
            |from: i64| Run { from: Some(from as usize), moves: true, count: most.min(width - from) };
        match self.tile.0 {
            _ if (0..width).contains(&at) => moving(at),
            TileMode::Repeat => moving(at.rem_euclid(width)),
            TileMode::Mirror => fixed(x, 1),
            TileMode::Clamp | TileMode::Decal => fixed(x, if at < 0 { most.min(-at) } else { most }),
        }
    }

    /// Reads neighbours of one row, which needs one set of weights for all pixels. False for places that lie otherwise.
    fn eval_row(&self, p: &Coords, n: usize, out: &mut Quad) -> bool {
        let premultiplied = matches!(self.alpha, AlphaType::Premultiplied | AlphaType::Opaque);
        if n < 8 || !self.plain || !premultiplied || !is_row(&p.x, &p.y) {
            return false;
        }
        let (u, v) = match self.filter {
            Filter::Nearest => (p.x.0[0], p.y.0[0]),
            Filter::Linear => (p.x.0[0] - 0.5, p.y.0[0] - 0.5),
        };
        if !(u.abs() < 1e6 && v.abs() < 1e6) {
            return false;
        }
        let (x, y) = (floor(u), floor(v));
        let (fx, fy) = match self.filter {
            Filter::Nearest => (0.0, 0.0),
            Filter::Linear => (u - x as f32, v - y as f32),
        };
        let all = (i32::MIN, i32::MAX);
        let (mut top, mut bottom) = ([[0; 4]; N + 1], [[0; 4]; N + 1]);
        const NONE: [Px; N + 1] = [[0; 4]; N + 1];
        let top = self.pixels(x, y, all, &mut top).unwrap_or(&NONE);
        let bottom = if fy > 0.0 { self.pixels(x, y + 1, all, &mut bottom).unwrap_or(&NONE) } else { top };
        let k = 1.0 / 255.0;
        let weights = [(1.0 - fx) * (1.0 - fy) * k, fx * (1.0 - fy) * k, (1.0 - fx) * fy * k, fx * fy * k];
        four_of_row(top, bottom, &weights, out);
        true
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
        if self.eval_row(&p, n, out) || self.eval_places(&p, n, out) {
            return;
        }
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

    /// Fills a row with bytes. False when that needs floats, for example for another colour space.
    pub fn bytes(&self, x: i32, y: i32, out: &mut [Px]) -> bool {
        if !self.plain || !self.matrix.is_affine() || out.is_empty() {
            return false;
        }
        let m = &self.matrix.0;
        let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
        // Fixed point with 16 bits after the point is exact enough for the widest target.
        let u = (px * m[0] as f64 + py * m[1] as f64 + m[2] as f64) * ONE;
        let v = (px * m[3] as f64 + py * m[4] as f64 + m[5] as f64) * ONE;
        if !(u.abs() < 1e14 && v.abs() < 1e14) {
            return false;
        }
        let line = Line {
            u: u.floor() as i64,
            v: v.floor() as i64,
            du: (m[0] as f64 * ONE) as i64,
            dv: (m[3] as f64 * ONE) as i64,
        };
        match self.filter {
            Filter::Nearest => self.nearest(line, out),
            Filter::Linear if line.dv == 0 => self.linear_level(line, out),
            Filter::Linear => self.linear(line, out),
        }
        if self.alpha == AlphaType::Opaque && self.tile.0 != TileMode::Decal && self.tile.1 != TileMode::Decal
        {
            for p in out {
                p[3] = 255;
            }
        }
        true
    }

    fn pixel(&self, x: i64, y: i64) -> Px {
        match (index(x as i32, self.width, self.tile.0), index(y as i32, self.height, self.tile.1)) {
            (Some(x), Some(y)) => self.row(y)[x],
            _ => [0; 4],
        }
    }

    fn nearest(&self, l: Line, out: &mut [Px]) {
        if l.dv != 0 {
            for (i, p) in out.iter_mut().enumerate() {
                let i = i as i64;
                *p = self.pixel((l.u + l.du * i) >> 16, (l.v + l.dv * i) >> 16);
            }
            return;
        }
        let Some(row) = index((l.v >> 16) as i32, self.height, self.tile.1) else {
            out.fill([0; 4]);
            return;
        };
        let row = self.row(row);
        let mut u = l.u;
        for p in out.iter_mut() {
            *p = index((u >> 16) as i32, self.width, self.tile.0).map_or([0; 4], |i| row[i]);
            u += l.du;
        }
    }

    /// The rows above and below a line that stays between them.
    fn linear_level(&self, l: Line, out: &mut [Px]) {
        let v = l.v - HALF;
        let (vy, fy) = ((v >> 16) as i32, (v >> 8) as u32 & 255);
        let empty: &[Px] = &[];
        let line = |y: i32| index(y, self.height, self.tile.1).map_or(empty, |y| self.row(y));
        let (top, bottom) = (line(vy), line(vy + 1));
        let u = l.u - HALF;
        let slow = |out: &mut [Px], mut u: i64| {
            let get = |row: &[Px], x: i32| {
                index(x, self.width, self.tile.0).and_then(|x| row.get(x)).copied().unwrap_or([0; 4])
            };
            for p in out.iter_mut() {
                let i = (u >> 16) as i32;
                let four = [get(top, i), get(top, i + 1), get(bottom, i), get(bottom, i + 1)];
                *p = mix4(four, (u >> 8) as u32 & 255, fy);
                u += l.du;
            }
        };
        // The pixels whose neighbours are all in the bitmap: from where the position gets positive to where it
        // reaches the last column.
        let len = out.len() as i64;
        let limit = (self.width as i64 - 1) << 16;
        let (from, to) = if l.du > 0 {
            let steps = |v: i64| (v + l.du - 1).div_euclid(l.du).clamp(0, len);
            (steps(-u), steps(limit - u))
        } else {
            (0, 0)
        };
        let span = (l.du * (to - from - 1).max(0)) >> 16;
        if from >= to || top.is_empty() || bottom.is_empty() || span > (to - from) * 2 {
            return slow(out, u);
        }
        let (head, rest) = out.split_at_mut(from as usize);
        let (middle, tail) = rest.split_at_mut((to - from) as usize);
        slow(head, u);
        slow(tail, u + l.du * to);
        // Both rows are mixed once for all pixels, which then need only their neighbours.
        let u = u + l.du * from;
        let (first, end) = ((u >> 16) as usize, ((u + l.du * (to - from - 1)) >> 16) as usize + 2);
        ROW.with_borrow_mut(|mid| {
            mid.resize((end - first).max(mid.len()), [0; 4]);
            let mid = &mut mid[..end - first];
            mix_rows(mid, &top[first..end], &bottom[first..end], fy as u16);
            between(middle, mid, u - ((first as i64) << 16), l.du);
        });
    }

    fn linear(&self, l: Line, out: &mut [Px]) {
        let (mut u, mut v) = (l.u - HALF, l.v - HALF);
        let (pixels, _) = self.pixels.bytes().as_chunks::<4>();
        let stride = self.stride / 4;
        for p in out.iter_mut() {
            let (x, y) = (u >> 16, v >> 16);
            let (fx, fy) = ((u >> 8) as u32 & 255, (v >> 8) as u32 & 255);
            let inside = x >= 0 && y >= 0 && x + 1 < self.width as i64 && y + 1 < self.height as i64;
            let four = if inside {
                let at = y as usize * stride + x as usize;
                [pixels[at], pixels[at + 1], pixels[at + stride], pixels[at + stride + 1]]
            } else {
                [self.pixel(x, y), self.pixel(x + 1, y), self.pixel(x, y + 1), self.pixel(x + 1, y + 1)]
            };
            *p = mix4(four, fx, fy);
            u += l.du;
            v += l.dv;
        }
    }
}

/// One in fixed point, and the distance from the corner of a pixel to its centre.
const ONE: f64 = 65536.0;
const HALF: i64 = 32768;

/// Positions in a bitmap for a row of the target, in fixed point.
#[derive(Clone, Copy)]
struct Line {
    u: i64,
    v: i64,
    du: i64,
    dv: i64,
}

thread_local! {
    static ROW: std::cell::RefCell<Vec<Px>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Frees the buffer of the calling thread.
pub(crate) fn forget_buffers() {
    ROW.take();
}

kernels! {
    /// Whether the places lie in one row, each a pixel after the one before.
    pub(crate) fn is_row(x: &Lanes, y: &Lanes) -> bool {
        const NEAR: f32 = 1.0 / 512.0;
        let mut away = 0u32;
        for i in 0..N {
            let far = (x.0[i] - x.0[0] - i as f32).abs() > NEAR;
            away |= u32::from(far) | u32::from(y.0[i] != y.0[0]);
        }
        away == 0
    }

    /// Each pixel from its four neighbours, all with the same weights.
    fn four_of_row(top: &[Px], bottom: &[Px], w: &[f32; 4], out: &mut Quad) {
        let (top, bottom) = (&top[..N + 1], &bottom[..N + 1]);
        let mut all = [[0.0f32; 4]; N];
        for i in 0..N {
            for c in 0..4 {
                all[i][c] = top[i][c] as f32 * w[0]
                    + top[i + 1][c] as f32 * w[1]
                    + bottom[i][c] as f32 * w[2]
                    + bottom[i + 1][c] as f32 * w[3];
            }
        }
        for i in 0..N {
            out.r.0[i] = all[i][0];
            out.g.0[i] = all[i][1];
            out.b.0[i] = all[i][2];
            out.a.0[i] = all[i][3];
        }
    }

    /// Mixes two rows with one weight of eight bits.
    fn mix_rows(out: &mut [Px], a: &[Px], b: &[Px], k: u16) {
        for ((o, a), b) in out.iter_mut().zip(a).zip(b) {
            for c in 0..4 {
                o[c] = ((a[c] as u16 * (256 - k) + b[c] as u16 * k + 128) >> 8) as u8;
            }
        }
    }

    /// Reads a row between its pixels.
    fn between(out: &mut [Px], row: &[Px], u: i64, du: i64) {
        let mut u = u;
        for o in out.iter_mut() {
            let i = (u >> 16) as usize;
            let k = (u >> 8) as u16 & 255;
            let (a, b) = (row[i], row[i + 1]);
            for c in 0..4 {
                o[c] = ((a[c] as u16 * (256 - k) + b[c] as u16 * k + 128) >> 8) as u8;
            }
            u += du;
        }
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

    pub(super) fn ramp() -> Bitmap {
        let bytes: Vec<u8> = (0..16).flat_map(|i| [(i * 16) as u8, (i % 4 * 80) as u8, 7, 255]).collect();
        Bitmap::from_bytes(ImageInfo::rgba(4, 4), &bytes).unwrap()
    }

    pub(super) fn image(b: &Bitmap, m: Matrix, tile: TileMode, filter: Filter) -> PreparedImage {
        let inv = m.invert().unwrap();
        PreparedImage::new(b, (tile, tile), filter, &inv, &ColorSpace::SRGB, Color::BLACK).unwrap()
    }

    #[test]
    fn a_row_is_like_its_pixels() {
        let b = ramp();
        for tile in [TileMode::Clamp, TileMode::Repeat, TileMode::Mirror, TileMode::Decal] {
            for filter in [Filter::Nearest, Filter::Linear] {
                let mut image = image(&b, Matrix::translate(1.0, 0.0), tile, filter);
                image.read_anywhere();
                for (x, y) in [(-9.5, 1.5), (0.25, 0.0), (-30.0, 3.9), (2.5, 9.0), (0.0, -0.5)] {
                    let mut at = Coords { y: Lanes([y; N]), ..Coords::default() };
                    at.x.0.iter_mut().enumerate().for_each(|(i, v)| *v = x + i as f32);
                    let mut row = Quad::default();
                    assert!(image.eval_row(&at.mapped(&image.matrix), N, &mut row));
                    for i in 0..N {
                        let mut one = Quad::default();
                        let place = Coords { x: Lanes([at.x.0[i]; N]), y: at.y };
                        image.eval(&place, 1, &mut one);
                        let near = row.get(i).iter().zip(one.get(0)).all(|(a, b)| (a - b).abs() < 1e-5);
                        assert!(near, "{tile:?} {filter:?} {x},{y} {i}: {:?} {:?}", row.get(i), one.get(0));
                    }
                }
            }
        }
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
                    Matrix::rotate(33.0).post_translate(5.0, 2.0),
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
