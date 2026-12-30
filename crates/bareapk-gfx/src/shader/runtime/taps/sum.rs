//! Adds up the samples of a list for blocks of pixels.

use std::ops::Range;

use super::pairs::{Pair, STEPS, add_floats, add_wholes};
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
        buffer: &'a mut [Px],
    ) -> Option<&'a [Px]> {
        let y = (y + row.y).clamp(self.limits[1].0, self.limits[1].1);
        image.pixels(x + row.x, y, self.limits[0], &mut buffer[..n + row.count])
    }

    /// The colours for a part of a block that starts at the pixel `x`, `y`.
    pub fn eval(&self, image: &PreparedImage, x: i32, y: i32, part: Range<usize>, out: &mut Quad) {
        /// Fewer pixels are faster one by one.
        const FEWEST: usize = 12;
        let x = x + part.start as i32;
        BUFFER.with_borrow_mut(|buffer| {
            if part.len() < FEWEST && self.rows.iter().any(|r| r.count > 1) {
                self.single(image, (x, y), part, buffer, out);
                return;
            }
            let mut q = Quad::default();
            let to = if part.start == 0 { &mut *out } else { &mut q };
            if self.whole.is_empty() {
                let mut sums = [0.0; N * 4];
                add_floats(&mut sums, &self.pairs(&self.weights, image, (x, y), buffer));
                spread(&sums, &self.add, to);
            } else {
                let mut sums = [0; N * 4];
                add_wholes(&mut sums, &self.pairs(&self.whole, image, (x, y), buffer));
                spread_wholes(&sums, &self.add, to);
            }
            if part.start > 0 {
                for i in part.clone() {
                    out.set(i, q.get(i - part.start));
                }
            }
        });
    }

    /// The rows of pixels for a block, with their weights. The two halves of a blur have the same weights, so both ends go
    /// together.
    fn pairs<'a, W: Weight>(
        &self,
        weights: &[W],
        image: &'a PreparedImage,
        (x, y): (i32, i32),
        buffer: &'a mut Vec<Px>,
    ) -> Vec<Pair<'a, W>> {
        let widest = self.rows.iter().map(|r| r.count).max().unwrap_or(0) + N;
        let size = self.rows.len() * widest;
        buffer.resize(buffer.len().max(size), [0; 4]);
        let mut found = Vec::with_capacity(self.weights.len());
        let mut add = |tap: (&'a [Px], usize), other: Option<(&'a [Px], usize)>| {
            let row = |t: &'a [Px]| t.first_chunk::<N>().unwrap_or(&NONE);
            let (a, v) = (row(tap.0), weights[tap.1]);
            match other.map(|t| (row(t.0), weights[t.1])) {
                Some((b, w)) if v.is_like(w) => found.push(Pair { a, b, weight: v.plus(w) }),
                Some((b, w)) => found.extend([Pair { a, b: a, weight: v }, Pair { a: b, b, weight: w }]),
                None => found.push(Pair { a, b: a, weight: v }),
            }
        };
        let mut rows = self.rows.iter().zip(buffer[..size].chunks_mut(widest)).map(|(row, buffer)| {
            // A row outside of the picture is transparent.
            (row, self.pixels(image, row, (x, y, N), buffer).unwrap_or(&[]))
        });
        if widest == N + 1 {
            // One pixel of each row.
            while let Some((row, pixels)) = rows.next() {
                add((pixels, row.first), rows.next_back().map(|(row, pixels)| (pixels, row.first)));
            }
            return found;
        }
        for (row, pixels) in rows {
            let tap = |i: usize| (pixels.get(i..).unwrap_or(&[]), row.first + i);
            let mut columns = 0..row.count;
            while let Some(first) = columns.next() {
                add(tap(first), columns.next_back().map(tap));
            }
        }
        found
    }

    /// Adds up pixel after pixel.
    fn single(
        &self,
        image: &PreparedImage,
        (x, y): (i32, i32),
        part: Range<usize>,
        buffer: &mut Vec<Px>,
        out: &mut Quad,
    ) {
        let mut sums = [[0.0f32; 4]; N];
        for row in &self.rows {
            buffer.resize(buffer.len().max(part.len() + row.count), [0; 4]);
            let Some(pixels) = self.pixels(image, row, (x, y, part.len()), buffer) else { continue };
            for (i, s) in sums[..part.len()].iter_mut().enumerate() {
                weighed(s, &pixels[i..], self.weights(row));
            }
        }
        for (i, s) in part.zip(&sums) {
            out.set(i, std::array::from_fn(|c| s[c] * (1.0 / 255.0) + self.add[c]));
        }
    }
}

static NONE: [Px; N] = [[0; 4]; N];

thread_local! {
    static BUFFER: std::cell::RefCell<Vec<Px>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Frees the buffer of the calling thread.
pub fn forget_buffers() {
    BUFFER.take();
}

trait Weight: Copy {
    /// Whether one multiplication is enough for both.
    fn is_like(self, other: Self) -> bool;
    fn plus(self, other: Self) -> Self;
}

impl Weight for f32 {
    fn is_like(self, other: f32) -> bool {
        (self - other).abs() < SAME
    }

    fn plus(self, other: f32) -> f32 {
        self + other
    }
}

impl Weight for i16 {
    /// Those of a pair can differ by the rounding of [`super::in_whole_steps`].
    fn is_like(self, other: i16) -> bool {
        self.abs_diff(other) <= 1
    }

    fn plus(self, other: i16) -> i16 {
        self.saturating_add(other)
    }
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

    fn spread_wholes(sums: &[i16; N * 4], add: &[f32; 4], out: &mut Quad) {
        let k = 1.0 / (STEPS * 255.0);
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
