//! Adds up the samples of a list for blocks of pixels.

use std::ops::Range;

use super::{SAME, TapRow, Taps};
use crate::raster::blit::Px;
use crate::raster::lanes::{N, Quad};
use crate::raster::simd::kernels;
use crate::shader::image::PreparedImage;

impl Taps {
    /// Whether the list is right for a pixel, in the space of the program.
    pub fn covers(&self, x: f32, y: f32) -> bool {
        let [rx, ry] = self.range;
        rx.0 < x && x < rx.1 && ry.0 < y && y < ry.1
    }

    /// For how many pixels from `x` on, at least one and at most `n`, the list is right.
    pub fn length(&self, x: f32, n: usize) -> usize {
        // A range without an end gives the largest number.
        ((self.range[0].1 - x).ceil() as usize).clamp(1, n.max(1))
    }

    fn weights(&self, row: &TapRow) -> &[f32] {
        &self.weights[row.first..row.first + row.count]
    }

    /// The pixels of the picture for a row of the list, for `n` pixels from `x`, `y` on.
    fn pixels<'a>(
        &self,
        image: &'a PreparedImage,
        row: &TapRow,
        (x, y, n): (i32, i32, usize),
        buffer: &'a mut Vec<Px>,
    ) -> Option<&'a [Px]> {
        let count = n + row.count;
        if buffer.len() < count {
            buffer.resize(count, [0; 4]);
        }
        let y = (y + row.y).clamp(self.limits[1].0, self.limits[1].1);
        image.pixels(x + row.x, y, self.limits[0], &mut buffer[..count])
    }

    /// The colours for a part of a block that starts at the pixel `x`, `y`.
    pub fn eval(&self, image: &PreparedImage, x: i32, y: i32, part: Range<usize>, out: &mut Quad) {
        /// Fewer pixels are faster one by one.
        const FEWEST: usize = 12;
        let x = x + part.start as i32;
        BUFFERS.with_borrow_mut(|buffers| {
            if part.len() < FEWEST && self.rows.iter().any(|r| r.count > 1) {
                self.single(image, (x, y), part, buffers, out);
                return;
            }
            let mut q = Quad::default();
            let to = if part.start == 0 { &mut *out } else { &mut q };
            if self.whole.is_empty() {
                let mut sums = Floats { sums: [0.0; N * 4], weights: &self.weights };
                self.block(image, (x, y, N), buffers, &mut sums);
                spread(&sums.sums, &self.add, to);
            } else {
                let mut sums = Wholes { sums: [0; N * 4], weights: &self.whole };
                self.block(image, (x, y, N), buffers, &mut sums);
                spread_wholes(&sums.sums, &self.add, to);
            }
            if part.start > 0 {
                for i in part.clone() {
                    out.set(i, q.get(i - part.start));
                }
            }
        });
    }

    /// Adds up `N` pixels at once.
    fn block(
        &self,
        image: &PreparedImage,
        at: (i32, i32, usize),
        [one, two]: &mut [Vec<Px>; 2],
        sums: &mut impl Adder,
    ) {
        // The two halves of a blur have the same weights, so both ends go together.
        if self.rows.iter().any(|r| r.count > 1) {
            for row in &self.rows {
                let Some(pixels) = self.pixels(image, row, at, one) else { continue };
                let (mut first, mut last) = (0, row.count);
                while first < last {
                    last -= 1;
                    let start = (&pixels[first..], row.first + first);
                    if first < last {
                        sums.both(start, (&pixels[last..], row.first + last));
                    } else {
                        sums.one(start);
                    }
                    first += 1;
                }
            }
            return;
        }
        let (mut first, mut last) = (0, self.rows.len());
        while first < last {
            last -= 1;
            let (a, b) = (&self.rows[first], &self.rows[last]);
            let above = (self.pixels(image, a, at, one).unwrap_or(&NONE), a.first);
            if first < last {
                sums.both(above, (self.pixels(image, b, at, two).unwrap_or(&NONE), b.first));
            } else {
                sums.one(above);
            }
            first += 1;
        }
    }

    /// Adds up pixel after pixel.
    fn single(
        &self,
        image: &PreparedImage,
        (x, y): (i32, i32),
        part: Range<usize>,
        [one, _]: &mut [Vec<Px>; 2],
        out: &mut Quad,
    ) {
        let mut sums = [[0.0f32; 4]; N];
        for row in &self.rows {
            let Some(pixels) = self.pixels(image, row, (x, y, part.len()), one) else { continue };
            for (i, s) in sums[..part.len()].iter_mut().enumerate() {
                weighed(s, &pixels[i..], self.weights(row));
            }
        }
        for (i, s) in part.zip(&sums) {
            out.set(i, std::array::from_fn(|c| s[c] * (1.0 / 255.0) + self.add[c]));
        }
    }
}

const NONE: [Px; N + 1] = [[0; 4]; N + 1];

thread_local! {
    static BUFFERS: std::cell::RefCell<[Vec<Px>; 2]> = const { std::cell::RefCell::new([Vec::new(), Vec::new()]) };
}

/// Frees the buffers of the calling thread.
pub fn forget_buffers() {
    BUFFERS.take();
}

/// Pixels from one place on, and the number of their weight.
type Tap<'a> = (&'a [Px], usize);

/// Adds up `N` pixels with weights.
trait Adder {
    fn one(&mut self, tap: Tap<'_>);

    /// Two taps, with one multiplication when they have the same weight.
    fn both(&mut self, a: Tap<'_>, b: Tap<'_>);
}

struct Floats<'a> {
    sums: [f32; N * 4],
    weights: &'a [f32],
}

impl Adder for Floats<'_> {
    fn one(&mut self, (a, i): Tap<'_>) {
        add_row(&mut self.sums, a, self.weights[i]);
    }

    fn both(&mut self, (a, i): Tap<'_>, (b, k): Tap<'_>) {
        let (v, w) = (self.weights[i], self.weights[k]);
        if (v - w).abs() < SAME {
            add_pair(&mut self.sums, a, b, (v + w) * 0.5);
        } else {
            add_row(&mut self.sums, a, v);
            add_row(&mut self.sums, b, w);
        }
    }
}

/// Sums in steps of 1/128 of a level of a byte.
struct Wholes<'a> {
    sums: [i16; N * 4],
    weights: &'a [i16],
}

impl Adder for Wholes<'_> {
    fn one(&mut self, (a, i): Tap<'_>) {
        add_whole_row(&mut self.sums, a, self.weights[i]);
    }

    fn both(&mut self, (a, i): Tap<'_>, (b, k): Tap<'_>) {
        let (v, w) = (self.weights[i], self.weights[k]);
        // The weights of a pair can differ by the rounding of [`super::in_whole_steps`].
        if v.abs_diff(w) <= 1 {
            add_whole_pair(&mut self.sums, a, b, v.saturating_add(w));
        } else {
            add_whole_row(&mut self.sums, a, v);
            add_whole_row(&mut self.sums, b, w);
        }
    }
}

/// The upper half of a product, rounded.
#[inline(always)]
fn high(a: i16, b: i16) -> i16 {
    ((((i32::from(a) * i32::from(b)) >> 14) + 1) >> 1) as i16
}

kernels! {
    /// One pixel from the pixels of a row.
    fn weighed(sum: &mut [f32; 4], pixels: &[Px], weights: &[f32]) {
        // Four sums at a time, so that no addition waits for the one before.
        let mut sums = [[0.0f32; 4]; 4];
        let (pixels, weights) = (&pixels[..weights.len()], weights);
        let (p4, p1) = pixels.as_chunks::<4>();
        let (w4, w1) = weights.as_chunks::<4>();
        for (p, w) in p4.iter().zip(w4) {
            for k in 0..4 {
                for c in 0..4 {
                    sums[k][c] += p[k][c] as f32 * w[k];
                }
            }
        }
        for (p, w) in p1.iter().zip(w1) {
            for c in 0..4 {
                sums[0][c] += p[c] as f32 * w;
            }
        }
        for c in 0..4 {
            sum[c] += sums[0][c] + sums[1][c] + sums[2][c] + sums[3][c];
        }
    }

    fn add_row(sums: &mut [f32; N * 4], row: &[Px], weight: f32) {
        let row = row[..N].as_flattened();
        for i in 0..N * 4 {
            sums[i] += row[i] as f32 * weight;
        }
    }

    fn add_pair(sums: &mut [f32; N * 4], a: &[Px], b: &[Px], weight: f32) {
        let (a, b) = (a[..N].as_flattened(), b[..N].as_flattened());
        for i in 0..N * 4 {
            sums[i] += (a[i] as u16 + b[i] as u16) as f32 * weight;
        }
    }

    fn add_whole_row(sums: &mut [i16; N * 4], row: &[Px], weight: i16) {
        let row = row[..N].as_flattened();
        for i in 0..N * 4 {
            sums[i] = sums[i].saturating_add(high((row[i] as i16) << 7, weight));
        }
    }

    /// `weight` is that of both together.
    fn add_whole_pair(sums: &mut [i16; N * 4], a: &[Px], b: &[Px], weight: i16) {
        let (a, b) = (a[..N].as_flattened(), b[..N].as_flattened());
        for i in 0..N * 4 {
            sums[i] = sums[i].saturating_add(high((a[i] as i16 + b[i] as i16) << 6, weight));
        }
    }

    fn spread_wholes(sums: &[i16; N * 4], add: &[f32; 4], out: &mut Quad) {
        let k = 1.0 / (128.0 * 255.0);
        for i in 0..N {
            out.r.0[i] = f32::from(sums[i * 4]) * k + add[0];
            out.g.0[i] = f32::from(sums[i * 4 + 1]) * k + add[1];
            out.b.0[i] = f32::from(sums[i * 4 + 2]) * k + add[2];
            out.a.0[i] = f32::from(sums[i * 4 + 3]) * k + add[3];
        }
    }

    /// One array for each channel, from bytes to numbers up to one.
    fn spread(sums: &[f32; N * 4], add: &[f32; 4], out: &mut Quad) {
        let k = 1.0 / 255.0;
        for i in 0..N {
            out.r.0[i] = sums[i * 4] * k + add[0];
            out.g.0[i] = sums[i * 4 + 1] * k + add[1];
            out.b.0[i] = sums[i * 4 + 2] * k + add[2];
            out.a.0[i] = sums[i * 4 + 3] * k + add[3];
        }
    }
}
