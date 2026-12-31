//! Sums of rows of pixels with weights, for one block of pixels.

use crate::raster::blit::Px;
use crate::raster::lanes::N;
use crate::raster::simd::kernels;

/// Two rows whose average counts with a weight. A single one is there twice. All rows of a list have the same length.
#[derive(Clone, Copy)]
pub struct Pair<'a, W> {
    pub a: &'a [Px],
    pub b: &'a [Px],
    pub weight: W,
}

/// Steps of a level of a byte in the sums of [`add_wholes`].
pub const STEPS: f32 = 128.0;

kernels! {
    pub fn add_floats(sums: &mut [f32; N * 4], pairs: &[Pair<'_, f32>]) {
        for p in pairs {
            let (a, b, weight) = (p.a[..N].as_flattened(), p.b[..N].as_flattened(), p.weight * 0.5);
            for i in 0..N * 4 {
                sums[i] += (a[i] as u16 + b[i] as u16) as f32 * weight;
            }
        }
    }

    fn plain_wholes(sums: &mut [i16; N * 4], pairs: &[Pair<'_, i16>]) {
        for p in pairs {
            let (a, b) = (p.a[..N].as_flattened(), p.b[..N].as_flattened());
            for i in 0..N * 4 {
                sums[i] = sums[i].saturating_add(high((a[i] as i16 + b[i] as i16) << 6, p.weight));
            }
        }
    }

    fn plain_rows(to: &mut [Px], pairs: &[Pair<'_, i16>]) {
        for (i, to) in to.iter_mut().enumerate() {
            let mut sums = [0i16; 4];
            for p in pairs {
                let (a, b) = (p.a[i], p.b[i]);
                for c in 0..4 {
                    sums[c] = sums[c].saturating_add(high((a[c] as i16 + b[c] as i16) << 6, p.weight));
                }
            }
            for c in 0..4 {
                to[c] = (sums[c].saturating_add(HALF) >> SHIFT).clamp(0, 255) as u8;
            }
        }
    }
}

/// From the sums to levels of a byte.
const SHIFT: i32 = 7;
const HALF: i16 = 1 << (SHIFT - 1);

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
    #[cfg(target_feature = "simd128")]
    if crate::raster::simd::has_simd128() {
        return wide::add(sums, pairs);
    }
    plain_wholes(sums, pairs);
}

/// Fills a row with the sums of pairs that are at least as long.
pub fn fill_row(to: &mut [Px], pairs: &[Pair<'_, i16>]) {
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    {
        #[cfg(target_arch = "x86_64")]
        let is_wide = crate::raster::simd::has_avx2();
        #[cfg(target_arch = "aarch64")]
        let is_wide = crate::raster::simd::has_neon();
        if is_wide && to.len() >= wide::BLOCK {
            // SAFETY: the processor has the instructions.
            return unsafe { wide::fill(to, pairs) };
        }
    }
    #[cfg(target_feature = "simd128")]
    if crate::raster::simd::has_simd128() && to.len() >= wide::BLOCK {
        return wide::fill(to, pairs);
    }
    plain_rows(to, pairs);
}

/// The compiler does not find the instruction for [`high`] by itself. The sums of 16 pixels stay in registers for all pairs.
#[cfg(target_arch = "x86_64")]
mod wide {
    use std::arch::x86_64::{
        __m256i, _mm_loadu_si128, _mm256_add_epi16, _mm256_adds_epi16, _mm256_cvtepu8_epi16,
        _mm256_mulhrs_epi16, _mm256_packus_epi16, _mm256_permute4x64_epi64, _mm256_set1_epi16,
        _mm256_setzero_si256, _mm256_slli_epi16, _mm256_srai_epi16, _mm256_storeu_si256,
    };

    use super::{HALF, N, Pair, Px, SHIFT};

    /// Pixels that are added up together.
    pub const BLOCK: usize = 16;

    /// The sums of a block, four pixels in each register.
    ///
    /// # Safety
    /// All rows have a block from `from` on.
    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn sums(pairs: &[Pair<'_, i16>], from: usize) -> [__m256i; 4] {
        let mut s = [_mm256_setzero_si256(); 4];
        for p in pairs {
            let weight = _mm256_set1_epi16(p.weight);
            for (k, s) in s.iter_mut().enumerate() {
                let at = from + k * 4;
                // SAFETY: these are four of the pixels that the caller promises.
                let (a, b) = unsafe {
                    (
                        _mm_loadu_si128(p.a.as_ptr().add(at).cast()),
                        _mm_loadu_si128(p.b.as_ptr().add(at).cast()),
                    )
                };
                let both = _mm256_add_epi16(_mm256_cvtepu8_epi16(a), _mm256_cvtepu8_epi16(b));
                *s = _mm256_adds_epi16(*s, _mm256_mulhrs_epi16(_mm256_slli_epi16::<6>(both), weight));
            }
        }
        s
    }

    #[target_feature(enable = "avx2")]
    pub fn add(to: &mut [i16; N * 4], pairs: &[Pair<'_, i16>]) {
        assert!(pairs.iter().all(|p| p.a.len() >= N && p.b.len() >= N), "a row is too short");
        for (part, to) in to.as_chunks_mut::<{ BLOCK * 4 }>().0.iter_mut().enumerate() {
            // SAFETY: the rows are long enough, as checked above.
            let s = unsafe { sums(pairs, part * BLOCK) };
            for (to, s) in to.as_chunks_mut::<16>().0.iter_mut().zip(s) {
                // SAFETY: the array has the size of the register.
                unsafe { _mm256_storeu_si256(to.as_mut_ptr().cast(), s) };
            }
        }
    }

    /// `to` has at least one block.
    #[target_feature(enable = "avx2")]
    pub fn fill(to: &mut [Px], pairs: &[Pair<'_, i16>]) {
        let n = to.len();
        assert!(n >= BLOCK && pairs.iter().all(|p| p.a.len() >= n && p.b.len() >= n), "a row is too short");
        // The last block covers the rest, and some pixels once more.
        for from in (0..n - BLOCK).step_by(BLOCK).chain([n - BLOCK]) {
            // SAFETY: the rows are long enough, as checked above.
            let s = unsafe { sums(pairs, from) };
            let half = _mm256_set1_epi16(HALF);
            let level = |s| _mm256_srai_epi16::<SHIFT>(_mm256_adds_epi16(s, half));
            for (k, two) in s.as_chunks::<2>().0.iter().enumerate() {
                let bytes = _mm256_packus_epi16(level(two[0]), level(two[1]));
                let bytes = _mm256_permute4x64_epi64::<0b11_01_10_00>(bytes);
                // SAFETY: eight pixels from here lie in the block.
                unsafe { _mm256_storeu_si256(to.as_mut_ptr().add(from + k * 8).cast(), bytes) };
            }
        }
    }
}

#[cfg(target_arch = "aarch64")]
mod wide {
    use std::arch::aarch64::{
        int16x8_t, vaddl_u8, vdupq_n_s16, vld1_u8, vqaddq_s16, vqrdmulhq_s16, vqrshrun_n_s16,
        vreinterpretq_s16_u16, vshlq_n_s16, vst1_u8, vst1q_s16,
    };

    use super::{N, Pair, Px, SHIFT};

    /// Pixels that are added up together.
    pub const BLOCK: usize = 16;

    /// The sums of a block, two pixels in each register.
    ///
    /// # Safety
    /// All rows have a block from `from` on.
    #[target_feature(enable = "neon")]
    #[inline]
    unsafe fn sums(pairs: &[Pair<'_, i16>], from: usize) -> [int16x8_t; 8] {
        let mut s = [vdupq_n_s16(0); 8];
        for p in pairs {
            let weight = vdupq_n_s16(p.weight);
            for (k, s) in s.iter_mut().enumerate() {
                let at = from + k * 2;
                // SAFETY: these are two of the pixels that the caller promises.
                let both = unsafe {
                    vaddl_u8(vld1_u8(p.a.as_ptr().add(at).cast()), vld1_u8(p.b.as_ptr().add(at).cast()))
                };
                *s = vqaddq_s16(*s, vqrdmulhq_s16(vshlq_n_s16::<6>(vreinterpretq_s16_u16(both)), weight));
            }
        }
        s
    }

    #[target_feature(enable = "neon")]
    pub fn add(to: &mut [i16; N * 4], pairs: &[Pair<'_, i16>]) {
        assert!(pairs.iter().all(|p| p.a.len() >= N && p.b.len() >= N), "a row is too short");
        for (part, to) in to.as_chunks_mut::<{ BLOCK * 4 }>().0.iter_mut().enumerate() {
            // SAFETY: the rows are long enough, as checked above.
            let s = unsafe { sums(pairs, part * BLOCK) };
            for (to, s) in to.as_chunks_mut::<8>().0.iter_mut().zip(s) {
                // SAFETY: the array has the size of the register.
                unsafe { vst1q_s16(to.as_mut_ptr(), s) };
            }
        }
    }

    /// `to` has at least one block.
    #[target_feature(enable = "neon")]
    pub fn fill(to: &mut [Px], pairs: &[Pair<'_, i16>]) {
        let n = to.len();
        assert!(n >= BLOCK && pairs.iter().all(|p| p.a.len() >= n && p.b.len() >= n), "a row is too short");
        // The last block covers the rest, and some pixels once more.
        for from in (0..n - BLOCK).step_by(BLOCK).chain([n - BLOCK]) {
            // SAFETY: the rows are long enough, as checked above.
            let s = unsafe { sums(pairs, from) };
            for (k, s) in s.into_iter().enumerate() {
                // SAFETY: two pixels from here lie in the block.
                unsafe { vst1_u8(to.as_mut_ptr().add(from + k * 2).cast(), vqrshrun_n_s16::<SHIFT>(s)) };
            }
        }
    }
}

#[cfg(target_feature = "simd128")]
mod wide {
    use std::arch::wasm32::{
        i16x8_add, i16x8_add_sat, i16x8_load_extend_u8x8, i16x8_q15mulr_sat, i16x8_shl, i16x8_shr,
        i16x8_splat, u8x16_narrow_i16x8, v128, v128_store,
    };

    use super::{HALF, N, Pair, Px, SHIFT};

    /// Pixels that are added up together.
    pub const BLOCK: usize = 16;

    /// The sums of a block, two pixels in each register.
    ///
    /// # Safety
    /// All rows have a block from `from` on.
    #[inline(always)]
    unsafe fn sums(pairs: &[Pair<'_, i16>], from: usize) -> [v128; 8] {
        let mut s = [i16x8_splat(0); 8];
        for p in pairs {
            let weight = i16x8_splat(p.weight);
            for (k, s) in s.iter_mut().enumerate() {
                let at = from + k * 2;
                // SAFETY: these are two of the pixels that the caller promises.
                let both = unsafe {
                    i16x8_add(
                        i16x8_load_extend_u8x8(p.a.as_ptr().add(at).cast()),
                        i16x8_load_extend_u8x8(p.b.as_ptr().add(at).cast()),
                    )
                };
                *s = i16x8_add_sat(*s, i16x8_q15mulr_sat(i16x8_shl(both, 6), weight));
            }
        }
        s
    }

    pub fn add(to: &mut [i16; N * 4], pairs: &[Pair<'_, i16>]) {
        assert!(pairs.iter().all(|p| p.a.len() >= N && p.b.len() >= N), "a row is too short");
        for (part, to) in to.as_chunks_mut::<{ BLOCK * 4 }>().0.iter_mut().enumerate() {
            // SAFETY: the rows are long enough, as checked above.
            let s = unsafe { sums(pairs, part * BLOCK) };
            for (to, s) in to.as_chunks_mut::<8>().0.iter_mut().zip(s) {
                // SAFETY: the array has the size of the register.
                unsafe { v128_store(to.as_mut_ptr().cast(), s) };
            }
        }
    }

    /// `to` has at least one block.
    pub fn fill(to: &mut [Px], pairs: &[Pair<'_, i16>]) {
        let n = to.len();
        assert!(n >= BLOCK && pairs.iter().all(|p| p.a.len() >= n && p.b.len() >= n), "a row is too short");
        let level = |s| i16x8_shr(i16x8_add_sat(s, i16x8_splat(HALF)), SHIFT as u32);
        // The last block covers the rest, and some pixels once more.
        for from in (0..n - BLOCK).step_by(BLOCK).chain([n - BLOCK]) {
            // SAFETY: the rows are long enough, as checked above.
            let s = unsafe { sums(pairs, from) };
            for (k, two) in s.as_chunks::<2>().0.iter().enumerate() {
                let bytes = u8x16_narrow_i16x8(level(two[0]), level(two[1]));
                // SAFETY: four pixels from here lie in the block.
                unsafe { v128_store(to.as_mut_ptr().add(from + k * 4).cast(), bytes) };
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
            for n in [1, 15, 16, 17, 40, N] {
                let (mut plain, mut fast) = (vec![[9; 4]; n], vec![[9; 4]; n]);
                plain_rows(&mut plain, &pairs);
                fill_row(&mut fast, &pairs);
                assert_eq!(plain, fast, "{n}");
            }
        }
        let mut one = [0; N * 4];
        add_wholes(&mut one, &[Pair { a: &white, b: &white, weight: 32767 }]);
        assert!(one.iter().all(|v| (f32::from(*v) / STEPS - 255.0).abs() < 0.02));
    }
}
