//! Pictures in another size.

use std::sync::Arc;

use bareapk_media::codec::Picture as Decoded;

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

/// A picture that gives its rows one by one.
pub(crate) trait Rows {
    fn size(&self) -> (u32, u32);

    /// Writes a row, whose length is that of `to`: premultiplied red, green, blue and how solid they are.
    fn write(&self, row: usize, to: &mut [[u8; 4]]);
}

impl<T: Rows> Rows for Arc<T> {
    fn size(&self) -> (u32, u32) {
        (**self).size()
    }

    fn write(&self, row: usize, to: &mut [[u8; 4]]) {
        (**self).write(row, to);
    }
}

impl Rows for Picture {
    fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn write(&self, row: usize, to: &mut [[u8; 4]]) {
        to.copy_from_slice(&self.pixels.as_chunks::<4>().0[row * self.width as usize..][..to.len()]);
    }
}

impl Rows for Decoded {
    fn size(&self) -> (u32, u32) {
        (self.width as u32, self.height as u32)
    }

    fn write(&self, row: usize, to: &mut [[u8; 4]]) {
        self.row_to_rgba(row, to);
    }
}

/// A row of the old picture in the new width.
#[derive(Default)]
struct Row {
    number: Option<usize>,
    colors: Vec<u32>,
}

impl Row {
    fn make(
        &mut self,
        from: &impl Rows,
        number: usize,
        columns: &[(usize, usize, u32)],
        old: &mut [[u8; 4]],
    ) {
        from.write(number, old);
        let color = |n: usize| u32::from_le_bytes(old[n]);
        self.colors.clear();
        self.colors.extend(columns.iter().map(|(a, b, part)| mix(color(*a), color(*b), *part)));
        self.number = Some(number);
    }
}

/// Writes a picture in another size. Each new pixel is a mix of the four nearest old ones.
pub(crate) fn scale(from: &impl Rows, width: u32, height: u32, to: &mut [u8]) {
    let to = to.as_chunks_mut::<4>().0;
    let (old_width, old_height) = from.size();
    if old_width == 0 || old_height == 0 || width == 0 {
        return to.fill([0; 4]);
    }
    let rows = to.chunks_exact_mut(width as usize);
    if (old_width, old_height) == (width, height) {
        return rows.enumerate().for_each(|(row, to)| from.write(row, to));
    }
    let columns = places(width, old_width);
    let mut old = vec![[0; 4]; old_width as usize];
    let (mut top, mut bottom) = (Row::default(), Row::default());
    for (out, (first, second, down)) in rows.zip(places(height, old_height)) {
        // Most new rows lie between the same old ones as the row before, or one further.
        if top.number != Some(first) {
            std::mem::swap(&mut top, &mut bottom);
            if top.number != Some(first) {
                top.make(from, first, &columns, &mut old);
            }
        }
        if bottom.number != Some(second) {
            bottom.make(from, second, &columns, &mut old);
        }
        for ((out, a), b) in out.iter_mut().zip(&top.colors).zip(&bottom.colors) {
            *out = mix(*a, *b, down).to_le_bytes();
        }
    }
}

/// A new picture in another size.
pub(crate) fn scaled(from: &impl Rows, width: u32, height: u32) -> Picture {
    let mut pixels = vec![0; width as usize * height as usize * 4];
    scale(from, width, height, &mut pixels);
    Picture { width, height, pixels }
}

#[cfg(test)]
mod tests {
    use bareapk_media::codec::{Colors, Plane};

    use super::*;

    fn over_old(from: &impl Rows, width: u32, height: u32) -> Vec<u8> {
        // What was there before does not shine through.
        let mut to = vec![77; (width * height * 4) as usize];
        scale(from, width, height, &mut to);
        to
    }

    #[test]
    fn pictures_are_scaled() {
        let from = Picture { width: 2, height: 1, pixels: vec![0, 0, 0, 255, 200, 100, 40, 255] };
        let to = over_old(&from, 4, 2);
        let at = |i: usize| <[u8; 4]>::try_from(&to[i * 4..][..4]).unwrap();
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
                assert!(over_old(&from, width, height).iter().all(|p| *p == 9));
            }
        }
        let empty = Picture { width: 0, height: 0, pixels: vec![] };
        assert_eq!(over_old(&empty, 2, 2), [0; 16]);
    }

    #[test]
    fn a_decoded_picture_needs_no_copy() {
        let (width, height) = (37, 11);
        let plane = |w: usize, h: usize, step: usize| {
            Plane::new((0..w * h).map(|n| (n * step % 251) as u8).collect(), w)
        };
        let planes = [plane(width, height, 7), plane(19, 6, 13), plane(19, 6, 29)];
        let film = Decoded { width, height, planes, colors: Colors::default(), time: 0 };
        let mut pixels = vec![0; width * height * 4];
        film.to_rgba(&mut pixels, width * 4);
        let picture = Picture { width: width as u32, height: height as u32, pixels };
        for (w, h) in [(37, 11), (80, 30), (12, 5), (37, 20), (50, 11)] {
            assert!(over_old(&film, w, h) == over_old(&picture, w, h), "{w}x{h}");
        }
    }

    #[test]
    fn a_short_plane_leaves_nothing_of_the_last_picture() {
        let planes = [(3, 4), (1, 2), (1, 2)].map(|(len, stride)| Plane::new(vec![200; len], stride));
        let film = Decoded { width: 4, height: 2, planes, colors: Colors::default(), time: 0 };
        let to = over_old(&film, 4, 2);
        assert!(to[..8].iter().all(|b| *b != 77) && to[8..].iter().all(|b| *b == 0), "{to:?}");
    }
}
