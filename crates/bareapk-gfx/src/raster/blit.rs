//! Loops over 8888 pixels in memory.

use super::simd::kernels;

/// A premultiplied pixel: red, green, blue, alpha.
pub type Px = [u8; 4];

/// `a * b / 255`, rounded.
#[inline(always)]
pub fn mul255(a: u32, b: u32) -> u32 {
    let t = a * b + 128;
    (t + (t >> 8)) >> 8
}

#[inline(always)]
fn div255(v: u16) -> u16 {
    let t = v + 128;
    (t + (t >> 8)) >> 8
}

#[inline(always)]
fn over(s: Px, d: Px) -> Px {
    let k = 255 - s[3] as u16;
    let mut out = [0; 4];
    for i in 0..4 {
        out[i] = (s[i] as u16 + div255(d[i] as u16 * k)).min(255) as u8;
    }
    out
}

#[inline(always)]
fn scaled(s: Px, k: u8) -> Px {
    let mut out = [0; 4];
    for i in 0..4 {
        out[i] = div255(s[i] as u16 * k as u16) as u8;
    }
    out
}

/// `s` with the weight `k`, `d` with the rest.
#[inline(always)]
fn mix(s: Px, d: Px, k: u8) -> Px {
    let mut out = [0; 4];
    let j = 255 - k as u16;
    for i in 0..4 {
        out[i] = div255(s[i] as u16 * k as u16 + d[i] as u16 * j) as u8;
    }
    out
}

/// Blocks that the compiler turns into vector code as a whole.
const BLOCK: usize = 8;

kernels! {
    /// Source over with one colour.
    pub fn over_color(dst: &mut [Px], c: Px) {
        let k = 255 - c[3] as u16;
        let c = [c[0] as u16, c[1] as u16, c[2] as u16, c[3] as u16];
        for d in dst.iter_mut() {
            for i in 0..4 {
                d[i] = (c[i] + div255(d[i] as u16 * k)).min(255) as u8;
            }
        }
    }

    /// Source over with one colour, scaled by a mask.
    pub fn over_color_mask(dst: &mut [Px], c: Px, mask: &[u8]) {
        for (d, m) in dst.iter_mut().zip(mask) {
            *d = over(scaled(c, *m), *d);
        }
    }

    /// An opaque colour with a mask as weight.
    pub fn mix_color_mask(dst: &mut [Px], c: Px, mask: &[u8]) {
        for (d, m) in dst.iter_mut().zip(mask) {
            *d = mix(c, *d, *m);
        }
    }

    /// One colour in place of what was there.
    pub fn fill_row(dst: &mut [Px], c: Px) {
        dst.fill(c);
    }

    pub fn over_row(dst: &mut [Px], src: &[Px]) {
        let (d, dr) = dst.as_chunks_mut::<BLOCK>();
        let (s, sr) = src.as_chunks::<BLOCK>();
        for (d, s) in d.iter_mut().zip(s) {
            for i in 0..BLOCK {
                d[i] = over(s[i], d[i]);
            }
        }
        for (d, s) in dr.iter_mut().zip(sr) {
            *d = over(*s, *d);
        }
    }

    pub fn over_row_mask(dst: &mut [Px], src: &[Px], mask: &[u8]) {
        for ((d, s), m) in dst.iter_mut().zip(src).zip(mask) {
            *d = over(scaled(*s, *m), *d);
        }
    }

    pub fn over_row_alpha(dst: &mut [Px], src: &[Px], k: u8) {
        for (d, s) in dst.iter_mut().zip(src) {
            *d = over(scaled(*s, k), *d);
        }
    }

    pub fn mix_row_mask(dst: &mut [Px], src: &[Px], mask: &[u8]) {
        for ((d, s), m) in dst.iter_mut().zip(src).zip(mask) {
            *d = mix(*s, *d, *m);
        }
    }

    pub fn mix_row_alpha(dst: &mut [Px], src: &[Px], k: u8) {
        for (d, s) in dst.iter_mut().zip(src) {
            *d = mix(*s, *d, k);
        }
    }

    /// Multiplies every pixel by one factor.
    pub fn scale_row(row: &mut [Px], k: u8) {
        for p in row {
            *p = scaled(*p, k);
        }
    }

    /// Multiplies a mask by another one.
    pub fn scale_mask(mask: &mut [u8], by: &[u8]) {
        for (m, k) in mask.iter_mut().zip(by) {
            *m = div255(*m as u16 * *k as u16) as u8;
        }
    }

    pub fn scale_mask_by(mask: &mut [u8], k: u8) {
        for m in mask {
            *m = div255(*m as u16 * k as u16) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn division_is_exact() {
        for a in 0..=255u32 {
            for b in 0..=255u32 {
                let exact = ((a * b) as f64 / 255.0).round() as u32;
                assert_eq!(mul255(a, b), exact);
                assert_eq!(div255((a * b) as u16) as u32, exact);
            }
        }
    }

    #[test]
    fn white_on_white_stays_white() {
        for m in 0..=255u8 {
            let mut d = [[255u8; 4]; 3];
            over_color_mask(&mut d, [255; 4], &[m; 3]);
            assert_eq!(d, [[255; 4]; 3]);
            mix_color_mask(&mut d, [255; 4], &[m; 3]);
            assert_eq!(d, [[255; 4]; 3]);
            over_color(&mut d, [m; 4]);
            assert_eq!(d, [[255; 4]; 3]);
        }
    }

    #[test]
    fn rows_agree_with_single_pixels() {
        let px = |i: usize| {
            let a = (i * 37 % 256) as u32;
            [(i * 91 % 256) as u32, (i * 13 % 256) as u32, (i * 201 % 256) as u32, 255]
                .map(|c| mul255(c, a) as u8)
        };
        let src: Vec<Px> = (0..100).map(px).collect();
        let back: Vec<Px> = (0..100).map(|i| px(i + 57)).collect();
        let mask: Vec<u8> = (0..100).map(|i| (i * 53 % 256) as u8).collect();
        for n in [1, 7, 8, 9, 31, 100] {
            let mut a = back.clone();
            over_row(&mut a[..n], &src[..n]);
            let mut b = back.clone();
            over_row_mask(&mut b[..n], &src[..n], &mask[..n]);
            for i in 0..n {
                assert_eq!(a[i], over(src[i], back[i]));
                assert_eq!(b[i], over(scaled(src[i], mask[i]), back[i]));
            }
            assert_eq!(a[n..], back[n..]);
        }
    }
}
