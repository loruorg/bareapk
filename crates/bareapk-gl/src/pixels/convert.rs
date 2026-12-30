//! Brings pixels from the form that the app has into the form of a texture, and back.

use super::format::{Base, Class, Format, Internal};
use super::half;
use crate::gl;

/// The numbers of one pixel. Their type is that of [`Class`]: floats, or whole numbers as their bits.
type Pixel = [u32; 4];

/// The form of pixels in the memory of the app.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Outside {
    pub format: u32,
    pub ty: u32,
}

impl Outside {
    /// How many numbers a pixel has.
    pub fn components(self) -> usize {
        match self.format {
            gl::RED
            | gl::RED_INTEGER
            | gl::LUMINANCE
            | gl::ALPHA
            | gl::DEPTH_COMPONENT
            | gl::STENCIL_INDEX => 1,
            gl::RG | gl::RG_INTEGER | gl::LUMINANCE_ALPHA | gl::DEPTH_STENCIL => 2,
            gl::RGB | gl::RGB_INTEGER | gl::SRGB_EXT => 3,
            _ => 4,
        }
    }

    /// Bytes of a pixel. 0 for a type that does not exist.
    pub fn bytes(self) -> usize {
        match self.ty {
            gl::UNSIGNED_BYTE | gl::BYTE => self.components(),
            gl::UNSIGNED_SHORT | gl::SHORT | gl::HALF_FLOAT | gl::HALF_FLOAT_OES => 2 * self.components(),
            gl::UNSIGNED_INT | gl::INT | gl::FLOAT => 4 * self.components(),
            gl::UNSIGNED_SHORT_5_6_5 | gl::UNSIGNED_SHORT_4_4_4_4 | gl::UNSIGNED_SHORT_5_5_5_1 => 2,
            gl::UNSIGNED_INT_2_10_10_10_REV | gl::UNSIGNED_INT_10F_11F_11F_REV => 4,
            gl::UNSIGNED_INT_5_9_9_9_REV | gl::UNSIGNED_INT_24_8 => 4,
            gl::FLOAT_32_UNSIGNED_INT_24_8_REV => 8,
            _ => 0,
        }
    }

    /// Bytes of one number, for the order of the bytes and the alignment.
    pub fn unit(self) -> usize {
        match self.ty {
            gl::UNSIGNED_BYTE | gl::BYTE => 1,
            gl::UNSIGNED_SHORT | gl::SHORT | gl::HALF_FLOAT | gl::HALF_FLOAT_OES => 2,
            gl::UNSIGNED_SHORT_5_6_5 | gl::UNSIGNED_SHORT_4_4_4_4 | gl::UNSIGNED_SHORT_5_5_5_1 => 2,
            _ => 4,
        }
    }

    fn is_integer(self) -> bool {
        matches!(self.format, gl::RED_INTEGER | gl::RG_INTEGER | gl::RGB_INTEGER | gl::RGBA_INTEGER)
    }
}

fn float(v: f32) -> u32 {
    v.to_bits()
}

fn of(bits: u32) -> f32 {
    f32::from_bits(bits)
}

fn unorm(v: u32, bits: u32) -> u32 {
    float(v as f32 / ((1u64 << bits) - 1) as f32)
}

fn snorm(v: i32, bits: u32) -> u32 {
    float((v as f32 / ((1u64 << (bits - 1)) - 1) as f32).max(-1.0))
}

fn to_unorm(v: u32, bits: u32) -> u32 {
    let most = ((1u64 << bits) - 1) as f64;
    (f64::from(of(v).clamp(0.0, 1.0)) * most).round_ties_even() as u32
}

fn to_snorm(v: u32, bits: u32) -> i32 {
    let most = ((1u64 << (bits - 1)) - 1) as f64;
    (f64::from(of(v).clamp(-1.0, 1.0)) * most).round_ties_even() as i32
}

pub fn from_srgb(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

pub fn to_srgb(v: f32) -> f32 {
    if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[2 * i], b[2 * i + 1]])
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]])
}

/// Reads a pixel of the app. Numbers that it lacks are 0, and alpha is 1.
fn read_outside(o: Outside, b: &[u8]) -> Pixel {
    let integer = o.is_integer();
    let one = if integer { 1 } else { float(1.0) };
    let mut v = [0, 0, 0, one];
    match o.ty {
        gl::UNSIGNED_SHORT_5_6_5 => {
            let p = u32::from(u16_at(b, 0));
            v = [unorm(p >> 11, 5), unorm(p >> 5 & 63, 6), unorm(p & 31, 5), one];
        }
        gl::UNSIGNED_SHORT_4_4_4_4 => {
            let p = u32::from(u16_at(b, 0));
            v = [12, 8, 4, 0].map(|s| unorm(p >> s & 15, 4));
        }
        gl::UNSIGNED_SHORT_5_5_5_1 => {
            let p = u32::from(u16_at(b, 0));
            v = [unorm(p >> 11, 5), unorm(p >> 6 & 31, 5), unorm(p >> 1 & 31, 5), unorm(p & 1, 1)];
        }
        gl::UNSIGNED_INT_2_10_10_10_REV => {
            let p = u32_at(b, 0);
            let parts = [p & 1023, p >> 10 & 1023, p >> 20 & 1023, p >> 30];
            v = if integer {
                parts
            } else {
                [unorm(parts[0], 10), unorm(parts[1], 10), unorm(parts[2], 10), unorm(parts[3], 2)]
            };
        }
        gl::UNSIGNED_INT_10F_11F_11F_REV => {
            v[..3].copy_from_slice(&half::unpack_11_11_10(u32_at(b, 0)).map(float))
        }
        gl::UNSIGNED_INT_5_9_9_9_REV => {
            v[..3].copy_from_slice(&half::unpack_9_9_9_5(u32_at(b, 0)).map(float))
        }
        gl::UNSIGNED_INT_24_8 => {
            let p = u32_at(b, 0);
            v = [unorm(p >> 8, 24), p & 255, 0, one];
        }
        gl::FLOAT_32_UNSIGNED_INT_24_8_REV => v = [u32_at(b, 0), u32_at(b, 1) & 255, 0, one],
        _ => {
            let count = o.components();
            for (i, to) in v[..count].iter_mut().enumerate() {
                *to = match (o.ty, integer) {
                    (gl::UNSIGNED_BYTE, true) => b[i].into(),
                    (gl::UNSIGNED_BYTE, false) if o.format == gl::STENCIL_INDEX => b[i].into(),
                    (gl::UNSIGNED_BYTE, false) => unorm(b[i].into(), 8),
                    (gl::BYTE, true) => i32::from(b[i] as i8) as u32,
                    (gl::BYTE, false) => snorm((b[i] as i8).into(), 8),
                    (gl::UNSIGNED_SHORT, true) => u16_at(b, i).into(),
                    (gl::UNSIGNED_SHORT, false) => unorm(u16_at(b, i).into(), 16),
                    (gl::SHORT, true) => i32::from(u16_at(b, i) as i16) as u32,
                    (gl::SHORT, false) => snorm((u16_at(b, i) as i16).into(), 16),
                    (gl::UNSIGNED_INT, false) => {
                        float((f64::from(u32_at(b, i)) / f64::from(u32::MAX)) as f32)
                    }
                    (gl::HALF_FLOAT | gl::HALF_FLOAT_OES, _) => float(half::to_f32(u16_at(b, i))),
                    _ => u32_at(b, i),
                };
            }
        }
    }
    match o.format {
        gl::BGRA_EXT => [v[2], v[1], v[0], v[3]],
        // The numbers of these formats stand in the first places of the texture.
        gl::ALPHA | gl::LUMINANCE => [v[0], 0, 0, one],
        _ => v,
    }
}

/// Writes the numbers of a pixel in the form of the app.
fn write_outside(o: Outside, v: Pixel, b: &mut [u8]) {
    let v = if o.format == gl::BGRA_EXT { [v[2], v[1], v[0], v[3]] } else { v };
    let integer = o.is_integer();
    let word = |p: u32, b: &mut [u8]| b[..4].copy_from_slice(&p.to_le_bytes());
    let short = |p: u32, b: &mut [u8]| b[..2].copy_from_slice(&(p as u16).to_le_bytes());
    match o.ty {
        gl::UNSIGNED_SHORT_5_6_5 => {
            short(to_unorm(v[0], 5) << 11 | to_unorm(v[1], 6) << 5 | to_unorm(v[2], 5), b)
        }
        gl::UNSIGNED_SHORT_4_4_4_4 => {
            short(v.iter().fold(0, |p, c| p << 4 | to_unorm(*c, 4)), b);
        }
        gl::UNSIGNED_SHORT_5_5_5_1 => {
            let [r, g, blue] = [v[0], v[1], v[2]].map(|c| to_unorm(c, 5));
            short(r << 11 | g << 6 | blue << 1 | to_unorm(v[3], 1), b);
        }
        gl::UNSIGNED_INT_2_10_10_10_REV => {
            let p = if integer {
                [v[0].min(1023), v[1].min(1023), v[2].min(1023), v[3].min(3)]
            } else {
                [to_unorm(v[0], 10), to_unorm(v[1], 10), to_unorm(v[2], 10), to_unorm(v[3], 2)]
            };
            word(p[0] | p[1] << 10 | p[2] << 20 | p[3] << 30, b);
        }
        gl::UNSIGNED_INT_10F_11F_11F_REV => word(half::pack_11_11_10([v[0], v[1], v[2]].map(of)), b),
        gl::UNSIGNED_INT_5_9_9_9_REV => word(half::pack_9_9_9_5([v[0], v[1], v[2]].map(of)), b),
        gl::UNSIGNED_INT_24_8 => word(to_unorm(v[0], 24) << 8 | v[1] & 255, b),
        gl::FLOAT_32_UNSIGNED_INT_24_8_REV => {
            word(v[0], b);
            word(v[1] & 255, &mut b[4..]);
        }
        _ => {
            let unit = o.unit();
            let stencil = o.format == gl::STENCIL_INDEX;
            for (v, b) in v[..o.components()].iter().zip(b.chunks_exact_mut(unit)) {
                match (o.ty, integer || stencil) {
                    (gl::UNSIGNED_BYTE, true) => b[0] = (*v).min(255) as u8,
                    (gl::UNSIGNED_BYTE, false) => b[0] = to_unorm(*v, 8) as u8,
                    (gl::BYTE, true) => b[0] = (*v as i32).clamp(-128, 127) as u8,
                    (gl::BYTE, false) => b[0] = to_snorm(*v, 8) as u8,
                    (gl::UNSIGNED_SHORT, true) => short((*v).min(65535), b),
                    (gl::UNSIGNED_SHORT, false) => short(to_unorm(*v, 16), b),
                    (gl::SHORT, true) => short((*v as i32).clamp(-32768, 32767) as u32, b),
                    (gl::SHORT, false) => short(to_snorm(*v, 16) as u32, b),
                    (gl::HALF_FLOAT | gl::HALF_FLOAT_OES, _) => short(half::from_f32(of(*v)).into(), b),
                    (gl::UNSIGNED_INT, false) => {
                        word((f64::from(of(*v).clamp(0.0, 1.0)) * f64::from(u32::MAX)).round() as u32, b);
                    }
                    _ => word(*v, b),
                }
            }
        }
    }
}

/// Reads a texel. sRGB numbers stay as they are.
pub fn read_texel(f: Format, b: &[u8]) -> Pixel {
    use Format as F;
    let one = if matches!(f.class(), Class::Float) { float(1.0) } else { 1 };
    let mut v = [0, 0, 0, one];
    let count = f.components();
    match f {
        F::R8 | F::Rg8 | F::Rgba8 | F::Srgba8 => {
            v.iter_mut().zip(b).take(count).for_each(|(v, b)| *v = unorm((*b).into(), 8));
        }
        F::R8Snorm | F::Rg8Snorm | F::Rgba8Snorm => {
            v.iter_mut().zip(b).take(count).for_each(|(v, b)| *v = snorm((*b as i8).into(), 8));
        }
        F::R8Uint | F::Rg8Uint | F::Rgba8Uint | F::Stencil8 => {
            v.iter_mut().zip(b).take(count).for_each(|(v, b)| *v = (*b).into());
        }
        F::R8Sint | F::Rg8Sint | F::Rgba8Sint => {
            v.iter_mut().zip(b).take(count).for_each(|(v, b)| *v = i32::from(*b as i8) as u32);
        }
        F::R16Uint | F::Rg16Uint | F::Rgba16Uint => (0..count).for_each(|i| v[i] = u16_at(b, i).into()),
        F::R16Sint | F::Rg16Sint | F::Rgba16Sint => {
            (0..count).for_each(|i| v[i] = i32::from(u16_at(b, i) as i16) as u32);
        }
        F::R16Float | F::Rg16Float | F::Rgba16Float => {
            (0..count).for_each(|i| v[i] = float(half::to_f32(u16_at(b, i))));
        }
        F::Rgb10a2 => {
            let p = u32_at(b, 0);
            v = [
                unorm(p & 1023, 10),
                unorm(p >> 10 & 1023, 10),
                unorm(p >> 20 & 1023, 10),
                unorm(p >> 30, 2),
            ];
        }
        F::Rgb10a2Uint => {
            let p = u32_at(b, 0);
            v = [p & 1023, p >> 10 & 1023, p >> 20 & 1023, p >> 30];
        }
        F::Rg11b10Float => v[..3].copy_from_slice(&half::unpack_11_11_10(u32_at(b, 0)).map(float)),
        F::Rgb9e5 => v[..3].copy_from_slice(&half::unpack_9_9_9_5(u32_at(b, 0)).map(float)),
        F::Depth16 => v[0] = unorm(u16_at(b, 0).into(), 16),
        F::Compressed(_) => {}
        _ => (0..count).for_each(|i| v[i] = u32_at(b, i)),
    }
    v
}

pub fn write_texel(f: Format, v: Pixel, b: &mut [u8]) {
    use Format as F;
    let count = f.components();
    let word = |p: u32, b: &mut [u8]| b[..4].copy_from_slice(&p.to_le_bytes());
    let shorts = |b: &mut [u8], g: &dyn Fn(u32) -> u16| {
        v[..count].iter().zip(b.as_chunks_mut::<2>().0).for_each(|(v, b)| *b = g(*v).to_le_bytes());
    };
    match f {
        F::R8 | F::Rg8 | F::Rgba8 | F::Srgba8 => {
            v[..count].iter().zip(b).for_each(|(v, b)| *b = to_unorm(*v, 8) as u8);
        }
        F::R8Snorm | F::Rg8Snorm | F::Rgba8Snorm => {
            v[..count].iter().zip(b).for_each(|(v, b)| *b = to_snorm(*v, 8) as u8);
        }
        F::R8Uint | F::Rg8Uint | F::Rgba8Uint | F::Stencil8 | F::R8Sint | F::Rg8Sint | F::Rgba8Sint => {
            v[..count].iter().zip(b).for_each(|(v, b)| *b = *v as u8);
        }
        F::R16Uint | F::Rg16Uint | F::Rgba16Uint | F::R16Sint | F::Rg16Sint | F::Rgba16Sint => {
            shorts(b, &|v| v as u16);
        }
        F::R16Float | F::Rg16Float | F::Rgba16Float => shorts(b, &|v| half::from_f32(of(v))),
        F::Rgb10a2 => {
            let [r, g, blue] = [v[0], v[1], v[2]].map(|c| to_unorm(c, 10));
            word(r | g << 10 | blue << 20 | to_unorm(v[3], 2) << 30, b);
        }
        F::Rgb10a2Uint => word(v[0] & 1023 | (v[1] & 1023) << 10 | (v[2] & 1023) << 20 | v[3] << 30, b),
        F::Rg11b10Float => word(half::pack_11_11_10([v[0], v[1], v[2]].map(of)), b),
        F::Rgb9e5 => word(half::pack_9_9_9_5([v[0], v[1], v[2]].map(of)), b),
        F::Depth16 => b[..2].copy_from_slice(&(to_unorm(v[0], 16) as u16).to_le_bytes()),
        F::Compressed(_) => {}
        _ => v[..count].iter().zip(b.as_chunks_mut::<4>().0).for_each(|(v, b)| *b = v.to_le_bytes()),
    }
}

/// Whether the pixels of the app can be copied into the texture as they are.
fn is_same(o: Outside, i: &Internal) -> bool {
    let f = i.format;
    let floats = |bytes: usize| o.bytes() == f.bytes() && o.unit() == bytes;
    match o.ty {
        gl::UNSIGNED_BYTE => {
            let plain = matches!(f, Format::R8 | Format::Rg8 | Format::Rgba8 | Format::Srgba8);
            let whole = matches!(f, Format::R8Uint | Format::Rg8Uint | Format::Rgba8Uint | Format::Stencil8);
            (plain || whole) && o.format != gl::BGRA_EXT && o.components() == f.components()
        }
        gl::BYTE => o.components() == f.components() && f.bytes() == f.components(),
        gl::HALF_FLOAT | gl::HALF_FLOAT_OES => {
            floats(2) && matches!(f, Format::R16Float | Format::Rg16Float | Format::Rgba16Float)
        }
        gl::FLOAT => {
            floats(4)
                && matches!(f, Format::R32Float | Format::Rg32Float | Format::Rgba32Float | Format::Depth32)
        }
        gl::UNSIGNED_INT => o.is_integer() && floats(4),
        gl::INT => floats(4),
        gl::UNSIGNED_SHORT => (o.is_integer() || f == Format::Depth16) && floats(2),
        gl::SHORT => o.is_integer() && floats(2),
        gl::UNSIGNED_INT_2_10_10_10_REV => {
            f.bytes() == 4 && matches!(f, Format::Rgb10a2 | Format::Rgb10a2Uint)
        }
        gl::UNSIGNED_INT_10F_11F_11F_REV => f == Format::Rg11b10Float,
        gl::UNSIGNED_INT_5_9_9_9_REV => f == Format::Rgb9e5,
        _ => false,
    }
}

/// Converts one row of pixels of the app to texels.
pub fn row_in(o: Outside, i: &Internal, from: &[u8], to: &mut [u8]) {
    if is_same(o, i) {
        to.copy_from_slice(&from[..to.len()]);
        return;
    }
    let eight = matches!(i.format, Format::Rgba8 | Format::Srgba8);
    match (o.format, o.ty) {
        (gl::RGB, gl::UNSIGNED_BYTE) if eight => {
            let pixels = from.as_chunks::<3>().0.iter().zip(to.as_chunks_mut::<4>().0);
            pixels.for_each(|(f, t)| *t = [f[0], f[1], f[2], 255]);
        }
        (gl::BGRA_EXT, gl::UNSIGNED_BYTE) if eight => {
            let pixels = from.as_chunks::<4>().0.iter().zip(to.as_chunks_mut::<4>().0);
            pixels.for_each(|(f, t)| *t = [f[2], f[1], f[0], f[3]]);
        }
        (gl::RGB, gl::UNSIGNED_SHORT_5_6_5) if eight => {
            for (f, t) in from.as_chunks::<2>().0.iter().zip(to.as_chunks_mut::<4>().0) {
                let p = u16::from_le_bytes(*f);
                let (r, g, b) = ((p >> 11) as u8, (p >> 5 & 63) as u8, (p & 31) as u8);
                *t = [r << 3 | r >> 2, g << 2 | g >> 4, b << 3 | b >> 2, 255];
            }
        }
        (gl::RGBA, gl::UNSIGNED_SHORT_4_4_4_4) if eight => {
            for (f, t) in from.as_chunks::<2>().0.iter().zip(to.as_chunks_mut::<4>().0) {
                let p = u16::from_le_bytes(*f);
                *t = [12, 8, 4, 0].map(|s| (p >> s & 15) as u8 * 17);
            }
        }
        _ => {
            let (size, texel) = (o.bytes(), i.format.bytes());
            if size == 0 || texel == 0 {
                return;
            }
            for (f, t) in from.chunks_exact(size).zip(to.chunks_exact_mut(texel)) {
                let mut v = read_outside(o, f);
                if matches!(i.base, Base::Rgb) {
                    v[3] = if i.format.class() == Class::Float { float(1.0) } else { 1 };
                }
                write_texel(i.format, v, t);
            }
        }
    }
}

/// Converts one row of texels to pixels of the app.
pub fn row_out(o: Outside, i: &Internal, from: &[u8], to: &mut [u8]) {
    if is_same(o, i) && !(i.base == Base::Rgb && o.components() == 4) {
        to.copy_from_slice(&from[..to.len()]);
        return;
    }
    let (size, texel) = (o.bytes(), i.format.bytes());
    if size == 0 || texel == 0 {
        return;
    }
    let one = if i.format.class() == Class::Float { float(1.0) } else { 1 };
    for (f, t) in from.chunks_exact(texel).zip(to.chunks_exact_mut(size)) {
        let v = read_texel(i.format, f);
        let v = match i.base {
            Base::Rgb => [v[0], v[1], v[2], one],
            Base::Luminance => [v[0], v[0], v[0], one],
            Base::LuminanceAlpha => [v[0], v[0], v[0], v[1]],
            Base::Alpha => [0, 0, 0, v[0]],
            _ => v,
        };
        // A program that asks for whole numbers of the other sign gets them within the limits.
        let v = match (i.format.class(), o.ty) {
            (Class::Int, gl::UNSIGNED_INT | gl::UNSIGNED_SHORT | gl::UNSIGNED_BYTE) => {
                v.map(|v| (v as i32).max(0) as u32)
            }
            (Class::Uint, gl::INT | gl::SHORT | gl::BYTE) => v.map(|v| v.min(i32::MAX as u32)),
            _ => v,
        };
        write_outside(o, v, t);
    }
}

#[cfg(test)]
mod tests {
    use super::super::format::find;
    use super::*;

    fn through(format: u32, ty: u32, internal: u32, pixel: &[u8]) -> Vec<u8> {
        let (o, i) = (Outside { format, ty }, find(internal).unwrap());
        assert_eq!(o.bytes(), pixel.len());
        let mut texel = vec![0; i.format.bytes()];
        row_in(o, &i, pixel, &mut texel);
        texel
    }

    #[test]
    fn common_pixels_become_texels() {
        assert_eq!(through(gl::RGB, gl::UNSIGNED_BYTE, gl::RGB8, &[1, 2, 3]), [1, 2, 3, 255]);
        assert_eq!(through(gl::RGB, gl::UNSIGNED_SHORT_5_6_5, gl::RGB565, &[0x1f, 0xf8]), [255, 0, 255, 255]);
        assert_eq!(
            through(gl::RGBA, gl::UNSIGNED_SHORT_4_4_4_4, gl::RGBA4, &[0x4f, 0x12]),
            [17, 34, 68, 255]
        );
        assert_eq!(through(gl::RGBA, gl::UNSIGNED_SHORT_5_5_5_1, gl::RGB5_A1, &[1, 0xf8]), [255, 0, 0, 255]);
        assert_eq!(through(gl::ALPHA, gl::UNSIGNED_BYTE, gl::ALPHA8_OES, &[7]), [7]);
        assert_eq!(through(gl::BGRA_EXT, gl::UNSIGNED_BYTE, gl::BGRA8_EXT, &[1, 2, 3, 4]), [3, 2, 1, 4]);
        assert_eq!(through(gl::RGBA, gl::UNSIGNED_BYTE, gl::RGBA4, &[1, 2, 3, 4]), [1, 2, 3, 4]);
        let one = 1.0f32.to_le_bytes();
        assert_eq!(through(gl::RED, gl::FLOAT, gl::R16F, &one), [0, 0x3c]);
        assert_eq!(
            through(gl::DEPTH_STENCIL, gl::UNSIGNED_INT_24_8, gl::DEPTH24_STENCIL8, &[9, 255, 255, 255]),
            [0, 0, 0x80, 0x3f, 9, 0, 0, 0]
        );
    }

    #[test]
    fn texels_come_back() {
        let pairs = [
            (gl::RGBA, gl::UNSIGNED_BYTE, gl::RGBA8, 4),
            (gl::RGBA, gl::FLOAT, gl::RGBA32F, 16),
            (gl::RGBA, gl::HALF_FLOAT, gl::RGBA16F, 8),
            (gl::RGBA_INTEGER, gl::UNSIGNED_INT, gl::RGBA32UI, 16),
            (gl::RGBA_INTEGER, gl::INT, gl::RGBA8I, 16),
            (gl::RGBA, gl::UNSIGNED_INT_2_10_10_10_REV, gl::RGB10_A2, 4),
            (gl::RGB, gl::UNSIGNED_INT_10F_11F_11F_REV, gl::R11F_G11F_B10F, 4),
            (gl::RG, gl::UNSIGNED_BYTE, gl::RG8, 2),
        ];
        for (format, ty, internal, size) in pairs {
            let o = Outside { format, ty };
            let pixel: Vec<u8> = if internal == gl::RGBA8I {
                [1i32, -2, 100, -128].iter().flat_map(|v| v.to_le_bytes()).collect()
            } else {
                (0..size).map(|i| [0x11, 0x22, 0x33, 0x3c][i % 4]).collect()
            };
            let texel = through(format, ty, internal, &pixel);
            let mut back = vec![0; size];
            row_out(o, &find(internal).unwrap(), &texel, &mut back);
            assert_eq!(back, pixel, "{internal:#x}");
        }
        let mut out = [0; 4];
        let o = Outside { format: gl::RGBA, ty: gl::UNSIGNED_BYTE };
        row_out(o, &find(gl::RGB8).unwrap(), &[1, 2, 3, 4], &mut out);
        assert_eq!(out, [1, 2, 3, 255]);
    }
}
