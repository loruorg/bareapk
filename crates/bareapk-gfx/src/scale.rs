//! The picture of a screen in the size of a window, as sharp as its pixels allow.
//!
//! A pixel of the window is a weighted mean of the pixels around its place. The weights are those of a cubic curve that goes a
//! little below zero, which keeps the edges of letters and thin lines clear. A smaller picture takes the mean over as many pixels
//! as one of its own covers, so that nothing gets lost between them.

use std::ops::Range;

use crate::raster::simd::kernels;

/// One, as a weight.
const ONE: i32 = 1 << 14;
/// Bits after the point of the sums between both directions.
const FINE: u32 = 6;
/// The curve ends here, in pixels of the larger picture of the two.
const REACH: f64 = 2.0;
const CHANNELS: usize = 4;

/// The weight of a pixel at a distance from the middle.
fn cubic(x: f64) -> f64 {
    let x = x.abs();
    if x < 1.0 {
        (1.5 * x - 2.5) * x * x + 1.0
    } else if x < 2.0 {
        ((-0.5 * x + 2.5) * x - 4.0) * x + 2.0
    } else {
        0.0
    }
}

/// The source pixels of each target pixel along one direction: all have the same number of them.
struct Axis {
    count: usize,
    first: Vec<usize>,
    /// `count` weights for each target pixel. They add up to [`ONE`].
    weights: Vec<i16>,
}

impl Axis {
    fn new(from: u32, to: u32) -> Self {
        let ratio = f64::from(from) / f64::from(to);
        let width = ratio.max(1.0);
        let (reach, size) = (REACH * width, from as usize);
        let count = ((2.0 * reach).ceil() as usize).min(size);
        let (mut first, mut weights) = (Vec::with_capacity(to as usize), Vec::new());
        for n in 0..to {
            let middle = (f64::from(n) + 0.5) * ratio;
            let start = (middle - reach - 0.5).floor() as i64 + 1;
            let inside = start.clamp(0, (size - count) as i64);
            let mut raw = vec![0.0; count];
            // The pixels at the edges stand for those outside.
            for pixel in start..start + (2.0 * reach).ceil() as i64 {
                let at = (pixel - inside).clamp(0, count as i64 - 1) as usize;
                raw[at] += cubic((pixel as f64 + 0.5 - middle) / width);
            }
            let sum: f64 = raw.iter().sum();
            let mut own: Vec<i32> = raw.iter().map(|w| (w / sum * f64::from(ONE)).round() as i32).collect();
            // What rounding leaves goes to the largest one.
            let (rest, largest) =
                (ONE - own.iter().sum::<i32>(), (0..count).max_by_key(|i| own[*i]).unwrap_or(0));
            own[largest] += rest;
            weights.extend(own.iter().map(|w| *w as i16));
            first.push(inside as usize);
        }
        Self { count, first, weights }
    }

    fn at(&self, n: usize) -> (usize, &[i16]) {
        (self.first[n], &self.weights[n * self.count..][..self.count])
    }
}

/// Turns pictures of one size into pictures of another one, row by row.
pub struct Scaler {
    from: (u32, u32),
    to: (u32, u32),
    across: Axis,
    down: Axis,
    /// Sums of the source rows of one target row.
    sums: Vec<i32>,
    row: Vec<i16>,
}

impl Scaler {
    /// Both sizes have at least one pixel.
    pub fn new(from: (u32, u32), to: (u32, u32)) -> Self {
        let (across, down) = (Axis::new(from.0, to.0), Axis::new(from.1, to.1));
        Self { from, to, across, down, sums: Vec::new(), row: Vec::new() }
    }

    pub fn is_for(&self, from: (u32, u32), to: (u32, u32)) -> bool {
        (self.from, self.to) == (from, to)
    }

    /// Source pixels on each side of a place that count for the target pixel there, across and down.
    pub fn reach(from: (u32, u32), to: (u32, u32)) -> (f64, f64) {
        let along = |from: u32, to: u32| REACH * (f64::from(from) / f64::from(to.max(1))).max(1.0);
        (along(from.0, to.0), along(from.1, to.1))
    }

    /// Writes some columns of a target row as `0x00RRGGBB`. The picture has red, green, blue and alpha for each pixel, and `stride`
    /// bytes from one row to the next.
    pub fn row(&mut self, pixels: &[u8], stride: usize, y: u32, columns: Range<u32>, out: &mut [u32]) {
        let columns = columns.start as usize..columns.end as usize;
        if columns.is_empty() {
            return;
        }
        let start = self.across.first[columns.start];
        let end = self.across.first[columns.end - 1] + self.across.count;
        let length = (end - start) * CHANNELS;
        self.sums.clear();
        self.sums.resize(length, 0);
        let (first, weights) = self.down.at(y as usize);
        for (n, weight) in weights.iter().enumerate().filter(|(_, w)| **w != 0) {
            let from = (first + n) * stride + start * CHANNELS;
            add_row(&mut self.sums, &pixels[from..from + length], *weight);
        }
        self.row.resize(length, 0);
        round_row(&mut self.row, &self.sums);
        let count = self.across.count;
        let weights = &self.across.weights[columns.start * count..columns.end * count];
        mix_columns(out, &self.row, &self.across.first[columns], start, weights, count);
    }
}

kernels! {
    fn add_row(sums: &mut [i32], row: &[u8], weight: i16) {
        for (sum, value) in sums.iter_mut().zip(row) {
            *sum += i32::from(*value) * i32::from(weight);
        }
    }

    fn round_row(row: &mut [i16], sums: &[i32]) {
        const DOWN: u32 = ONE.ilog2() - FINE;
        for (to, sum) in row.iter_mut().zip(sums) {
            *to = ((*sum + (1 << (DOWN - 1))) >> DOWN) as i16;
        }
    }

    fn mix_columns(out: &mut [u32], row: &[i16], first: &[usize], start: usize, weights: &[i16], count: usize) {
        const DOWN: u32 = ONE.ilog2() + FINE;
        for ((to, first), weights) in out.iter_mut().zip(first).zip(weights.chunks_exact(count)) {
            let from = row[(first - start) * CHANNELS..][..count * CHANNELS].as_chunks::<CHANNELS>().0;
            let mut sum = [1i32 << (DOWN - 1); CHANNELS];
            for (pixel, weight) in from.iter().zip(weights) {
                for c in 0..CHANNELS {
                    sum[c] += i32::from(pixel[c]) * i32::from(*weight);
                }
            }
            let [r, g, b, _] = sum.map(|s| (s >> DOWN).clamp(0, 255) as u32);
            *to = r << 16 | g << 8 | b;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw(pixels: &[u8], from: (u32, u32), to: (u32, u32)) -> Vec<u32> {
        let mut scaler = Scaler::new(from, to);
        let mut out = vec![0; (to.0 * to.1) as usize];
        for (y, row) in out.chunks_mut(to.0 as usize).enumerate() {
            scaler.row(pixels, from.0 as usize * 4, y as u32, 0..to.0, row);
        }
        out
    }

    fn grays(values: &[u8]) -> Vec<u8> {
        values.iter().flat_map(|v| [*v, *v, *v, 255]).collect()
    }

    #[test]
    fn one_colour_stays_one_colour() {
        let pixels = [200, 100, 50, 255].repeat(7 * 9);
        for to in [(1, 1), (3, 4), (7, 10), (20, 31), (6, 40)] {
            let out = draw(&pixels, (7, 9), to);
            assert!(out.iter().all(|p| *p == 0xc8_6432), "{to:?}: {out:x?}");
        }
    }

    #[test]
    fn a_picture_of_the_same_size_stays_as_it_is() {
        let values: Vec<u8> = (0..60).map(|n| (n * 37) as u8).collect();
        let out = draw(&grays(&values), (10, 6), (10, 6));
        let want: Vec<u32> = values.iter().map(|v| u32::from(*v) * 0x01_0101).collect();
        assert_eq!(out, want);
    }

    #[test]
    fn an_edge_stays_clear() {
        // Black and white meet in the middle of 90 pixels, which become 30.
        let row: Vec<u8> = (0..90).map(|x| if x < 45 { 0 } else { 255 }).collect();
        let out = draw(&grays(&row.repeat(9)), (90, 9), (30, 3));
        let values: Vec<u32> = out[30..60].iter().map(|p| p & 255).collect();
        assert!(values[..14].iter().all(|v| *v < 24), "{values:?}");
        assert!(values[16..].iter().all(|v| *v > 231), "{values:?}");
        // A mean of the pixels below would give the same two values. Two neighbours that are mixed give a gray.
        assert!(values[14] < 24 && values[15] > 231, "{values:?}");
    }

    #[test]
    fn thin_lines_do_not_get_lost() {
        // One line of each place, two pixels wide, in a picture that gets smaller by 2.6.
        for at in 20..40 {
            let row: Vec<u8> = (0..1080 / 10).map(|x| if x == at || x == at + 1 { 0 } else { 255 }).collect();
            let out = draw(&grays(&row.repeat(12)), (108, 12), (41, 5));
            let dark: u32 = out[41..82].iter().map(|p| 255 - (p & 255)).sum();
            // Two of 2.63 pixels are dark. Nothing below zero and above one can be shown, so the sum is a little more.
            assert!((180..=260).contains(&dark), "{at}: {dark}");
            let darkest = out[41..82].iter().map(|p| p & 255).min().unwrap();
            assert!(darkest < 160, "{at}: {darkest}");
        }
    }

    #[test]
    fn a_part_of_a_row_is_like_the_whole() {
        let pixels: Vec<u8> =
            (0..50 * 40).flat_map(|n| [(n * 37) as u8, (n * 11) as u8, n as u8, 255]).collect();
        for to in [(50, 40), (33, 27), (81, 90), (3, 2)] {
            let all = draw(&pixels, (50, 40), to);
            let mut scaler = Scaler::new((50, 40), to);
            for columns in [0..1, 1..to.0, to.0 / 2..to.0] {
                let mut part = vec![0; columns.len()];
                scaler.row(&pixels, 200, to.1 / 2, columns.clone(), &mut part);
                let begin = (to.1 / 2 * to.0 + columns.start) as usize;
                assert_eq!(part, all[begin..begin + columns.len()], "{to:?} {columns:?}");
            }
        }
    }

    #[test]
    fn both_ways_give_the_same_numbers() {
        let pixels: Vec<u8> = (0..108 * 24 * 4).map(|n| (n * 7919 % 251) as u8).collect();
        let fast = draw(&pixels, (108, 24), (41, 9));
        crate::raster::simd::force_portable(true);
        let plain = draw(&pixels, (108, 24), (41, 9));
        crate::raster::simd::force_portable(false);
        assert_eq!(fast, plain);
    }
}
