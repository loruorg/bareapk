//! Pictures with several samples for each pixel.
//!
//! Each sample has a picture of its own, one after the other. Most pixels lie inside of shapes, where all samples have the
//! same color. So each group of two by two pixels has a mark, and without the mark only the first sample counts for these
//! pixels. The others have old values then.

use super::raster::pixel::Surface;
use super::texture::{Level, from_light, to_light};
use crate::device::Rect;
use crate::pixels::convert::{read_texel, write_texel};
use crate::pixels::format::Format;

/// Where the samples and the marks are, in bytes.
#[derive(Clone, Copy, Debug)]
pub struct Planes {
    /// From one sample to the next.
    pub plane: usize,
    /// In front of the marks.
    pub marks: usize,
    /// From one row of marks to the next, and from one layer to the next.
    pub row: usize,
    pub layer: usize,
}

impl Planes {
    /// For a picture whose only level needs `plane` bytes for each sample. The second number is the size of all.
    pub fn new(level: &Level, plane: usize, samples: usize) -> Option<(Self, usize)> {
        let (row, rows) = ((level.width as usize).div_ceil(2), (level.height as usize).div_ceil(2));
        let (marks, layer) = (plane.checked_mul(samples)?, row * rows);
        let all = marks.checked_add(layer.checked_mul(level.depth as usize)?)?;
        Some((Self { plane, marks, row, layer }, all))
    }

    /// The place of the mark for a pixel.
    pub fn mark(&self, x: u32, y: u32, layer: u32) -> usize {
        self.marks + self.layer * layer as usize + self.row * (y / 2) as usize + x as usize / 2
    }
}

/// The marks of one layer that is drawn into.
#[derive(Clone, Copy)]
pub struct Marks {
    pub at: *mut u8,
    pub row: usize,
    pub width: i32,
    pub height: i32,
    pub samples: usize,
}

impl Marks {
    #[inline(always)]
    fn of(&self, x: i32, y: i32) -> *mut u8 {
        // SAFETY: the pixel lies in the picture, and each group has a mark.
        unsafe { self.at.add(self.row * (y >> 1) as usize + (x >> 1) as usize) }
    }
}

impl Surface {
    /// Whether the samples of a group differ. The place is that of its lowest left pixel.
    #[inline(always)]
    pub fn is_split(&self, x: i32, y: i32) -> bool {
        // SAFETY: the mark lies in the picture, and only this thread uses the rows of the group.
        self.marks.is_some_and(|m| unsafe { m.of(x, y).read() } != 0)
    }

    /// Gives all samples of a group their value, so that each can change alone.
    #[inline(always)]
    pub fn split(&self, x: i32, y: i32) {
        let Some(m) = &self.marks else { return };
        let mark = m.of(x, y);
        // SAFETY: as in `is_split`.
        if unsafe { mark.replace(1) } == 0 {
            self.spread(m, x, y);
        }
    }

    fn spread(&self, m: &Marks, x: i32, y: i32) {
        let len = self.pixel * (m.width - x).min(2) as usize;
        for y in y..(y + 2).min(m.height) {
            let first = self.sample(x, y, 0);
            for s in 1..m.samples {
                // SAFETY: the pixels of the group lie in the picture, and the samples do not share memory.
                unsafe { std::ptr::copy_nonoverlapping(first, self.sample(x, y, s), len) };
            }
        }
    }

    /// The bytes of some pixels of a row. They live as long as the lock that the draw holds, and a caller asks for the same ones
    /// again only when it does not need the others any more.
    fn piece<'a>(self, x: i32, y: i32, count: i32, sample: usize) -> &'a mut [u8] {
        // SAFETY: the pixels lie in the picture, the lock on its memory is held, and nobody else has them now.
        unsafe {
            std::slice::from_raw_parts_mut(self.sample(x, y, sample), self.pixel * count.max(0) as usize)
        }
    }

    /// Calls a function with the bytes of each row of an area, for all samples that count. `whole` says that every pixel gets
    /// the same new bytes, whatever it had. The area lies in the picture.
    pub fn change(&self, area: &Rect, whole: bool, change: &mut dyn FnMut(&mut [u8])) {
        let (right, top) = (area.x + area.width, area.y + area.height);
        if let Some(m) = &self.marks {
            // Groups that lie only partly in the area. After this their samples count one by one.
            let cut = |low: i32, high: i32, size: i32| {
                [(low & 1 != 0).then_some(low - 1), (high & 1 != 0 && high < size).then_some(high - 1)]
            };
            for x in cut(area.x, right, m.width).into_iter().flatten() {
                (area.y & !1..top).step_by(2).for_each(|y| self.split(x, y));
            }
            for y in cut(area.y, top, m.height).into_iter().flatten() {
                (area.x & !1..right).step_by(2).for_each(|x| self.split(x, y));
            }
        }
        for y in area.y..top {
            change(self.piece(area.x, y, area.width, 0));
        }
        let Some(m) = &self.marks else { return };
        for gy in (area.y & !1..top).step_by(2) {
            let is_in = |y: i32| y >= area.y && y < top || y >= m.height;
            // The groups that lie in the area with all their pixels: from the first one to the one after the last.
            let end = if right == m.width { right.next_multiple_of(2) } else { right & !1 };
            let inner = if whole && is_in(gy) && is_in(gy + 1) { area.x.next_multiple_of(2)..end } else { 0..0 };
            let (left, rest) = if inner.is_empty() {
                (0..0, area.x & !1..right)
            } else {
                let count = (inner.end - inner.start) as usize / 2;
                // SAFETY: as in `is_split`, for all marks of a part of a row.
                unsafe { m.of(inner.start, gy).write_bytes(0, count) };
                (area.x & !1..inner.start, inner.end..right)
            };
            for gx in left.step_by(2).chain(rest.step_by(2)) {
                // SAFETY: as in `is_split`.
                if unsafe { m.of(gx, gy).read() } == 0 {
                    continue;
                }
                let (low, high) = (gx.max(area.x), (gx + 2).min(right));
                for (y, s) in
                    (gy.max(area.y)..(gy + 2).min(top)).flat_map(|y| (1..m.samples).map(move |s| (y, s)))
                {
                    change(self.piece(low, y, high - low, s));
                }
            }
        }
    }

    /// Calls a function with the bytes of each row of an area, for one sample. The samples of its pixels count one by one after
    /// this. The area lies in the picture.
    pub fn sample_rows(&self, area: &Rect, sample: usize, see: &mut dyn FnMut(&mut [u8])) {
        for y in (area.y & !1..area.y + area.height).step_by(2) {
            (area.x & !1..area.x + area.width).step_by(2).for_each(|x| self.split(x, y));
        }
        for y in area.y..area.y + area.height {
            see(self.piece(area.x, y, area.width, sample));
        }
    }

    /// Writes the mean of all samples into a picture with one sample and the same format. The place in this picture is that in
    /// the other one plus `skip`. Both places lie in their pictures.
    pub fn join(&self, to: &Self, area: &Rect, skip: (i32, i32)) {
        let Some(m) = &self.marks else { return };
        let right = area.x + area.width;
        for y in area.y..area.y + area.height {
            let from_y = y + skip.1;
            let mut x = area.x;
            while x < right {
                let from_x = x + skip.0;
                let split = self.is_split(from_x, from_y);
                // All pixels up to the next group with another mark.
                let mut end = (from_x | 1) + 1;
                while end - skip.0 < right && self.is_split(end, from_y) == split {
                    end += 2;
                }
                let count = (end - skip.0).min(right) - x;
                let to = to.piece(x, y, count, 0);
                if split {
                    let samples: [&[u8]; 4] =
                        std::array::from_fn(|s| &*self.piece(from_x, from_y, count, s.min(m.samples - 1)));
                    mean(self.format, samples, to);
                } else {
                    to.copy_from_slice(self.piece(from_x, from_y, count, 0));
                }
                x += count;
            }
        }
    }
}

/// The mean of the same pixels in four pictures.
fn mean(format: Format, samples: [&[u8]; 4], to: &mut [u8]) {
    let [a, b, c, d] = samples;
    if matches!(format, Format::Rgba8 | Format::Rg8 | Format::R8) {
        for (i, to) in to.iter_mut().enumerate() {
            let sum = [a, b, c, d].iter().fold(2, |sum, s| sum + u16::from(s[i]));
            *to = (sum >> 2) as u8;
        }
        return;
    }
    let size = format.bytes();
    for (i, to) in to.chunks_exact_mut(size).enumerate() {
        let light = samples.map(|s| to_light(format, read_texel(format, &s[i * size..][..size])));
        let sum: [f32; 4] = std::array::from_fn(|c| light.iter().map(|l| l[c]).sum::<f32>() / 4.0);
        write_texel(format, from_light(format, sum), to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pixels::format::Base;

    const SIZE: (i32, i32) = (7, 5);

    /// A picture with four samples, and one with one sample.
    struct Two {
        bytes: Vec<u8>,
        marks: Vec<u8>,
        joined: Vec<u8>,
    }

    impl Two {
        fn new() -> Self {
            let pixels = (SIZE.0 * SIZE.1) as usize;
            Self { bytes: vec![0; pixels * 16], marks: vec![0; 12], joined: vec![9; pixels * 4] }
        }

        fn surfaces(&mut self) -> (Surface, Surface) {
            let (width, height) = SIZE;
            let row = width as usize * 4;
            let marks = Marks { at: self.marks.as_mut_ptr(), row: 4, width, height, samples: 4 };
            let one = Surface {
                at: self.joined.as_mut_ptr(),
                format: Format::Rgba8,
                row,
                pixel: 4,
                base: Base::Rgba,
                plane: 0,
                marks: None,
            };
            let at = self.bytes.as_mut_ptr();
            (Surface { at, plane: row * height as usize, marks: Some(marks), ..one }, one)
        }
    }

    #[test]
    fn samples_split_and_join() {
        let mut two = Two::new();
        let (many, one) = two.surfaces();
        let all = Rect::new(0, 0, SIZE.0, SIZE.1);
        many.change(&all, true, &mut |row| row.fill(40));
        assert!(!many.is_split(2, 2));
        // One sample of the last pixel in the upper right corner.
        many.split(6, 4);
        many.piece(6, 4, 1, 3).fill(80);
        many.join(&one, &all, (0, 0));
        assert_eq!(one.piece(6, 4, 1, 0), [50; 4]);
        assert!(one.piece(0, 4, 6, 0).iter().chain(&*one.piece(0, 0, 7, 0)).all(|v| *v == 40));
        // A part of the groups keeps the color it had, in each of its samples.
        many.change(&Rect::new(1, 1, 6, 4), true, &mut |row| row.fill(200));
        assert!(many.is_split(0, 0) && many.is_split(0, 2) && many.is_split(4, 0) && !many.is_split(6, 4));
        many.join(&one, &all, (0, 0));
        assert_eq!(one.piece(0, 0, 7, 0), [40; 28]);
        assert_eq!((one.piece(0, 1, 1, 0), one.piece(1, 1, 6, 0)), (&mut [40; 4][..], &mut [200; 24][..]));
        // Only a part of the bytes changes, so groups stay split.
        many.change(&all, false, &mut |row| row.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[1] = 7));
        assert!(many.is_split(0, 0));
        many.join(&one, &Rect::new(0, 0, 3, 2), (3, 1));
        assert_eq!(one.piece(0, 0, 3, 0), [[200, 7, 200, 200]; 3].concat());
        many.change(&all, true, &mut |row| row.fill(1));
        assert!((0..12).all(|i| !many.is_split(i % 4 * 2, i / 4 * 2)));
    }

    #[test]
    fn means_of_light_are_not_means_of_numbers() {
        let (black, white) = ([0, 0, 0, 255], [255u8; 4]);
        let mut out = [0; 4];
        mean(Format::Srgba8, [&black, &black, &white, &white], &mut out);
        assert_eq!(out, [188, 188, 188, 255]);
        mean(Format::Rgba8, [&black, &black, &white, &white], &mut out);
        assert_eq!(out, [128, 128, 128, 255]);
    }
}
