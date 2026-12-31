//! Blocks of pixels with one array for each channel, which is the form that loops over floats like best.

use super::simd::{kernels, larger, smaller};

/// Pixels in one block.
pub const N: usize = 64;

/// One number for each pixel of a block.
#[derive(Clone, Copy, Debug)]
#[repr(align(32))]
pub struct Lanes(pub [f32; N]);

impl Default for Lanes {
    fn default() -> Self {
        Lanes([0.0; N])
    }
}

/// The four channels of a block. Alpha is premultiplied unless a function says something else.
#[derive(Clone, Copy, Debug, Default)]
pub struct Quad {
    pub r: Lanes,
    pub g: Lanes,
    pub b: Lanes,
    pub a: Lanes,
}

impl Quad {
    pub fn splat(c: [f32; 4]) -> Quad {
        Quad { r: Lanes([c[0]; N]), g: Lanes([c[1]; N]), b: Lanes([c[2]; N]), a: Lanes([c[3]; N]) }
    }

    #[inline(always)]
    pub fn get(&self, i: usize) -> [f32; 4] {
        [self.r.0[i], self.g.0[i], self.b.0[i], self.a.0[i]]
    }

    #[inline(always)]
    pub fn set(&mut self, i: usize, c: [f32; 4]) {
        self.r.0[i] = c[0];
        self.g.0[i] = c[1];
        self.b.0[i] = c[2];
        self.a.0[i] = c[3];
    }

    pub fn unpremultiply(&mut self, n: usize) {
        unpremultiply(self, n);
    }

    pub fn premultiply(&mut self, n: usize) {
        premultiply(self, n);
    }

    pub fn clamp01(&mut self, n: usize) {
        clamp01(self, n);
    }

    pub fn scale(&mut self, k: f32, n: usize) {
        scale(self, k, n);
    }
}

kernels! {
    fn unpremultiply(q: &mut Quad, _n: usize) {
        for i in 0..N {
            let a = q.a.0[i];
            let k = if a != 0.0 { 1.0 / a } else { 0.0 };
            q.r.0[i] *= k;
            q.g.0[i] *= k;
            q.b.0[i] *= k;
        }
    }

    fn premultiply(q: &mut Quad, _n: usize) {
        for i in 0..N {
            let a = q.a.0[i];
            q.r.0[i] *= a;
            q.g.0[i] *= a;
            q.b.0[i] *= a;
        }
    }

    fn clamp01(q: &mut Quad, _n: usize) {
        for ch in [&mut q.r, &mut q.g, &mut q.b, &mut q.a] {
            for v in &mut ch.0 {
                *v = smaller(larger(*v, 0.0), 1.0);
            }
        }
    }

    fn scale(q: &mut Quad, k: f32, _n: usize) {
        for ch in [&mut q.r, &mut q.g, &mut q.b, &mut q.a] {
            for v in &mut ch.0 {
                *v *= k;
            }
        }
    }
}
