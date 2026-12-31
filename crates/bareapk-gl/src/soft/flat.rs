//! Reads flat textures with a byte for each number. Most textures of most apps are such ones.

use super::rows::{WHOLE, fixed};
use super::shader::code::Lanes;
use super::texture::Level;
use crate::device::Wrap;
use crate::pixels::format::Format;

/// Four numbers for each component.
pub type Colors = [[f32; 4]; 4];

/// A level of a flat texture.
#[derive(Clone, Copy)]
pub struct Flat {
    at: *const u8,
    row: usize,
    size: [i32; 2],
    wrap: [Wrap; 2],
    smooth: bool,
}

/// Parts of the way between two texels, which has 8 bits as on a graphics card.
const PARTS: i32 = 256;

/// The next whole number below. Numbers that are none give a place far outside.
#[inline(always)]
#[expect(clippy::manual_clamp, reason = "`max` also takes away what is no number")]
fn floor(v: f32) -> i32 {
    let v = v.max(-1e9).min(1e9);
    // SAFETY: the number is small enough for 32 bits.
    let cut = unsafe { v.to_int_unchecked::<i32>() };
    cut - i32::from(cut as f32 > v)
}

/// The number of a texel after repeating. The border has no texel.
#[inline]
pub fn wrap(mode: Wrap, i: i32, size: i32) -> Option<u32> {
    Some(match mode {
        Wrap::Repeat => i.rem_euclid(size) as u32,
        Wrap::Clamp => i.clamp(0, size - 1) as u32,
        Wrap::Mirror => {
            let m = i.rem_euclid(size.saturating_mul(2));
            (if m >= size { 2 * size - 1 - m } else { m }) as u32
        }
        Wrap::Border if i < 0 || i >= size => return None,
        Wrap::Border => i as u32,
        Wrap::MirrorOnce => (if i < 0 { -1 - i } else { i }).clamp(0, size - 1) as u32,
    })
}

/// Four bytes with room between them.
#[inline(always)]
fn spread(v: u32) -> u64 {
    let v = u64::from(v);
    let v = (v | v << 16) & 0x0000_ffff_0000_ffff;
    (v | v << 8) & BYTES
}

const BYTES: u64 = 0x00ff_00ff_00ff_00ff;

/// Mixes spread bytes. `part` is how much of the second ones counts, of 256.
#[inline(always)]
fn between(a: u64, b: u64, part: u64) -> u64 {
    // The largest sum has 16 bits with the half that rounds it.
    ((a * (256 - part) + b * part + 0x0080_0080_0080_0080) >> 8) & BYTES
}

/// The most texels of a row that are made at once. The rows of pixels are half as long, so a picture can be shown at half of its
/// size.
const SPAN: usize = 520;

/// Mixes the bytes of two colors. `part` is how much of the second one counts, of 256.
#[inline(always)]
pub fn mixed(a: u32, b: u32, part: u32) -> u32 {
    // Two bytes at a time, with room between them.
    let two = |shift: u32| {
        let (a, b) = (a >> shift & 0x00ff_00ff, b >> shift & 0x00ff_00ff);
        (a * (256 - part) + b * part + 0x0080_0080) >> 8 & 0x00ff_00ff
    };
    two(0) | two(8) << 8
}

impl Flat {
    /// Whether textures of a format can be read here.
    pub fn knows(format: Format) -> bool {
        matches!(format, Format::R8 | Format::Rg8 | Format::Rgba8)
    }

    /// # Safety
    /// `at` is the memory of a texture that has this level and a format that is known here, and it lives as long as this.
    /// No mode of repetition has a border.
    pub unsafe fn new(at: *const u8, level: &Level, wrap: [Wrap; 2], smooth: bool) -> Self {
        // SAFETY: the level starts in the memory.
        let at = unsafe { at.add(level.start) };
        Self { at, row: level.row, size: [level.width as i32, level.height as i32], wrap, smooth }
    }

    #[inline(always)]
    fn inside(&self, c: usize, i: i32) -> usize {
        // Most places need no repetition.
        if (i as u32) < self.size[c] as u32 {
            return i as usize;
        }
        wrap(self.wrap[c], i, self.size[c]).unwrap_or(0) as usize
    }

    /// The bytes of a texel, with red in the lowest ones. `N` is the size of a texel.
    #[inline(always)]
    fn texel<const N: usize>(&self, x: usize, row: *const u8) -> u32 {
        // SAFETY: `inside` has made both numbers of the place, so the texel lies in the level.
        unsafe {
            let at = row.add(N * x);
            match N {
                1 => u32::from(at.read()) | 0xff00_0000,
                2 => u32::from(u16::from_le_bytes(at.cast::<[u8; 2]>().read())) | 0xff00_0000,
                _ => u32::from_le_bytes(at.cast::<[u8; 4]>().read()),
            }
        }
    }

    #[inline(always)]
    fn row(&self, y: i32) -> *const u8 {
        // SAFETY: the row lies in the level.
        unsafe { self.at.add(self.row * self.inside(1, y)) }
    }

    #[inline(always)]
    fn sized<const N: usize>(&self, place: [&Lanes; 2]) -> Colors {
        let scaled = |c: usize, by: f32, more: f32| -> [i32; 4] {
            let scale = self.size[c] as f32 * by;
            std::array::from_fn(|i| floor(f32::from_bits(place[c][i]) * scale + more))
        };
        if !self.smooth {
            let (x, y) = (scaled(0, 1.0, 0.0), scaled(1, 1.0, 0.0));
            let texels: [u32; 4] =
                std::array::from_fn(|i| self.texel::<N>(self.inside(0, x[i]), self.row(y[i])));
            return std::array::from_fn(|c| {
                std::array::from_fn(|i| (texels[i] >> (8 * c) & 255) as i32 as f32 * (1.0 / 255.0))
            });
        }
        // The middle of a texel is its place. Half a part more gives the nearest part.
        const MIDDLE: f32 = 0.5 - PARTS as f32 / 2.0;
        let (x, y) = (scaled(0, PARTS as f32, MIDDLE), scaled(1, PARTS as f32, MIDDLE));
        let mut texels = [[0u32; 4]; 4];
        for i in 0..4 {
            let (left, low) = (x[i].div_euclid(PARTS), y[i].div_euclid(PARTS));
            let (x0, x1) = (self.inside(0, left), self.inside(0, left + 1));
            let (row0, row1) = (self.row(low), self.row(low + 1));
            texels[0][i] = self.texel::<N>(x0, row0);
            texels[1][i] = self.texel::<N>(x1, row0);
            texels[2][i] = self.texel::<N>(x0, row1);
            texels[3][i] = self.texel::<N>(x1, row1);
        }
        std::array::from_fn(|c| {
            std::array::from_fn(|i| {
                let byte = |k: usize| (texels[k][i] >> (8 * c) & 255) as i32;
                let (fx, fy) = (x[i] & (PARTS - 1), y[i] & (PARTS - 1));
                let low = byte(0) * PARTS + (byte(1) - byte(0)) * fx;
                let high = byte(2) * PARTS + (byte(3) - byte(2)) * fx;
                // All numbers up to here are whole and fit into the 24 bits of a float.
                (low * PARTS + (high - low) * fy) as f32 * (1.0 / (255.0 * (PARTS * PARTS) as f32))
            })
        })
    }

    /// The colors of a row of pixels, as bytes with red in the lowest ones. The place of the first one and the way to the next
    /// one are parts of the whole texture.
    #[inline(always)]
    pub fn row_of(&self, format: Format, at: [f64; 2], step: [f64; 2], out: &mut [u32]) {
        match format {
            Format::R8 => self.sized_row::<1>(at, step, out),
            Format::Rg8 => self.sized_row::<2>(at, step, out),
            _ => self.sized_row::<4>(at, step, out),
        }
    }

    #[inline(always)]
    fn sized_row<const N: usize>(&self, at: [f64; 2], step: [f64; 2], out: &mut [u32]) {
        let size = self.size.map(f64::from);
        let whole = |v: i64| (v >> WHOLE) as i32;
        let [du, dv] = [0, 1].map(|c| fixed(step[c] * size[c]));
        // The middle of a texel is its place. Half a part more gives the nearest part.
        let more = if self.smooth { 0.5 / f64::from(PARTS) - 0.5 } else { 0.0 };
        let [mut u, mut v] = [0, 1].map(|c| fixed(at[c] * size[c] + more));
        if N == 4 && self.smooth && dv == 0 && self.upright_row(u, v, du, out) {
            return;
        }
        let rows = |v: i64| (self.row(whole(v)), self.row(whole(v).wrapping_add(1)));
        // Most pictures stand upright, so a row of the screen is one of the texture.
        let mut now = rows(v);
        for p in out {
            if dv != 0 {
                now = rows(v);
            }
            let x = whole(u);
            *p = if self.smooth {
                let part = |v: i64| (v >> (WHOLE - 8)) as u64 & 255;
                let (left, right) = (self.inside(0, x), self.inside(0, x.wrapping_add(1)));
                let mix = |row: *const u8| {
                    between(spread(self.texel::<N>(left, row)), spread(self.texel::<N>(right, row)), part(u))
                };
                let v = between(mix(now.0), mix(now.1), part(v));
                let v = (v | v >> 8) & 0x0000_ffff_0000_ffff;
                (v | v >> 16) as u32
            } else {
                self.texel::<N>(self.inside(0, x), now.0)
            };
            (u, v) = (u.wrapping_add(du), v.wrapping_add(dv));
        }
    }

    /// A row of a smooth texture that stands upright, with four bytes for a texel. First both rows of the texture become one,
    /// and then two texels beside each other. False when the row needs a texel outside of the texture, or very many.
    #[inline(always)]
    fn upright_row(&self, u: i64, v: i64, du: i64, out: &mut [u32]) -> bool {
        let whole = |v: i64| (v >> WHOLE) as i32;
        let part = |v: i64| (v >> (WHOLE - 8)) as u32 & 255;
        let last = u.saturating_add(du.saturating_mul(out.len() as i64 - 1));
        let (left, right) = (whole(u.min(last)), whole(u.max(last)).saturating_add(1));
        if left < 0 || right >= self.size[0] || right - left >= SPAN as i32 {
            return false;
        }
        let count = (right - left) as usize + 1;
        let texels = |y: i32| {
            // SAFETY: the row lies in the level, and so do its texels from `left` to `right`. They are four bytes each.
            unsafe { std::slice::from_raw_parts(self.row(y).add(4 * left as usize).cast::<[u8; 4]>(), count) }
        };
        let mut room = [0u32; SPAN];
        let row = &mut room[..count];
        let (low, high, down) = (texels(whole(v)), texels(whole(v).wrapping_add(1)), part(v));
        if down == 0 {
            row.iter_mut().zip(low).for_each(|(to, a)| *to = u32::from_le_bytes(*a));
        } else {
            for ((to, a), b) in row.iter_mut().zip(low).zip(high) {
                *to = mixed(u32::from_le_bytes(*a), u32::from_le_bytes(*b), down);
            }
        }
        if du == 1 << WHOLE {
            // The picture has its own size, so all pixels lie in the same way between their texels.
            let across = part(u);
            for (to, pair) in out.iter_mut().zip(row.windows(2)) {
                *to = mixed(pair[0], pair[1], across);
            }
            return true;
        }
        let mut u = u - (i64::from(left) << WHOLE);
        for to in out {
            let x = whole(u) as usize;
            if let Some([a, b]) = row.get(x..x + 2) {
                *to = mixed(*a, *b, part(u));
            }
            u += du;
        }
        true
    }

    /// The colors at four places.
    #[inline(always)]
    pub fn read(&self, format: Format, place: [&Lanes; 2]) -> Colors {
        match format {
            Format::R8 => self.sized::<1>(place),
            Format::Rg8 => self.sized::<2>(place),
            _ => self.sized::<4>(place),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_outside_come_back() {
        let all = |mode| [-5, -1, 0, 3, 4, 9].map(|i| wrap(mode, i, 4));
        assert_eq!(all(Wrap::Repeat), [3, 3, 0, 3, 0, 1].map(Some));
        assert_eq!(all(Wrap::Clamp), [0, 0, 0, 3, 3, 3].map(Some));
        assert_eq!(all(Wrap::Mirror), [3, 0, 0, 3, 3, 1].map(Some));
        assert_eq!(all(Wrap::MirrorOnce), [3, 0, 0, 3, 3, 3].map(Some));
        assert_eq!(all(Wrap::Border), [None, None, Some(0), Some(3), None, None]);
    }

    #[test]
    fn floors_of_all_numbers() {
        let floors = [1.5, -1.5, -2.0, 0.0, f32::NAN, f32::INFINITY].map(floor);
        assert_eq!(floors, [1, -2, -2, 0, -1_000_000_000, 1_000_000_000]);
    }

    #[test]
    fn texels_are_mixed() {
        let bytes: Vec<u8> =
            [[0u8, 0, 0, 255], [255, 0, 0, 255], [0, 255, 0, 255], [255, 255, 0, 255]].concat();
        let level = Level { start: 0, width: 2, height: 2, depth: 1, row: 8, layer: 16 };
        let read = |smooth, x: f32, y: f32| {
            // SAFETY: the bytes are those of the level.
            let flat = unsafe { Flat::new(bytes.as_ptr(), &level, [Wrap::Clamp, Wrap::Repeat], smooth) };
            flat.read(Format::Rgba8, [&[x.to_bits(); 4], &[y.to_bits(); 4]]).map(|c| c[3])
        };
        assert_eq!(read(false, 0.75, 0.25), [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(read(false, 9.0, -0.75), [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(read(true, 0.5, 0.5), [0.5, 0.5, 0.0, 1.0]);
        assert_eq!(read(true, 0.375, 0.25), [0.25, 0.0, 0.0, 1.0]);
        // Row 0 lies beside the last one.
        assert_eq!(read(true, 0.0, 0.0), [0.0, 0.5, 0.0, 1.0]);
        assert_eq!(read(true, f32::NAN, f32::INFINITY)[3], 1.0);
    }

    #[test]
    fn rows_have_the_same_colors() {
        let bytes: Vec<u8> = (0..5 * 3 * 4u32).map(|i| (i * 37 % 251) as u8).collect();
        let level = Level { start: 0, width: 5, height: 3, depth: 1, row: 20, layer: 60 };
        for (smooth, wrap) in [(false, Wrap::Repeat), (true, Wrap::Clamp), (true, Wrap::Mirror)] {
            // SAFETY: the bytes are those of the level.
            let flat = unsafe { Flat::new(bytes.as_ptr(), &level, [wrap; 2], smooth) };
            for step in [[0.031, 0.0], [-0.17, 0.09]] {
                let start = [0.3, 0.41];
                let mut row = [0; 40];
                flat.row_of(Format::Rgba8, start, step, &mut row);
                for (i, p) in row.iter().enumerate() {
                    let place = [0, 1].map(|c| [((start[c] + step[c] * i as f64) as f32).to_bits(); 4]);
                    let one = flat.read(Format::Rgba8, [&place[0], &place[1]]).map(|c| c[0] * 255.0);
                    let far = |c: usize| (one[c] - (p >> (8 * c) & 255) as f32).abs();
                    assert!((0..4).all(|c| far(c) < 2.6), "{smooth} {step:?} {i}: {one:?} {p:#x}");
                }
            }
        }
    }

    #[test]
    fn an_upright_row_is_the_same_in_two_steps() {
        let (width, height) = (600u32, 4u32);
        let bytes: Vec<u8> = (0..width * height * 4).map(|i| (i * 89 % 253) as u8).collect();
        let row = width as usize * 4;
        let level = Level { start: 0, width, height, depth: 1, row, layer: row * height as usize };
        // SAFETY: the bytes are those of the level.
        let flat = unsafe { Flat::new(bytes.as_ptr(), &level, [Wrap::Clamp; 2], true) };
        let texel = 1.0 / f64::from(width);
        for (step, start) in [(1.0, 20.0), (1.0, 20.5), (0.37, 7.1), (1.9, 3.3), (-0.8, 500.2)] {
            for y in [0.3, 0.375, 0.61] {
                let (at, step) = ([start * texel, y], [step * texel, 0.0]);
                let mut fast = [0; 256];
                flat.row_of(Format::Rgba8, at, step, &mut fast);
                // A small slope takes the other way, and moves less than a part of a texel.
                let mut slow = [0; 256];
                flat.row_of(Format::Rgba8, at, [step[0], 1e-9], &mut slow);
                for (i, (a, b)) in fast.iter().zip(slow).enumerate() {
                    let near = a.to_le_bytes().iter().zip(b.to_le_bytes()).all(|(a, b)| a.abs_diff(b) <= 2);
                    assert!(near, "{start} {step:?} {y} {i}: {a:x} {b:x}");
                }
            }
        }
        // A picture in its own size keeps its bytes.
        let mut same = [0; 256];
        flat.row_of(Format::Rgba8, [10.5 * texel, 0.375], [texel, 0.0], &mut same);
        let wanted = bytes[row + 40..][..1024].as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c));
        assert!(same.iter().copied().eq(wanted));
    }

    #[test]
    fn small_texels_have_the_other_numbers() {
        let level = Level { start: 1, width: 2, height: 1, depth: 1, row: 2, layer: 2 };
        // SAFETY: the bytes are those of the level.
        let flat = unsafe { Flat::new([9u8, 51, 255].as_ptr(), &level, [Wrap::Clamp; 2], false) };
        let colors = flat.read(Format::R8, [&[0.0f32, 1.0, 0.0, 1.0].map(f32::to_bits), &[0; 4]]);
        let fifth = 51.0 * (1.0 / 255.0);
        assert_eq!(colors, [[fifth, 1.0, fifth, 1.0], [0.0; 4], [0.0; 4], [1.0; 4]]);
    }
}
