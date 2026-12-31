//! Pixel formats in memory.

use super::lanes::{N, Quad};
use super::simd::{kernels, larger, small_to_int, smaller};

/// How one pixel lies in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PixelFormat {
    Alpha8,
    Rgb565,
    Rgba4444,
    Rgba8888,
    Rgba1010102,
    RgbaF16,
}

impl PixelFormat {
    pub const fn bytes(self) -> usize {
        match self {
            PixelFormat::Alpha8 => 1,
            PixelFormat::Rgb565 | PixelFormat::Rgba4444 => 2,
            PixelFormat::Rgba8888 | PixelFormat::Rgba1010102 => 4,
            PixelFormat::RgbaF16 => 8,
        }
    }

    pub fn has_alpha(self) -> bool {
        self != PixelFormat::Rgb565
    }
}

/// Reads up to [`N`] pixels as they are in memory, scaled to 0 to 1.
pub fn load(format: PixelFormat, bytes: &[u8], n: usize, q: &mut Quad) {
    match format {
        PixelFormat::Rgba8888 => load_8888(&bytes[..n * 4], q),
        PixelFormat::Alpha8 => {
            *q = Quad::default();
            for (a, b) in q.a.0.iter_mut().zip(&bytes[..n]) {
                *a = *b as f32 * (1.0 / 255.0);
            }
        }
        PixelFormat::Rgb565 => {
            for (i, c) in bytes[..n * 2].as_chunks::<2>().0.iter().enumerate() {
                let v = u16::from_le_bytes(*c);
                let (r, g, b) = (v >> 11, (v >> 5) & 63, v & 31);
                q.set(i, [r as f32 / 31.0, g as f32 / 63.0, b as f32 / 31.0, 1.0]);
            }
        }
        PixelFormat::Rgba4444 => {
            for (i, c) in bytes[..n * 2].as_chunks::<2>().0.iter().enumerate() {
                let v = u16::from_le_bytes(*c);
                q.set(i, [12, 8, 4, 0].map(|s| ((v >> s) & 15) as f32 / 15.0));
            }
        }
        PixelFormat::Rgba1010102 => {
            for (i, c) in bytes[..n * 4].as_chunks::<4>().0.iter().enumerate() {
                let v = u32::from_le_bytes(*c);
                let f = |s: u32| ((v >> s) & 1023) as f32 / 1023.0;
                q.set(i, [f(0), f(10), f(20), (v >> 30) as f32 / 3.0]);
            }
        }
        PixelFormat::RgbaF16 => load_f16(&bytes[..n * 8], q),
    }
}

/// Reads one pixel.
#[inline(always)]
pub fn load_one(format: PixelFormat, p: &[u8]) -> [f32; 4] {
    match format {
        PixelFormat::Rgba8888 => [p[0], p[1], p[2], p[3]].map(|v| v as f32 * (1.0 / 255.0)),
        PixelFormat::Alpha8 => [0.0, 0.0, 0.0, p[0] as f32 * (1.0 / 255.0)],
        _ => load_rare(format, p),
    }
}

fn load_rare(format: PixelFormat, p: &[u8]) -> [f32; 4] {
    match format {
        PixelFormat::Rgb565 => {
            let v = u16::from_le_bytes([p[0], p[1]]);
            [(v >> 11) as f32 / 31.0, ((v >> 5) & 63) as f32 / 63.0, (v & 31) as f32 / 31.0, 1.0]
        }
        PixelFormat::RgbaF16 => [0, 2, 4, 6].map(|i| f16_to_f32(u16::from_le_bytes([p[i], p[i + 1]]))),
        _ => {
            let mut q = Quad::default();
            load(format, &p[..format.bytes()], 1, &mut q);
            q.get(0)
        }
    }
}

/// Writes up to [`N`] pixels. Values outside of what the format holds are cut off.
pub fn store(format: PixelFormat, bytes: &mut [u8], n: usize, q: &Quad) {
    let unit = |v: f32, max: f32| (v.clamp(0.0, 1.0) * max + 0.5) as u32;
    match format {
        PixelFormat::Rgba8888 => {
            let mut row = [[0u8; 4]; N];
            pack_8888(q, &mut row);
            bytes[..n * 4].copy_from_slice(row[..n].as_flattened());
        }
        PixelFormat::Alpha8 => {
            for (b, a) in bytes[..n].iter_mut().zip(&q.a.0) {
                *b = unit(*a, 255.0) as u8;
            }
        }
        PixelFormat::Rgb565 => {
            for (i, c) in bytes[..n * 2].as_chunks_mut::<2>().0.iter_mut().enumerate() {
                let [r, g, b, _] = q.get(i);
                let v = unit(r, 31.0) << 11 | unit(g, 63.0) << 5 | unit(b, 31.0);
                *c = (v as u16).to_le_bytes();
            }
        }
        PixelFormat::Rgba4444 => {
            for (i, c) in bytes[..n * 2].as_chunks_mut::<2>().0.iter_mut().enumerate() {
                let [r, g, b, a] = q.get(i).map(|v| unit(v, 15.0));
                *c = ((r << 12 | g << 8 | b << 4 | a) as u16).to_le_bytes();
            }
        }
        PixelFormat::Rgba1010102 => {
            for (i, c) in bytes[..n * 4].as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let [r, g, b, a] = q.get(i);
                let v = unit(r, 1023.0) | unit(g, 1023.0) << 10 | unit(b, 1023.0) << 20 | unit(a, 3.0) << 30;
                *c = v.to_le_bytes();
            }
        }
        PixelFormat::RgbaF16 => store_f16(&mut bytes[..n * 8], q),
    }
}

kernels! {
    fn load_8888(bytes: &[u8], q: &mut Quad) {
        const K: f32 = 1.0 / 255.0;
        for (i, p) in bytes.as_chunks::<4>().0.iter().take(N).enumerate() {
            q.r.0[i] = p[0] as f32 * K;
            q.g.0[i] = p[1] as f32 * K;
            q.b.0[i] = p[2] as f32 * K;
            q.a.0[i] = p[3] as f32 * K;
        }
    }

    fn plain_pack(q: &Quad, out: &mut [[u8; 4]; N]) {
        let mut v = [[0i32; N]; 4];
        for (v, ch) in v.iter_mut().zip([&q.r, &q.g, &q.b, &q.a]) {
            for i in 0..N {
                // `larger` first, so that a value that is not a number becomes zero.
                v[i] = small_to_int(smaller(larger(ch.0[i], 0.0), 1.0) * 255.0 + 0.5);
            }
        }
        for i in 0..N {
            let word = (v[0][i] | v[1][i] << 8 | v[2][i] << 16 | v[3][i] << 24) as u32;
            out[i] = word.to_le_bytes();
        }
    }

    fn load_f16(bytes: &[u8], q: &mut Quad) {
        for (i, p) in bytes.as_chunks::<8>().0.iter().take(N).enumerate() {
            q.r.0[i] = f16_to_f32(u16::from_le_bytes([p[0], p[1]]));
            q.g.0[i] = f16_to_f32(u16::from_le_bytes([p[2], p[3]]));
            q.b.0[i] = f16_to_f32(u16::from_le_bytes([p[4], p[5]]));
            q.a.0[i] = f16_to_f32(u16::from_le_bytes([p[6], p[7]]));
        }
    }

    fn store_f16(bytes: &mut [u8], q: &Quad) {
        for (i, p) in bytes.as_chunks_mut::<8>().0.iter_mut().take(N).enumerate() {
            let c = [q.r.0[i], q.g.0[i], q.b.0[i], q.a.0[i]].map(f32_to_f16);
            p[0..2].copy_from_slice(&c[0].to_le_bytes());
            p[2..4].copy_from_slice(&c[1].to_le_bytes());
            p[4..6].copy_from_slice(&c[2].to_le_bytes());
            p[6..8].copy_from_slice(&c[3].to_le_bytes());
        }
    }
}

/// Rounds a whole block to bytes.
pub(crate) fn pack_8888(q: &Quad, out: &mut [[u8; 4]; N]) {
    #[cfg(target_feature = "simd128")]
    if super::simd::has_simd128() {
        return wide::pack(q, out);
    }
    plain_pack(q, out);
}

/// The compiler does not find these instructions for WebAssembly by itself.
#[cfg(target_feature = "simd128")]
mod wide {
    use std::arch::wasm32::{
        f32x4_add, f32x4_mul, f32x4_pmax, f32x4_pmin, f32x4_splat, i32x4_shl, i32x4_trunc_sat_f32x4, v128,
        v128_load, v128_or, v128_store,
    };

    use super::{N, Quad};

    /// Four numbers as levels of a byte. A value that is not a number becomes zero.
    #[inline(always)]
    fn levels(numbers: &[f32; 4]) -> v128 {
        // SAFETY: the array has the size of the register.
        let v = unsafe { v128_load(numbers.as_ptr().cast()) };
        let v = f32x4_pmin(f32x4_splat(1.0), f32x4_pmax(f32x4_splat(0.0), v));
        i32x4_trunc_sat_f32x4(f32x4_add(f32x4_mul(v, f32x4_splat(255.0)), f32x4_splat(0.5)))
    }

    pub fn pack(q: &Quad, out: &mut [[u8; 4]; N]) {
        let [r, g, b, a] = [&q.r, &q.g, &q.b, &q.a].map(|lanes| lanes.0.as_chunks::<4>().0);
        for (i, out) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let low = v128_or(levels(&r[i]), i32x4_shl(levels(&g[i]), 8));
            let high = v128_or(i32x4_shl(levels(&b[i]), 16), i32x4_shl(levels(&a[i]), 24));
            // SAFETY: four pixels have the size of the register.
            unsafe { v128_store(out.as_mut_ptr().cast(), v128_or(low, high)) };
        }
    }
}

/// A half float as a float.
#[inline(always)]
pub fn f16_to_f32(h: u16) -> f32 {
    let sign = ((h & 0x8000) as u32) << 16;
    let rest = ((h & 0x7fff) as u32) << 13;
    // Scaling moves the exponent and also makes small values right.
    let v = f32::from_bits(rest) * f32::from_bits(0x7780_0000);
    let bits = if rest >= 0x0f80_0000 { rest | 0x7f80_0000 } else { v.to_bits() };
    f32::from_bits(bits | sign)
}

/// The nearest half float, ties to even.
#[inline(always)]
pub fn f32_to_f16(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let abs = bits & 0x7fff_ffff;
    if abs > 0x7f80_0000 {
        return sign | 0x7e00;
    }
    if abs >= 0x477f_f000 {
        return sign | 0x7c00;
    }
    if abs < 0x3880_0000 {
        // Below the normal range the sum with a half lines the bits up.
        let sum = f32::from_bits(abs) + 0.5;
        return sign | (sum.to_bits() - 0.5f32.to_bits()) as u16;
    }
    let rounded = abs + 0x0fff + ((abs >> 13) & 1);
    sign | ((rounded - 0x3800_0000) >> 13) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_ways_pack_the_same_bytes() {
        let rare = [f32::NAN, -1.0, -0.0, 1.0, 1.5, f32::INFINITY, f32::NEG_INFINITY, 0.5 / 255.0];
        let mut q = Quad::default();
        for i in 0..N {
            let v = i as f32 / 61.0;
            q.set(i, [v, rare[i % rare.len()], v * v - 0.2, 1.0 - v]);
        }
        let (mut plain, mut fast) = ([[1; 4]; N], [[2; 4]; N]);
        plain_pack(&q, &mut plain);
        pack_8888(&q, &mut fast);
        assert_eq!(plain, fast);
        assert_eq!((fast[0][1], fast[3][1], fast[4][1]), (0, 255, 255));
    }

    #[test]
    fn half_floats() {
        for h in 0..=u16::MAX {
            let f = f16_to_f32(h);
            if f.is_nan() {
                assert!(f32_to_f16(f) & 0x7fff > 0x7c00);
            } else {
                assert_eq!(f32_to_f16(f), h, "{h:x} {f}");
            }
        }
        assert_eq!(f16_to_f32(0x3c00), 1.0);
        assert_eq!(f16_to_f32(0x0001), 2.0f32.powi(-24));
        assert_eq!(f32_to_f16(65536.0), 0x7c00);
    }

    #[test]
    fn stored_pixels_come_back() {
        let mut q = Quad::default();
        for i in 0..N {
            let v = i as f32 / 63.0;
            q.set(i, [v, 1.0 - v, v * v, 1.0]);
        }
        for (f, error) in [
            (PixelFormat::Rgb565, 1.0 / 62.0),
            (PixelFormat::Rgba4444, 1.0 / 30.0),
            (PixelFormat::Rgba8888, 1.0 / 510.0),
            (PixelFormat::Rgba1010102, 1.0 / 2046.0),
            (PixelFormat::RgbaF16, 1e-3),
        ] {
            let mut bytes = vec![0; N * f.bytes()];
            store(f, &mut bytes, N, &q);
            let mut back = Quad::default();
            load(f, &bytes, N, &mut back);
            for i in 0..N {
                for (a, b) in q.get(i).iter().zip(back.get(i)) {
                    assert!((a - b).abs() <= error + 1e-6, "{f:?}");
                }
            }
        }
    }
}
