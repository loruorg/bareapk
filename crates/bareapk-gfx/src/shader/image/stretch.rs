//! Reads a row between its pixels, for pictures that are drawn in another size.

use crate::raster::blit::Px;
use crate::raster::simd::kernels;

/// Positions have 16 bits after the point.
const POINT: u32 = 16;

kernels! {
    fn plain(out: &mut [Px], row: &[Px], u: i64, du: i64) {
        let mut u = u;
        for o in out.iter_mut() {
            let i = (u >> POINT) as usize;
            let k = (u >> 8) as u16 & 255;
            let (a, b) = (row[i], row[i + 1]);
            for c in 0..4 {
                o[c] = ((a[c] as u16 * (256 - k) + b[c] as u16 * k + 128) >> 8) as u8;
            }
            u += du;
        }
    }
}

/// Each pixel from the two around its position. The first one is at `u`, and each step is `du`. All lie in the row.
pub(super) fn between(out: &mut [Px], row: &[Px], u: i64, du: i64) {
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64", target_feature = "simd128"))]
    {
        #[cfg(target_arch = "x86_64")]
        let has = crate::raster::simd::has_avx2();
        #[cfg(target_arch = "aarch64")]
        let has = crate::raster::simd::has_neon();
        #[cfg(target_feature = "simd128")]
        let has = crate::raster::simd::has_simd128();
        let last = du.saturating_mul(out.len() as i64).saturating_add(u);
        if has && u >= 0 && du >= 0 && last <= i64::from(i32::MAX) {
            let n = out.len() / wide::BLOCK * wide::BLOCK;
            let (blocks, rest) = out.split_at_mut(n);
            // SAFETY: the processor has the instructions.
            unsafe { wide::fill(blocks, row, u as i32, du as i32) };
            return plain(rest, row, u + du * n as i64, du);
        }
    }
    plain(out, row, u, du);
}

#[cfg(target_arch = "x86_64")]
mod wide {
    use std::arch::x86_64::{
        __m128i, __m256i, _mm256_add_epi16, _mm256_add_epi32, _mm256_and_si256, _mm256_castsi128_si256,
        _mm256_castsi256_si128, _mm256_cvtepu8_epi16, _mm256_extracti128_si256, _mm256_i32gather_epi64,
        _mm256_mulhrs_epi16, _mm256_mullo_epi32, _mm256_or_si256, _mm256_packus_epi16,
        _mm256_permute4x64_epi64, _mm256_permutevar8x32_epi32, _mm256_set1_epi32, _mm256_setr_epi32,
        _mm256_slli_epi32, _mm256_srai_epi32, _mm256_srli_epi32, _mm256_storeu_si256, _mm256_sub_epi16,
    };

    use super::Px;

    /// Pixels that are made together.
    pub const BLOCK: usize = 8;

    /// Four pixels with 16 bits for each channel. `k` has the share of the second neighbour twice for each of them.
    ///
    /// # Safety
    /// Each index and the one after it lie in the row.
    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn four(row: &[Px], index: __m128i, k: __m128i) -> __m256i {
        // SAFETY: eight bytes are the two pixels that the caller promises.
        let pairs = unsafe { _mm256_i32gather_epi64::<4>(row.as_ptr().cast(), index) };
        let sorted = _mm256_permutevar8x32_epi32(pairs, _mm256_setr_epi32(0, 2, 4, 6, 1, 3, 5, 7));
        let a = _mm256_cvtepu8_epi16(_mm256_castsi256_si128(sorted));
        let b = _mm256_cvtepu8_epi16(_mm256_extracti128_si256::<1>(sorted));
        let k = _mm256_castsi128_si256(k);
        let k = _mm256_permutevar8x32_epi32(k, _mm256_setr_epi32(0, 0, 1, 1, 2, 2, 3, 3));
        _mm256_add_epi16(a, _mm256_mulhrs_epi16(_mm256_sub_epi16(b, a), k))
    }

    /// `out` has whole blocks, and the positions and those of the step after them fit in their type.
    #[target_feature(enable = "avx2")]
    pub fn fill(out: &mut [Px], row: &[Px], u: i32, du: i32) {
        let Some(steps) = out.len().checked_sub(1) else { return };
        let last = (i64::from(u) + i64::from(du) * steps as i64) >> super::POINT;
        assert!(u >= 0 && du >= 0 && last as usize + 1 < row.len(), "a position is outside of the row");
        let each = _mm256_mullo_epi32(_mm256_set1_epi32(du), _mm256_setr_epi32(0, 1, 2, 3, 4, 5, 6, 7));
        let mut at = _mm256_add_epi32(_mm256_set1_epi32(u), each);
        let step = _mm256_set1_epi32(du.wrapping_mul(BLOCK as i32));
        for block in out.as_chunks_mut::<BLOCK>().0 {
            let index = _mm256_srai_epi32::<16>(at);
            // Eight bits of the share, where `mulhrs` rounds as the portable way does.
            let k = _mm256_and_si256(_mm256_srli_epi32::<8>(at), _mm256_set1_epi32(255));
            let k = _mm256_or_si256(_mm256_slli_epi32::<7>(k), _mm256_slli_epi32::<23>(k));
            // SAFETY: the positions only grow, and the last one was checked above.
            let (low, high) = unsafe {
                (
                    four(row, _mm256_castsi256_si128(index), _mm256_castsi256_si128(k)),
                    four(row, _mm256_extracti128_si256::<1>(index), _mm256_extracti128_si256::<1>(k)),
                )
            };
            let bytes = _mm256_permute4x64_epi64::<0b11_01_10_00>(_mm256_packus_epi16(low, high));
            // SAFETY: a block has the size of the register.
            unsafe { _mm256_storeu_si256(block.as_mut_ptr().cast(), bytes) };
            at = _mm256_add_epi32(at, step);
        }
    }
}

#[cfg(target_arch = "aarch64")]
mod wide {
    use std::arch::aarch64::{
        int16x4_t, vadd_s16, vcombine_s16, vdup_n_s16, vget_high_s16, vget_low_s16, vld1_u8, vmovl_u8,
        vqmovun_s16, vqrdmulh_s16, vreinterpretq_s16_u16, vst1_u8, vsub_s16,
    };

    use super::Px;

    /// Pixels that are made together.
    pub const BLOCK: usize = 2;

    /// One pixel with 16 bits for each channel.
    ///
    /// # Safety
    /// The position and the pixel after it lie in the row.
    #[target_feature(enable = "neon")]
    #[inline]
    unsafe fn one(row: &[Px], u: i32) -> int16x4_t {
        // SAFETY: eight bytes are the two pixels that the caller promises.
        let pair = unsafe { vld1_u8(row.as_ptr().add((u >> super::POINT) as usize).cast()) };
        let pair = vreinterpretq_s16_u16(vmovl_u8(pair));
        let (a, b) = (vget_low_s16(pair), vget_high_s16(pair));
        // Eight bits of the share, where the product rounds as the portable way does.
        let k = vdup_n_s16(((u >> 8 & 255) << 7) as i16);
        vadd_s16(a, vqrdmulh_s16(vsub_s16(b, a), k))
    }

    /// `out` has whole blocks, and the positions and those of the step after them fit in their type.
    #[target_feature(enable = "neon")]
    pub fn fill(out: &mut [Px], row: &[Px], u: i32, du: i32) {
        let Some(steps) = out.len().checked_sub(1) else { return };
        let last = (i64::from(u) + i64::from(du) * steps as i64) >> super::POINT;
        assert!(u >= 0 && du >= 0 && last as usize + 1 < row.len(), "a position is outside of the row");
        let mut u = u;
        for block in out.as_chunks_mut::<BLOCK>().0 {
            // SAFETY: the positions only grow, and the last one was checked above. A block has the size of the register.
            unsafe {
                let two = vcombine_s16(one(row, u), one(row, u + du));
                vst1_u8(block.as_mut_ptr().cast(), vqmovun_s16(two));
            }
            u = u.wrapping_add(du.wrapping_mul(BLOCK as i32));
        }
    }
}

#[cfg(target_feature = "simd128")]
mod wide {
    use std::arch::wasm32::{
        i16x8, i16x8_add, i16x8_load_extend_u8x8, i16x8_q15mulr_sat, i16x8_sub, i64x2_shuffle,
        u8x16_narrow_i16x8, v128, v128_store,
    };

    use super::Px;

    /// Pixels that are made together.
    pub const BLOCK: usize = 4;

    /// Two pixels with 16 bits for each channel.
    ///
    /// # Safety
    /// The positions and the pixels after them lie in the row.
    #[inline(always)]
    unsafe fn two(row: &[Px], u: i32, v: i32) -> v128 {
        // SAFETY: eight bytes are the two pixels that the caller promises.
        let pair = |at: i32| unsafe {
            i16x8_load_extend_u8x8(row.as_ptr().add((at >> super::POINT) as usize).cast())
        };
        let (first, second) = (pair(u), pair(v));
        let (a, b) = (i64x2_shuffle::<0, 2>(first, second), i64x2_shuffle::<1, 3>(first, second));
        // Eight bits of the share, where the product rounds as the portable way does.
        let share = |at: i32| ((at >> 8 & 255) << 7) as i16;
        let (k, l) = (share(u), share(v));
        i16x8_add(a, i16x8_q15mulr_sat(i16x8_sub(b, a), i16x8(k, k, k, k, l, l, l, l)))
    }

    /// `out` has whole blocks, and the positions and those of the step after them fit in their type.
    ///
    /// # Safety
    /// None. The versions for other processors need their instructions.
    pub unsafe fn fill(out: &mut [Px], row: &[Px], u: i32, du: i32) {
        let Some(steps) = out.len().checked_sub(1) else { return };
        let last = (i64::from(u) + i64::from(du) * steps as i64) >> super::POINT;
        assert!(u >= 0 && du >= 0 && last as usize + 1 < row.len(), "a position is outside of the row");
        let mut u = u;
        for block in out.as_chunks_mut::<BLOCK>().0 {
            let at = |i: i32| u.wrapping_add(du.wrapping_mul(i));
            // SAFETY: the positions only grow, and the last one was checked above. A block has the size of the register.
            unsafe {
                let four = u8x16_narrow_i16x8(two(row, at(0), at(1)), two(row, at(2), at(3)));
                v128_store(block.as_mut_ptr().cast(), four);
            }
            u = at(BLOCK as i32);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_ways_give_the_same_pixels() {
        let mut state = 3u32;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 16) as u8
        };
        let mut row: Vec<Px> = (0..200).map(|_| [next(), next(), next(), next()]).collect();
        row[..4].copy_from_slice(&[[0; 4], [255; 4], [255; 4], [0; 4]]);
        for (u, du) in [(0, 0), (0, 1), (77, 51_771), (65_535, 65_536), (300, 90_001), (0, 255)] {
            let most = (((198 << 16) - u) / du.max(1) + 1).min(600) as usize;
            for n in [0, 1, 7, 8, 9, 31, most] {
                let (mut slow, mut fast) = (vec![[7; 4]; n], vec![[9; 4]; n]);
                plain(&mut slow, &row, u, du);
                between(&mut fast, &row, u, du);
                assert_eq!(slow, fast, "{u} {du} {n}");
            }
        }
    }
}
