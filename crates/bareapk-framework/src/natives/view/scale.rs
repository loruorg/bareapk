//! Pictures in another size.

use crate::screen::Picture;

/// Two of the four parts of a color.
const HALF: u32 = 0x00ff_00ff;

/// Mixes two colors, two parts at a time. `part` is that of the second one, from 0 to 256.
#[inline]
fn mix(a: u32, b: u32, part: u32) -> u32 {
    let low = ((a & HALF) * (256 - part) + (b & HALF) * part) >> 8 & HALF;
    let high = ((a >> 8 & HALF) * (256 - part) + (b >> 8 & HALF) * part) & !HALF;
    low | high
}

/// For each new pixel in a line the two old ones beside it, and how much the second one counts.
fn places(to: u32, from: u32) -> Vec<(usize, usize, u32)> {
    // Positions with 16 bits behind the point, from the middle of each pixel.
    let step = (u64::from(from) << 16) / u64::from(to.max(1));
    let place = |i: u32| {
        let at = (u64::from(i) * step + step / 2).saturating_sub(1 << 15);
        let last = from.saturating_sub(1);
        let first = ((at >> 16) as u32).min(last);
        (first as usize, (first + 1).min(last) as usize, (at >> 8 & 0xff) as u32)
    };
    (0..to).map(place).collect()
}

/// A row of the old picture in the new width.
#[derive(Default)]
struct Row {
    number: Option<usize>,
    colors: Vec<u32>,
}

impl Row {
    fn make(&mut self, from: &Picture, number: usize, columns: &[(usize, usize, u32)]) {
        let stride = from.width as usize * 4;
        let old = from.pixels[number * stride..][..stride].as_chunks::<4>().0;
        let color = |n: usize| u32::from_le_bytes(old[n]);
        self.colors.clear();
        self.colors.extend(columns.iter().map(|(a, b, part)| mix(color(*a), color(*b), *part)));
        self.number = Some(number);
    }
}

/// Mixes the four nearest pixels.
pub(crate) fn scale(from: &Picture, width: u32, height: u32) -> Picture {
    let size = width as usize * 4;
    let mut pixels = vec![0; size * height as usize];
    if from.width == 0 || from.height == 0 || width == 0 {
        return Picture { width, height, pixels };
    }
    let columns = places(width, from.width);
    let (mut top, mut bottom) = (Row::default(), Row::default());
    for (out, (first, second, down)) in pixels.chunks_exact_mut(size).zip(places(height, from.height)) {
        // Most new rows lie between the same old ones as the row before, or one further.
        if top.number != Some(first) {
            std::mem::swap(&mut top, &mut bottom);
            if top.number != Some(first) {
                top.make(from, first, &columns);
            }
        }
        if bottom.number != Some(second) {
            bottom.make(from, second, &columns);
        }
        for ((out, a), b) in out.as_chunks_mut::<4>().0.iter_mut().zip(&top.colors).zip(&bottom.colors) {
            *out = mix(*a, *b, down).to_le_bytes();
        }
    }
    Picture { width, height, pixels }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_are_scaled() {
        let from = Picture { width: 2, height: 1, pixels: vec![0, 0, 0, 255, 200, 100, 40, 255] };
        let to = scale(&from, 4, 2);
        assert_eq!((to.width, to.height, to.pixels.len()), (4, 2, 32));
        let at = |i: usize| <[u8; 4]>::try_from(&to.pixels[i * 4..][..4]).unwrap();
        assert_eq!((at(0), at(3), at(4)), ([0, 0, 0, 255], [200, 100, 40, 255], at(0)));
        assert!(at(1)[0] > 30 && at(1)[0] < at(2)[0] && at(2)[0] < 170, "{:?} {:?}", at(1), at(2));
    }

    #[test]
    fn all_parts_are_mixed_as_one_by_one() {
        let mut seed = 7u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed
        };
        for _ in 0..1000 {
            let (a, b, part) = (next(), next(), next() >> 24);
            let one = |a: u8, b: u8| ((u32::from(a) * (256 - part) + u32::from(b) * part) >> 8) as u8;
            let (x, y) = (a.to_le_bytes(), b.to_le_bytes());
            assert_eq!(mix(a, b, part).to_le_bytes(), std::array::from_fn(|n| one(x[n], y[n])));
        }
    }

    #[test]
    fn every_size_is_possible() {
        for (w, h) in [(1u32, 1u32), (3, 5), (64, 2)] {
            let from = Picture { width: w, height: h, pixels: vec![9; (w * h * 4) as usize] };
            for (width, height) in [(1, 1), (7, 3), (200, 100)] {
                let to = scale(&from, width, height);
                assert!(
                    to.pixels.len() == (width * height * 4) as usize && to.pixels.iter().all(|p| *p == 9)
                );
            }
        }
        let empty = Picture { width: 0, height: 0, pixels: vec![] };
        assert_eq!(scale(&empty, 2, 2).pixels, [0; 16]);
    }
}
