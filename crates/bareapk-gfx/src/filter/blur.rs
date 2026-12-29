//! Blur with the shape of a normal distribution.

use crate::raster::Pool;
use crate::raster::simd::kernels;

/// Rows of numbers with `C` channels each.
#[derive(Clone, Debug, Default)]
pub(crate) struct Plane<const C: usize> {
    pub width: usize,
    pub height: usize,
    pub data: Vec<[f32; C]>,
}

impl<const C: usize> Plane<C> {
    pub fn new(width: usize, height: usize) -> Plane<C> {
        Plane { width, height, data: vec![[0.0; C]; width * height] }
    }

    pub fn row(&self, y: usize) -> &[[f32; C]] {
        &self.data[y * self.width..][..self.width]
    }

    fn transposed(&self, pool: &Pool) -> Plane<C> {
        let mut out = Plane::new(self.height, self.width);
        // Blocks keep both sides in the cache.
        const B: usize = 16;
        each_part(pool, &mut out.data, self.height * B, |i, part| {
            for (k, row) in part.chunks_exact_mut(self.height).enumerate() {
                let x = i * B + k;
                for (y, v) in row.iter_mut().enumerate() {
                    *v = self.data[y * self.width + x];
                }
            }
        });
        out
    }
}

/// Calls `f` with each part of `len` elements, on several threads when there is enough to do.
pub(crate) fn each_part<T: Send>(
    pool: &Pool,
    data: &mut [T],
    len: usize,
    f: impl Fn(usize, &mut [T]) + Sync,
) {
    if len == 0 {
        return;
    }
    if data.len() < 1 << 14 || pool.width() == 1 {
        data.chunks_mut(len).enumerate().for_each(|(i, p)| f(i, p));
        return;
    }
    let parts: Vec<parking_lot::Mutex<&mut [T]>> =
        data.chunks_mut(len).map(parking_lot::Mutex::new).collect();
    pool.run(parts.len(), &|i| f(i, &mut parts[i].lock()));
}

/// How far a blur reaches in whole pixels.
pub(crate) fn reach(sigma: f32) -> usize {
    if sigma > 0.0 { (sigma * 3.0).ceil() as usize } else { 0 }
}

/// Above this the picture is made smaller first. The result is the same to the eye.
const LARGE: f32 = 6.0;

/// Blurs a plane in place. What lies outside counts as zero, so the caller leaves room around.
pub(crate) fn blur<const C: usize>(p: &mut Plane<C>, sigma_x: f32, sigma_y: f32, pool: &Pool) {
    if p.data.is_empty() {
        return;
    }
    if sigma_x > 0.0 {
        blur_rows(p, sigma_x, pool);
    }
    if sigma_y > 0.0 {
        let mut t = p.transposed(pool);
        blur_rows(&mut t, sigma_y, pool);
        *p = t.transposed(pool);
    }
}

fn blur_rows<const C: usize>(p: &mut Plane<C>, sigma: f32, pool: &Pool) {
    let width = p.width;
    let rows = 8;
    if sigma < 2.0 {
        let n = reach(sigma);
        let mut kernel: Vec<f32> =
            (0..=n).map(|i| (-((i * i) as f32) / (2.0 * sigma * sigma)).exp()).collect();
        let sum = kernel[0] + 2.0 * kernel[1..].iter().sum::<f32>();
        kernel.iter_mut().for_each(|k| *k /= sum);
        each_part(pool, &mut p.data, width * rows, |_, part| {
            let mut wide = vec![[0.0f32; C]; width + 2 * n];
            for row in part.chunks_exact_mut(width) {
                wide[n..n + width].copy_from_slice(row);
                weigh(&wide, row, &kernel);
            }
        });
        return;
    }
    // Three passes with a box whose ends count partly give the same spread.
    let variance = sigma * sigma / 3.0;
    let r = (0.5 * (12.0 * variance + 1.0).sqrt() - 0.5).floor();
    let part =
        (2.0 * r + 1.0) * (r * (r + 1.0) - 3.0 * variance) / (6.0 * (variance - (r + 1.0) * (r + 1.0)));
    let k = 1.0 / (2.0 * part + 2.0 * r + 1.0);
    let (r, inner, outer) = (r as usize, k, k * part);
    each_part(pool, &mut p.data, width * rows, |_, part| {
        let pad = r + 1;
        let mut wide = vec![[0.0f32; C]; width + 2 * pad];
        for row in part.chunks_exact_mut(width) {
            for _ in 0..3 {
                wide[pad..pad + width].copy_from_slice(row);
                boxed(&wide, row, r, inner, outer);
            }
        }
    });
}

#[inline(always)]
fn boxed<const C: usize>(wide: &[[f32; C]], out: &mut [[f32; C]], r: usize, inner: f32, outer: f32) {
    let (pad, width) = (r + 1, out.len());
    let mut sum = [0.0f64; C];
    for v in &wide[pad - r..pad + r + 1] {
        for c in 0..C {
            sum[c] += v[c] as f64;
        }
    }
    for (x, o) in out.iter_mut().enumerate() {
        let at = x + pad;
        for c in 0..C {
            let ends = wide[at - pad][c] + wide[at + pad][c];
            // Differences of large sums can fall a little below zero.
            o[c] = (sum[c] as f32 * inner + ends * outer).max(0.0);
        }
        if x + 1 < width {
            for c in 0..C {
                sum[c] += wide[at + r + 1][c] as f64 - wide[at - r][c] as f64;
            }
        }
    }
}

fn weigh<const C: usize>(wide: &[[f32; C]], out: &mut [[f32; C]], kernel: &[f32]) {
    weigh_flat(wide.as_flattened(), out.as_flattened_mut(), kernel, C);
}

kernels! {
    fn weigh_flat(wide: &[f32], out: &mut [f32], kernel: &[f32], channels: usize) {
        let n = kernel.len() - 1;
        let mid = &wide[n * channels..][..out.len()];
        for (o, v) in out.iter_mut().zip(mid) {
            *o = v * kernel[0];
        }
        for (i, k) in kernel.iter().enumerate().skip(1) {
            let a = &wide[(n - i) * channels..][..out.len()];
            let b = &wide[(n + i) * channels..][..out.len()];
            for ((o, a), b) in out.iter_mut().zip(a).zip(b) {
                *o += (a + b) * k;
            }
        }
    }
}

/// By which power of two each side can be made smaller before a blur.
pub(crate) fn shrink_factor(sigma: f32) -> usize {
    let mut f = 1;
    while sigma / f as f32 > LARGE && f < 64 {
        f *= 2;
    }
    f
}

/// Averages blocks of pixels. The size is rounded up, missing pixels count as zero.
pub(crate) fn shrink<const C: usize>(p: &Plane<C>, fx: usize, fy: usize, pool: &Pool) -> Plane<C> {
    if fx == 1 && fy == 1 {
        return p.clone();
    }
    let mut out = Plane::new(p.width.div_ceil(fx), p.height.div_ceil(fy));
    let width = out.width;
    let k = 1.0 / (fx * fy) as f32;
    each_part(pool, &mut out.data, width.max(1), |y, row| {
        for sy in y * fy..((y + 1) * fy).min(p.height) {
            for (o, block) in row.iter_mut().zip(p.row(sy).chunks(fx)) {
                for v in block {
                    for c in 0..C {
                        o[c] += v[c] * k;
                    }
                }
            }
        }
    });
    out
}

/// Reads a small plane between its pixels: the inverse of [`shrink`] for a smooth picture.
pub(crate) fn sample<const C: usize>(p: &Plane<C>, x: f32, y: f32) -> [f32; C] {
    let (u, v) = (x - 0.5, y - 0.5);
    let (x0, y0) = (u.floor(), v.floor());
    let (fx, fy) = (u - x0, v - y0);
    let get = |x: f32, y: f32| {
        if x < 0.0 || y < 0.0 || x as usize >= p.width || y as usize >= p.height {
            [0.0; C]
        } else {
            p.data[y as usize * p.width + x as usize]
        }
    };
    let (a, b, c, d) = (get(x0, y0), get(x0 + 1.0, y0), get(x0, y0 + 1.0), get(x0 + 1.0, y0 + 1.0));
    std::array::from_fn(|i| {
        let top = a[i] + (b[i] - a[i]) * fx;
        let bottom = c[i] + (d[i] - c[i]) * fx;
        top + (bottom - top) * fy
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_point_spreads_like_a_normal_distribution() {
        let pool = Pool::new(2);
        for sigma in [0.8f32, 1.7, 2.0, 3.3, 7.0, 20.0] {
            let n = reach(sigma) * 2 + 5;
            let mut p: Plane<1> = Plane::new(n, n);
            let mid = n / 2;
            p.data[mid * n + mid] = [1.0];
            blur(&mut p, sigma, sigma, &pool);
            let sum: f32 = p.data.iter().map(|v| v[0]).sum();
            assert!((sum - 1.0).abs() < 0.02, "sigma {sigma}: sum {sum}");
            let var: f32 = (0..n)
                .map(|x| {
                    let col: f32 = (0..n).map(|y| p.data[y * n + x][0]).sum();
                    col * (x as f32 - mid as f32).powi(2)
                })
                .sum();
            assert!((var.sqrt() - sigma).abs() < 0.05 * sigma, "sigma {sigma}: {}", var.sqrt());
        }
    }

    #[test]
    fn shrinking_keeps_the_mean() {
        let pool = Pool::new(0);
        let mut p: Plane<4> = Plane::new(16, 8);
        p.data.iter_mut().enumerate().for_each(|(i, v)| *v = [i as f32, 1.0, 0.0, 2.0]);
        let s = shrink(&p, 4, 2, &pool);
        assert_eq!((s.width, s.height), (4, 4));
        let mean = |p: &Plane<4>| p.data.iter().map(|v| v[0]).sum::<f32>() / p.data.len() as f32;
        assert!((mean(&p) - mean(&s)).abs() < 1e-3);
        assert_eq!(sample(&s, 2.0, 2.0)[1], 1.0);
    }
}
