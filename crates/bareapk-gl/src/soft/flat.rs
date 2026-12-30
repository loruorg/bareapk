//! Reads flat textures with a byte for each number. Most textures of most apps are such ones.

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
    fn small_texels_have_the_other_numbers() {
        let level = Level { start: 1, width: 2, height: 1, depth: 1, row: 2, layer: 2 };
        // SAFETY: the bytes are those of the level.
        let flat = unsafe { Flat::new([9u8, 51, 255].as_ptr(), &level, [Wrap::Clamp; 2], false) };
        let colors = flat.read(Format::R8, [&[0.0f32, 1.0, 0.0, 1.0].map(f32::to_bits), &[0; 4]]);
        let fifth = 51.0 * (1.0 / 255.0);
        assert_eq!(colors, [[fifth, 1.0, fifth, 1.0], [0.0; 4], [0.0; 4], [1.0; 4]]);
    }
}
