//! Decoded pictures: three planes with brightness and color, and the way from there to red, green and blue.

use std::sync::Arc;

use super::Result;

/// Which numbers stand for which color.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Colors {
    /// Brightness goes from 0 to 255, not from 16 to 235.
    pub full: bool,
    /// The number of the matrix in the standards: 1 for HD, 5 and 6 for older video, 9 for UHD. Zero when the stream does not
    /// say it.
    pub matrix: u8,
    /// The number of the curve: 16 for PQ, 18 for HLG.
    pub transfer: u8,
    /// The number of the base colors.
    pub primaries: u8,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plane {
    pub data: Arc<Vec<u8>>,
    /// Bytes from one row to the next.
    pub stride: usize,
}

impl Plane {
    pub fn new(data: Vec<u8>, stride: usize) -> Plane {
        Plane { data: Arc::new(data), stride }
    }

    pub fn row(&self, y: usize) -> &[u8] {
        self.data.get(y * self.stride..).map_or(&[], |d| &d[..d.len().min(self.stride)])
    }
}

/// One picture with 8 bits for each sample. Color has half the width and half the height.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    /// Brightness, blue and red.
    pub planes: [Plane; 3],
    pub colors: Colors,
    /// When it is shown, in microseconds.
    pub time: i64,
}

/// Pixels that are changed together.
const BLOCK: usize = 16;

/// Numbers with 13 bits behind the point, by which brightness and color become red, green and blue.
#[derive(Clone, Copy)]
struct Factors {
    /// The brightness of black.
    black: i32,
    light: i32,
    red: i32,
    /// For the blue and the red part of the color.
    green: [i32; 2],
    blue: i32,
}

impl Factors {
    #[inline(always)]
    fn pixel(&self, light: u8, u: u8, v: u8) -> [u8; 4] {
        let l = (i32::from(light) - self.black) * self.light + 4096;
        let (u, v) = (i32::from(u) - 128, i32::from(v) - 128);
        let byte = |v: i32| (v >> 13).clamp(0, 255) as u8;
        let green = self.green[0] * u + self.green[1] * v;
        [byte(l + self.red * v), byte(l - green), byte(l + self.blue * u), 255]
    }

    /// The same for a whole block, in a form that becomes instructions for many numbers at once.
    #[inline]
    fn block(
        &self,
        light: &[u8; BLOCK],
        u: &[u8; BLOCK / 2],
        v: &[u8; BLOCK / 2],
        out: &mut [[u8; 4]; BLOCK],
    ) {
        for (n, out) in out.iter_mut().enumerate() {
            *out = self.pixel(light[n], u[n / 2], v[n / 2]);
        }
    }
}

impl Picture {
    /// Weights of red, green and blue in the brightness.
    fn weights(&self) -> (f32, f32) {
        match self.colors.matrix {
            1 => (0.2126, 0.0722),
            9 | 10 => (0.2627, 0.0593),
            4..=7 => (0.299, 0.114),
            // Without a word from the stream, large pictures are HD.
            _ if self.height >= 720 => (0.2126, 0.0722),
            _ => (0.299, 0.114),
        }
    }

    /// The numbers for the way to red, green and blue.
    fn factors(&self) -> Factors {
        let (red, blue) = self.weights();
        let green = 1.0 - red - blue;
        let (black, light, color) =
            if self.colors.full { (0, 1.0, 1.0) } else { (16, 255.0 / 219.0, 255.0 / 224.0) };
        let fixed = |v: f32| (v * 8192.0).round() as i32;
        Factors {
            black,
            light: fixed(light),
            red: fixed(2.0 * (1.0 - red) * color),
            green: [
                fixed(2.0 * (1.0 - blue) * blue / green * color),
                fixed(2.0 * (1.0 - red) * red / green * color),
            ],
            blue: fixed(2.0 * (1.0 - blue) * color),
        }
    }

    /// Writes the picture as red, green, blue and 255, row by row. `out` has at least `stride * height` bytes.
    pub fn to_rgba(&self, out: &mut [u8], stride: usize) {
        let f = self.factors();
        for (y, out) in out.chunks_mut(stride.max(1)).take(self.height).enumerate() {
            self.write_row(f, y, out.as_chunks_mut::<4>().0);
        }
    }

    /// Writes one row as red, green, blue and 255. Pixels that the picture does not have become zero.
    pub fn row_to_rgba(&self, y: usize, out: &mut [[u8; 4]]) {
        let light = self.planes[0].row(y).len().min(self.width);
        let color = self.planes[1].row(y / 2).len().min(self.planes[2].row(y / 2).len());
        let known = light.min(2 * color).min(out.len());
        let (out, rest) = out.split_at_mut(known);
        rest.fill([0; 4]);
        self.write_row(self.factors(), y, out);
    }

    fn write_row(&self, f: Factors, y: usize, out: &mut [[u8; 4]]) {
        let light = self.planes[0].row(y);
        let light = &light[..self.width.min(light.len())];
        let (u, v) = (self.planes[1].row(y / 2), self.planes[2].row(y / 2));
        // Many at a time, and the rest of the row two by two.
        let blocks = (light.len() / BLOCK).min(u.len() / (BLOCK / 2)).min(v.len() / (BLOCK / 2));
        let done = blocks.min(out.len() / BLOCK) * BLOCK;
        let (many, rest) = out.split_at_mut(done);
        let parts = light.as_chunks::<BLOCK>().0.iter().zip(u.as_chunks().0).zip(v.as_chunks().0);
        for (out, ((light, u), v)) in many.as_chunks_mut::<BLOCK>().0.iter_mut().zip(parts) {
            f.block(light, u, v, out);
        }
        let parts =
            light[done..].chunks(2).zip(&u[(done / 2).min(u.len())..]).zip(&v[(done / 2).min(v.len())..]);
        for (out, ((light, u), v)) in rest.chunks_mut(2).zip(parts) {
            out.iter_mut().zip(light).for_each(|(out, l)| *out = f.pixel(*l, *u, *v));
        }
    }

    /// The three planes one behind the other, without gaps.
    pub fn to_planar(&self) -> Vec<u8> {
        let (w, h) = (self.width.div_ceil(2), self.height.div_ceil(2));
        let mut out = Vec::with_capacity(self.width * self.height + 2 * w * h);
        for (plane, width, height) in
            [(&self.planes[0], self.width, self.height), (&self.planes[1], w, h), (&self.planes[2], w, h)]
        {
            for y in 0..height {
                let row = plane.row(y);
                out.extend(&row[..width.min(row.len())]);
                out.resize(out.len() + width.saturating_sub(row.len()), 128);
            }
        }
        out
    }
}

/// Decodes a stream of pictures. After an error it must be made again.
pub trait PictureDecoder: Send {
    /// Takes one packet, which has all of one picture, and adds the pictures that are ready, in the order in which they are
    /// shown. `time` is in microseconds.
    fn decode(&mut self, packet: &[u8], time: i64, out: &mut Vec<Picture>) -> Result<()>;

    /// The stream has ended. Adds the pictures that waited for others.
    fn finish(&mut self, out: &mut Vec<Picture>) -> Result<()>;

    /// The next packet is from another place of the stream.
    fn reset(&mut self);
}

/// Gives pictures the times of the packets in the right order: the picture that is shown next has the smallest time that is
/// left.
#[derive(Default)]
pub(super) struct Times(Vec<i64>);

impl Times {
    pub fn push(&mut self, time: i64) {
        let at = self.0.partition_point(|t| *t <= time);
        self.0.insert(at, time);
    }

    pub fn next(&mut self) -> i64 {
        if self.0.is_empty() { 0 } else { self.0.remove(0) }
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// A plane of samples with more than 8 bits, made shorter to 8.
pub(super) fn shorten(
    rows: impl Iterator<Item = impl Iterator<Item = u16>>,
    bits: u32,
    width: usize,
) -> Plane {
    let mut data = Vec::new();
    for row in rows {
        data.extend(row.take(width).map(|v| (v >> (bits - 8)).min(255) as u8));
    }
    Plane::new(data, width)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(y: u8, u: u8, v: u8, colors: Colors) -> Picture {
        let plane = |v, w: usize, h| Plane::new(vec![v; w * h], w);
        Picture {
            width: 3,
            height: 3,
            planes: [plane(y, 3, 3), plane(u, 2, 2), plane(v, 2, 2)],
            colors,
            time: 0,
        }
    }

    #[test]
    fn known_colors_come_out() {
        let old = Colors { matrix: 6, ..Colors::default() };
        let full = Colors { full: true, matrix: 6, ..Colors::default() };
        let hd = Colors { matrix: 1, ..Colors::default() };
        for (p, want) in [
            (picture(16, 128, 128, old), [0, 0, 0]),
            (picture(235, 128, 128, old), [255, 255, 255]),
            (picture(81, 90, 240, old), [254, 0, 0]),
            (picture(145, 54, 34, old), [0, 255, 1]),
            (picture(41, 240, 110, old), [0, 0, 255]),
            (picture(63, 102, 240, hd), [255, 0, 0]),
            (picture(76, 85, 255, full), [254, 0, 0]),
        ] {
            let mut out = [0; 40];
            p.to_rgba(&mut out, 13);
            for y in 0..3 {
                for x in 0..3 {
                    let at = y * 13 + x * 4;
                    let near = (0..3).all(|c| i32::from(out[at + c]).abs_diff(want[c]) <= 1);
                    assert!(near && out[at + 3] == 255, "{:?} for {want:?}", &out[at..at + 4]);
                }
            }
            assert_eq!(out[12], 0);
        }
    }

    #[test]
    fn every_width_gives_the_same_pixels() {
        let mut seed = 1u32;
        let mut noise = |count: usize| -> Vec<u8> {
            let next = || {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            };
            std::iter::repeat_with(next).take(count).collect()
        };
        for width in 1..70usize {
            let half = width.div_ceil(2);
            let planes = [
                Plane::new(noise(3 * width), width),
                Plane::new(noise(2 * half), half),
                Plane::new(noise(2 * half), half),
            ];
            let p = Picture { width, height: 3, planes, colors: Colors::default(), time: 0 };
            let mut out = vec![0; 3 * width * 4];
            p.to_rgba(&mut out, width * 4);
            let f = p.factors();
            for (n, pixel) in out.as_chunks::<4>().0.iter().enumerate() {
                let (x, y) = (n % width, n / width);
                let at = |n: usize| p.planes[n].row(y / 2)[x / 2];
                assert_eq!(*pixel, f.pixel(p.planes[0].row(y)[x], at(1), at(2)), "{x}, {y} of {width}");
            }
        }
        // Planes that are too short give what is there.
        let short = Plane::new(vec![1; 5], 40);
        let planes = [short.clone(), short.clone(), short];
        let p = Picture { width: 40, height: 2, planes, colors: Colors::default(), time: 0 };
        p.to_rgba(&mut [0; 320], 160);
    }

    #[test]
    fn times_are_given_in_order() {
        let mut t = Times::default();
        for v in [0, 120, 40, 80] {
            t.push(v);
        }
        assert_eq!([t.next(), t.next(), t.next(), t.next(), t.next()], [0, 40, 80, 120, 0]);
    }
}
