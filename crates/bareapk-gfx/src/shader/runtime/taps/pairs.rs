//! Sums of rows of pixels with weights, for one block of pixels.

use crate::raster::blit::Px;
use crate::raster::lanes::N;
use crate::raster::simd::kernels;

/// Two rows whose average counts with a weight. A single one is there twice.
#[derive(Clone, Copy)]
pub struct Pair<'a, W> {
    pub a: &'a [Px; N],
    pub b: &'a [Px; N],
    pub weight: W,
}

/// Steps of a level of a byte in the sums of [`add_wholes`].
pub const STEPS: f32 = 128.0;

kernels! {
    pub fn add_floats(sums: &mut [f32; N * 4], pairs: &[Pair<'_, f32>]) {
        for p in pairs {
            let (a, b, weight) = (p.a.as_flattened(), p.b.as_flattened(), p.weight * 0.5);
            for i in 0..N * 4 {
                sums[i] += (a[i] as u16 + b[i] as u16) as f32 * weight;
            }
        }
    }

    fn plain_wholes(sums: &mut [i16; N * 4], pairs: &[Pair<'_, i16>]) {
        for p in pairs {
            let (a, b) = (p.a.as_flattened(), p.b.as_flattened());
            for i in 0..N * 4 {
                sums[i] = sums[i].saturating_add(high((a[i] as i16 + b[i] as i16) << 6, p.weight));
            }
        }
    }
}

/// The upper half of a product, rounded.
#[inline(always)]
fn high(a: i16, b: i16) -> i16 {
    ((((i32::from(a) * i32::from(b)) >> 14) + 1) >> 1) as i16
}

/// Adds pairs with weights in steps of 1/32768. The sums start at zero and count [`STEPS`].
pub fn add_wholes(sums: &mut [i16; N * 4], pairs: &[Pair<'_, i16>]) {
    #[cfg(target_arch = "x86_64")]
    if crate::raster::simd::has_avx2() {
        // SAFETY: the processor has AVX2.
        return unsafe { wide::add(sums, pairs) };
    }
    #[cfg(target_arch = "aarch64")]
    if crate::raster::simd::has_neon() {
        // SAFETY: every 64-bit Arm processor has these instructions.
        return unsafe { wide::add(sums, pairs) };
    }
    plain_wholes(sums, pairs);
}

/// The compiler does not find the instruction for [`high`] by itself. The sums of 16 pixels stay in registers for all pairs.
#[cfg(target_arch = "x86_64")]
mod wide {
    use std::arch::x86_64::{
        _mm_loadu_si128, _mm256_add_epi16, _mm256_adds_epi16, _mm256_cvtepu8_epi16, _mm256_mulhrs_epi16,
        _mm256_set1_epi16, _mm256_setzero_si256, _mm256_slli_epi16, _mm256_storeu_si256,
    };

    use super::{N, Pair};

    #[target_feature(enable = "avx2")]
    pub fn add(sums: &mut [i16; N * 4], pairs: &[Pair<'_, i16>]) {
        for (part, sums) in sums.as_chunks_mut::<64>().0.iter_mut().enumerate() {
            let mut s = [_mm256_setzero_si256(); 4];
            for p in pairs {
                let weight = _mm256_set1_epi16(p.weight);
                let a = &p.a.as_flattened().as_chunks::<64>().0[part];
                let b = &p.b.as_flattened().as_chunks::<64>().0[part];
                for k in 0..4 {
                    // SAFETY: both arrays have 64 bytes, and this reads 16 of them from `k * 16` on.
                    let (a, b) = unsafe {
                        (
                            _mm_loadu_si128(a.as_ptr().add(k * 16).cast()),
                            _mm_loadu_si128(b.as_ptr().add(k * 16).cast()),
                        )
                    };
                    let both = _mm256_add_epi16(_mm256_cvtepu8_epi16(a), _mm256_cvtepu8_epi16(b));
                    let part = _mm256_mulhrs_epi16(_mm256_slli_epi16::<6>(both), weight);
                    s[k] = _mm256_adds_epi16(s[k], part);
                }
            }
            for (k, s) in s.into_iter().enumerate() {
                // SAFETY: the array has 64 numbers, and this writes 16 of them from `k * 16` on.
                unsafe { _mm256_storeu_si256(sums.as_mut_ptr().add(k * 16).cast(), s) };
            }
        }
    }
}

#[cfg(target_arch = "aarch64")]
mod wide {
    use std::arch::aarch64::{
        vaddl_u8, vdupq_n_s16, vld1_u8, vqaddq_s16, vqrdmulhq_s16, vreinterpretq_s16_u16, vshlq_n_s16,
        vst1q_s16,
    };

    use super::{N, Pair};

    #[target_feature(enable = "neon")]
    pub fn add(sums: &mut [i16; N * 4], pairs: &[Pair<'_, i16>]) {
        for (part, sums) in sums.as_chunks_mut::<64>().0.iter_mut().enumerate() {
            let mut s = [vdupq_n_s16(0); 8];
            for p in pairs {
                let weight = vdupq_n_s16(p.weight);
                let a = &p.a.as_flattened().as_chunks::<64>().0[part];
                let b = &p.b.as_flattened().as_chunks::<64>().0[part];
                for k in 0..8 {
                    // SAFETY: both arrays have 64 bytes, and this reads 8 of them from `k * 8` on.
                    let both =
                        unsafe { vaddl_u8(vld1_u8(a.as_ptr().add(k * 8)), vld1_u8(b.as_ptr().add(k * 8))) };
                    let part = vqrdmulhq_s16(vshlq_n_s16::<6>(vreinterpretq_s16_u16(both)), weight);
                    s[k] = vqaddq_s16(s[k], part);
                }
            }
            for (k, s) in s.into_iter().enumerate() {
                // SAFETY: the array has 64 numbers, and this writes 8 of them from `k * 8` on.
                unsafe { vst1q_s16(sums.as_mut_ptr().add(k * 8), s) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_ways_give_the_same_sums() {
        let mut state = 5u32;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            state >> 16
        };
        let rows: Vec<[Px; N]> =
            (0..9).map(|_| std::array::from_fn(|_| std::array::from_fn(|_| next() as u8))).collect();
        let white = [[255u8; 4]; N];
        for weights in [&[0i16, 1, 77, 9000, 32767][..], &[32767, 32767, 32767], &[1]] {
            let mut pairs: Vec<_> = weights
                .iter()
                .enumerate()
                .map(|(i, w)| Pair { a: &rows[i], b: &rows[8 - i], weight: *w })
                .collect();
            pairs.push(Pair { a: &white, b: &white, weight: 300 });
            let (mut plain, mut fast) = ([0; N * 4], [0; N * 4]);
            plain_wholes(&mut plain, &pairs);
            add_wholes(&mut fast, &pairs);
            assert_eq!(plain, fast);
        }
        let mut one = [0; N * 4];
        add_wholes(&mut one, &[Pair { a: &white, b: &white, weight: 32767 }]);
        assert!(one.iter().all(|v| (f32::from(*v) / STEPS - 255.0).abs() < 0.02));
    }
}
