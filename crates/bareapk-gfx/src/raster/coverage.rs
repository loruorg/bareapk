//! From edges to coverage. Each edge adds the area to its right as differences along the row. A running sum
//! over the row then gives the exact covered part of each pixel. Only blocks that an edge touched are summed,
//! so the inside of a large shape costs nothing until it is painted.

use std::ops::Range;

use super::shape::{Edge, Shape};
use super::simd::{kernels, small_to_int, smaller};

/// How much of some pixels in a row is covered.
#[derive(Clone, Copy, Debug)]
pub enum Cov<'a> {
    Full,
    Const(u8),
    Mask(&'a [u8]),
}

impl Cov<'_> {
    /// The same for some of the pixels.
    #[inline]
    pub fn part(&self, pixels: Range<usize>) -> Cov<'_> {
        match self {
            Cov::Mask(m) => Cov::Mask(&m[pixels]),
            c => *c,
        }
    }
}

const BLOCK: usize = 16;

/// Buffers for the rows of one band. They are all zero between uses.
#[derive(Default)]
pub struct Accumulator {
    sums: Vec<f32>,
    /// One bit for each block of each row that has a difference.
    touched: Vec<u64>,
    mask: Vec<u8>,
    stride: usize,
    words: usize,
}

impl Accumulator {
    /// Calls `emit(y, x, len, coverage)` for each run with some coverage, in the rows from `top` to `bottom`.
    pub fn run(
        &mut self,
        shape: &Shape,
        top: i32,
        bottom: i32,
        mut emit: impl FnMut(i32, i32, usize, Cov<'_>),
    ) {
        let (top, bottom) = (top.max(shape.bounds.top), bottom.min(shape.bounds.bottom));
        if top >= bottom {
            return;
        }
        let width = shape.bounds.width() as usize;
        let rows = (bottom - top) as usize;
        self.prepare(width, rows);
        let left = shape.bounds.left as f32;
        let mut rows_buf = Rows {
            sums: &mut self.sums,
            touched: &mut self.touched,
            stride: self.stride,
            words: self.words,
            limit: width,
        };
        if shape.aa {
            shape.edges_in(top, bottom, |e| rows_buf.add(e, left, top, bottom));
        } else {
            shape.edges_in(top, bottom, |e| rows_buf.add_centres(e, left, top, bottom));
        }
        for row in 0..rows {
            let sums = &mut self.sums[row * self.stride..][..self.stride];
            let touched = &mut self.touched[row * self.words..][..self.words];
            let y = top + row as i32;
            let mask = &mut self.mask[..self.stride];
            sweep(sums, touched, mask, width, shape.even_odd, shape.inverse, |x, len, c| {
                emit(y, shape.bounds.left + x as i32, len, c);
            });
        }
    }

    fn prepare(&mut self, width: usize, rows: usize) {
        // Two more columns, because an edge on the right side writes behind it.
        self.stride = (width + 2).next_multiple_of(BLOCK);
        self.words = (self.stride / BLOCK).div_ceil(64);
        let need = self.stride * rows;
        if self.sums.len() < need {
            self.sums.resize(need, 0.0);
        }
        if self.touched.len() < self.words * rows {
            self.touched.resize(self.words * rows, 0);
        }
        if self.mask.len() < self.stride {
            self.mask.resize(self.stride, 0);
        }
    }
}

struct Rows<'a> {
    sums: &'a mut [f32],
    touched: &'a mut [u64],
    stride: usize,
    words: usize,
    limit: usize,
}

impl Rows<'_> {
    #[inline(always)]
    fn touch(&mut self, row: usize, first: usize, last: usize) {
        let words = &mut self.touched[row * self.words..][..self.words];
        for b in first / BLOCK..=last / BLOCK {
            words[b / 64] |= 1 << (b % 64);
        }
    }

    /// Adds the area to the right of an edge, exact for each pixel.
    #[inline]
    fn add(&mut self, e: &Edge, left: f32, top: i32, bottom: i32) {
        let slope = (e.x1 - e.x0) / (e.y1 - e.y0);
        let (low, high) = (e.x0.min(e.x1) - left, e.x0.max(e.x1) - left);
        let y0 = e.y0.max(top as f32);
        let y1 = e.y1.min(bottom as f32);
        let first = y0.floor() as i32;
        let last = (y1.ceil() as i32).min(bottom);
        let base = e.x0 - left;
        let at = |y: f32| (base + (y - e.y0) * slope).max(low).min(high);
        let mut x = at(y0);
        let mut y = y0;
        for iy in first..last {
            let next = ((iy + 1) as f32).min(y1);
            let xn = at(next);
            let d = (next - y) * e.dir;
            self.add_row((iy - top) as usize, x, xn, d);
            x = xn;
            y = next;
        }
    }

    #[inline(always)]
    fn add_row(&mut self, row: usize, xa: f32, xb: f32, d: f32) {
        let (x0, x1) = if xa < xb { (xa, xb) } else { (xb, xa) };
        let i0 = (x0 as usize).min(self.limit);
        let i1 = (x1.ceil() as usize).min(self.limit + 1);
        let base = row * self.stride;
        let f0 = x0 - i0 as f32;
        if i1 <= i0 + 1 {
            // Within one pixel the mean position gives the area.
            let mid = 0.5 * (x0 + x1) - i0 as f32;
            self.sums[base + i0] += d - d * mid;
            self.sums[base + i0 + 1] += d * mid;
            self.touch(row, i0, i0 + 1);
            return;
        }
        let s = 1.0 / (x1 - x0);
        let a0 = 0.5 * s * (1.0 - f0) * (1.0 - f0);
        let f1 = x1 - i1 as f32 + 1.0;
        let am = 0.5 * s * f1 * f1;
        let cells = &mut self.sums[base + i0..=base + i1];
        let n = i1 - i0;
        cells[0] += d * a0;
        if n == 2 {
            cells[1] += d * (1.0 - a0 - am);
        } else {
            let a1 = s * (1.5 - f0);
            cells[1] += d * (a1 - a0);
            for c in &mut cells[2..n - 1] {
                *c += d * s;
            }
            let a2 = a1 + (n - 3) as f32 * s;
            cells[n - 1] += d * (1.0 - a2 - am);
        }
        cells[n] += d * am;
        self.touch(row, i0, i1);
    }

    /// Without anti-aliasing a pixel counts when its centre is inside.
    fn add_centres(&mut self, e: &Edge, left: f32, top: i32, bottom: i32) {
        let slope = (e.x1 - e.x0) / (e.y1 - e.y0);
        let first = ((e.y0 - 0.5).ceil() as i32).max(top);
        let last = ((e.y1 - 0.5).ceil() as i32).min(bottom);
        for iy in first..last {
            let x = e.x0 + (iy as f32 + 0.5 - e.y0) * slope - left;
            let i = ((x - 0.5).ceil().max(0.0) as usize).min(self.limit);
            let row = (iy - top) as usize;
            self.sums[row * self.stride + i] += e.dir;
            self.touch(row, i, i);
        }
    }
}

/// Sums one row, reports its runs and leaves the buffers zero.
fn sweep(
    sums: &mut [f32],
    touched: &mut [u64],
    mask: &mut [u8],
    width: usize,
    even_odd: bool,
    inverse: bool,
    mut emit: impl FnMut(usize, usize, Cov<'_>),
) {
    let mut acc = 0.0f32;
    let mut x = 0;
    let blocks = sums.len() / BLOCK;
    while x < width {
        let block = next_set(touched, x / BLOCK, blocks);
        let start = (block * BLOCK).min(width);
        if start > x {
            let c = level(acc, even_odd, inverse);
            if c == 255 {
                emit(x, start - x, Cov::Full);
            } else if c > 0 {
                emit(x, start - x, Cov::Const(c));
            }
        }
        if start >= width {
            break;
        }
        let mut end = block;
        while end < blocks && touched[end / 64] >> (end % 64) & 1 == 1 {
            touched[end / 64] &= !(1 << (end % 64));
            end += 1;
        }
        let stop = end * BLOCK;
        let len = stop.min(width) - start;
        acc = sum_blocks(&mut sums[start..stop], &mut mask[..stop - start], acc, even_odd, inverse);
        let row = &mask[..len];
        // Most of the ends of a touched block are empty.
        if let Some(first) = row.iter().position(|c| *c != 0) {
            let last = row.iter().rposition(|c| *c != 0).unwrap_or(first);
            emit(start + first, last + 1 - first, Cov::Mask(&row[first..=last]));
        }
        x = stop;
    }
    // The columns behind the right side may be touched too.
    for b in width / BLOCK..blocks {
        if touched[b / 64] >> (b % 64) & 1 == 1 {
            touched[b / 64] &= !(1 << (b % 64));
            sums[b * BLOCK..(b + 1) * BLOCK].fill(0.0);
        }
    }
}

fn next_set(bits: &[u64], from: usize, limit: usize) -> usize {
    let mut word = from / 64;
    let mut cur = bits[word] & (!0 << (from % 64));
    loop {
        if cur != 0 {
            return word * 64 + cur.trailing_zeros() as usize;
        }
        word += 1;
        match bits.get(word) {
            Some(w) => cur = *w,
            None => return limit,
        }
    }
}

#[inline(always)]
fn cover(sum: f32, even_odd: bool) -> f32 {
    let a = sum.abs();
    if even_odd {
        let t = a - 2.0 * (a * 0.5).floor();
        if t > 1.0 { 2.0 - t } else { t }
    } else {
        a.min(1.0)
    }
}

/// Added before a coverage is cut to a whole number. Less than a half, so that pixels which are covered by exactly one half
/// all get the same number, whatever the last bits of the sum are.
const ROUND: f32 = 0.49;

fn level(sum: f32, even_odd: bool, inverse: bool) -> u8 {
    let c = (cover(sum, even_odd) * 255.0 + ROUND) as u8;
    if inverse { 255 - c } else { c }
}

kernels! {
    /// Replaces differences by coverage and returns the sum at the end.
    fn sum_blocks(sums: &mut [f32], mask: &mut [u8], acc: f32, even_odd: bool, inverse: bool) -> f32 {
        let mut acc = acc;
        let flip = if inverse { 255u8 } else { 0 };
        let (sums, _) = sums.as_chunks_mut::<BLOCK>();
        let (mask, _) = mask.as_chunks_mut::<BLOCK>();
        for (s, m) in sums.iter_mut().zip(mask) {
            let mut run = [0.0f32; BLOCK];
            for i in 0..BLOCK {
                acc += s[i];
                run[i] = acc;
            }
            *s = [0.0; BLOCK];
            let mut wide = [0i32; BLOCK];
            if even_odd {
                for i in 0..BLOCK {
                    wide[i] = small_to_int(cover(run[i], true) * 255.0 + ROUND);
                }
            } else {
                for i in 0..BLOCK {
                    wide[i] = small_to_int(smaller(run[i].abs(), 1.0) * 255.0 + ROUND);
                }
            }
            for i in 0..BLOCK {
                m[i] = wide[i] as u8 ^ flip;
            }
        }
        acc
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::{IRect, Matrix, Rect, pt};
    use crate::path::{Direction, FillType, Path};

    /// The coverage of each pixel, drawn in bands of the given height.
    pub fn cover_all(path: &Path, w: i32, h: i32, aa: bool, band: i32) -> Vec<u8> {
        let shape = Shape::new(path, &Matrix::IDENTITY, IRect::new(0, 0, w, h), aa);
        let mut out = vec![0u8; (w * h) as usize];
        let mut acc = Accumulator::default();
        let mut y = 0;
        while y < h {
            acc.run(&shape, y, y + band, |y, x, len, c| {
                let row = &mut out[(y * w + x) as usize..][..len];
                match c {
                    Cov::Full => row.fill(255),
                    Cov::Const(c) => row.fill(c),
                    Cov::Mask(m) => row.copy_from_slice(m),
                }
            });
            y += band;
        }
        out
    }

    #[test]
    fn a_rectangle_has_exact_edges() {
        let p = Path::from_rect(Rect::new(2.25, 1.5, 6.5, 3.0));
        let c = cover_all(&p, 10, 5, true, 5);
        let q = |v: f32| (v * 255.0 + ROUND) as u8;
        assert_eq!(c[10..20], [0, 0, q(0.375), 127, 127, 127, q(0.25), 0, 0, 0]);
        assert_eq!(c[20..30], [0, 0, q(0.75), 255, 255, 255, 127, 0, 0, 0]);
        assert!(c[30..].iter().all(|v| *v == 0));
    }

    #[test]
    fn the_sum_is_the_area() {
        let mut p = Path::new();
        p.add_circle(pt(50.3, 49.8), 40.0, Direction::Clockwise);
        let sum: f64 = cover_all(&p, 100, 100, true, 7).iter().map(|c| *c as f64 / 255.0).sum();
        let area = std::f64::consts::PI * 1600.0;
        assert!((sum - area).abs() < 2.5, "{sum} {area}");
    }

    #[test]
    fn bands_do_not_change_the_result() {
        let mut p = Path::new();
        p.move_to(pt(-30.0, 10.0)).cubic_to(pt(200.0, -80.0), pt(-60.0, 190.0), pt(140.0, 90.0));
        p.line_to(pt(20.0, 130.0)).close();
        p.add_circle(pt(60.0, 60.0), 33.0, Direction::CounterClockwise);
        for fill in [FillType::Winding, FillType::EvenOdd, FillType::InverseWinding, FillType::InverseEvenOdd]
        {
            p.fill = fill;
            for aa in [false, true] {
                let whole = cover_all(&p, 100, 100, aa, 100);
                for band in [1, 3, 16, 33] {
                    let parts = cover_all(&p, 100, 100, aa, band);
                    let worst = whole.iter().zip(&parts).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
                    assert!(worst <= 1, "{fill:?} {aa} {band}: {worst}");
                }
            }
        }
    }

    #[test]
    fn a_shape_that_leaves_the_clip_is_cut() {
        let p = Path::from_rect(Rect::new(-1e7, -50.0, 1e7, 5.5));
        let c = cover_all(&p, 40, 8, true, 8);
        assert!(c[..40 * 5].iter().all(|v| *v == 255));
        assert!(c[40 * 5..40 * 6].iter().all(|v| *v == 127));
        assert!(c[40 * 6..].iter().all(|v| *v == 0));
    }

    #[test]
    fn many_edges_use_the_index() {
        let mut p = Path::new();
        for i in 0..60 {
            p.add_circle(pt(50.0 + i as f32, 10.0 + i as f32 * 4.0), 9.0, Direction::Clockwise);
        }
        assert!(Shape::new(&p, &Matrix::IDENTITY, IRect::new(0, 0, 200, 300), true).index.is_some());
        let whole = cover_all(&p, 200, 300, true, 300);
        let parts = cover_all(&p, 200, 300, true, 20);
        assert!(whole.iter().zip(&parts).all(|(a, b)| a.abs_diff(*b) <= 1));
    }
}
