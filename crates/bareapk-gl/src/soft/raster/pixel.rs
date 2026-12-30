//! What happens to pixels after the shader: tests of depth and stencil, blending, and the store.

use super::Coverage;
use crate::device::{Blend, BlendEquation, BlendFactor, Compare, StencilOp, StencilSide};
use crate::pixels::convert::{read_texel, write_texel};
use crate::pixels::format::{Base, Class, Format};
use crate::soft::shader::code::Lanes;
use crate::soft::texture::{from_light, to_light};

/// Four numbers for one component.
pub type Floats = [f32; 4];

/// One layer of a picture that is drawn into. The memory belongs to a lock that the draw holds.
#[derive(Clone, Copy)]
pub struct Surface {
    pub at: *mut u8,
    pub format: Format,
    /// Bytes of a row.
    pub row: usize,
    /// Bytes of a pixel with all its samples.
    pub pixel: usize,
    pub base: Base,
}

// SAFETY: each thread works on its own rows.
unsafe impl Sync for Surface {}
// SAFETY: as above.
unsafe impl Send for Surface {}

impl Surface {
    /// The bytes of a sample. The place lies in the picture, because the area of a draw does.
    fn sample(&self, x: i32, y: i32, sample: usize) -> *mut u8 {
        let skip = self.row * y as usize + self.pixel * x as usize + self.format.bytes() * sample;
        // SAFETY: the sample lies in the memory of the picture.
        unsafe { self.at.add(skip) }
    }
}

/// The place of one of the four pixels.
fn place(x: i32, y: i32, i: usize) -> (i32, i32) {
    (x + (i & 1) as i32, y + (i >> 1) as i32)
}

fn holds(test: Compare, new: f32, old: f32) -> bool {
    match test {
        Compare::Never => false,
        Compare::Less => new < old,
        Compare::Equal => new == old,
        Compare::LessEqual => new <= old,
        Compare::Greater => new > old,
        Compare::NotEqual => new != old,
        Compare::GreaterEqual => new >= old,
        Compare::Always => true,
    }
}

fn changed(op: StencilOp, old: u8, reference: u8) -> u8 {
    match op {
        StencilOp::Keep => old,
        StencilOp::Zero => 0,
        StencilOp::Replace => reference,
        StencilOp::Increment => old.saturating_add(1),
        StencilOp::IncrementWrap => old.wrapping_add(1),
        StencilOp::Decrement => old.saturating_sub(1),
        StencilOp::DecrementWrap => old.wrapping_sub(1),
        StencilOp::Invert => !old,
    }
}

/// The tests of depth and stencil for one side of the shapes.
pub struct Tests {
    pub depth: Option<(Surface, Compare)>,
    pub depth_write: bool,
    pub stencil: Option<(Surface, StencilSide, u8)>,
}

impl Tests {
    /// Takes the samples that fail out of the coverage. `write` is false for a first look that changes nothing.
    pub fn run(&self, x: i32, y: i32, coverage: &mut Coverage, z: &[Floats; 4], write: bool) {
        if self.depth.is_none() && self.stencil.is_none() {
            return;
        }
        for (s, (cover, z)) in coverage.iter_mut().zip(z).enumerate() {
            for i in (0..4).filter(|i| cover[*i] != 0).collect::<Few>() {
                let (px, py) = place(x, y, i);
                let mut stencil = None;
                if let Some((surface, side, reference)) = &self.stencil {
                    // The stencil lies behind the depth in formats that have both.
                    let skip = if surface.format == Format::Depth32Stencil8 { 4 } else { 0 };
                    // SAFETY: the sample has a byte there.
                    let at = unsafe { surface.sample(px, py, s).add(skip) };
                    // SAFETY: as above, and only this thread uses the row.
                    let old = unsafe { *at };
                    let mask = side.read_mask;
                    let passes = holds(side.compare, f32::from(reference & mask), f32::from(old & mask));
                    if !passes && !write {
                        // A failed test can still change the stencil, so the pixel stays for the real test.
                        continue;
                    }
                    stencil = Some((at, old, side, *reference, passes));
                }
                let mut deep = true;
                if stencil.is_none_or(|s| s.4)
                    && let Some((surface, test)) = &self.depth
                {
                    let at = surface.sample(px, py, s);
                    // SAFETY: the sample has as many bytes as its format says, and only this thread uses the row.
                    deep = unsafe {
                        if surface.format == Format::Depth16 {
                            let new = (z[i] * 65535.0).round() as u16;
                            let old = at.cast::<u16>().read_unaligned();
                            let passes = holds(*test, f32::from(new), f32::from(old));
                            if passes && write && self.depth_write {
                                at.cast::<u16>().write_unaligned(new);
                            }
                            passes
                        } else {
                            let passes = holds(*test, z[i], at.cast::<f32>().read_unaligned());
                            if passes && write && self.depth_write {
                                at.cast::<f32>().write_unaligned(z[i]);
                            }
                            passes
                        }
                    };
                }
                let mut passes = deep;
                if let Some((at, old, side, reference, own)) = stencil {
                    passes &= own;
                    if write {
                        let op = match (own, deep) {
                            (false, _) => side.fail,
                            (true, false) => side.depth_fail,
                            (true, true) => side.pass,
                        };
                        let new = changed(op, old, reference);
                        // SAFETY: as above.
                        unsafe { *at = old & !side.write_mask | new & side.write_mask };
                    } else {
                        // Its operation for a failed depth still has to run.
                        passes = true;
                    }
                }
                if !passes {
                    cover[i] = 0;
                }
            }
        }
    }
}

/// At most four numbers, without memory of their own.
#[derive(Default)]
struct Few([usize; 4], usize);

impl FromIterator<usize> for Few {
    fn from_iter<T: IntoIterator<Item = usize>>(all: T) -> Self {
        let mut out = Self::default();
        for v in all {
            out.0[out.1 & 3] = v;
            out.1 += 1;
        }
        out
    }
}

impl IntoIterator for Few {
    type Item = usize;
    type IntoIter = std::iter::Take<std::array::IntoIter<usize, 4>>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter().take(self.1)
    }
}

/// The factor for a component.
fn factor(
    f: BlendFactor,
    c: usize,
    source: &[Floats; 4],
    target: &[Floats; 4],
    constant: &[f32; 4],
) -> Floats {
    let not = |v: Floats| v.map(|v| 1.0 - v);
    match f {
        BlendFactor::Zero => [0.0; 4],
        BlendFactor::One => [1.0; 4],
        BlendFactor::SrcColor => source[c],
        BlendFactor::OneMinusSrcColor => not(source[c]),
        BlendFactor::DstColor => target[c],
        BlendFactor::OneMinusDstColor => not(target[c]),
        BlendFactor::SrcAlpha => source[3],
        BlendFactor::OneMinusSrcAlpha => not(source[3]),
        BlendFactor::DstAlpha => target[3],
        BlendFactor::OneMinusDstAlpha => not(target[3]),
        BlendFactor::Constant => [constant[c]; 4],
        BlendFactor::OneMinusConstant => [1.0 - constant[c]; 4],
        BlendFactor::ConstantAlpha => [constant[3]; 4],
        BlendFactor::OneMinusConstantAlpha => [1.0 - constant[3]; 4],
        BlendFactor::SrcAlphaSaturate if c == 3 => [1.0; 4],
        BlendFactor::SrcAlphaSaturate => std::array::from_fn(|i| source[3][i].min(1.0 - target[3][i])),
    }
}

/// Joins new colors with those that are there. Each list has one entry for a component.
pub fn mix(blend: &Blend, source: &[Floats; 4], target: &[Floats; 4], constant: &[f32; 4]) -> [Floats; 4] {
    std::array::from_fn(|c| {
        let part = usize::from(c == 3);
        let (s, t) = (&source[c], &target[c]);
        let equation = blend.equation[part];
        if equation == BlendEquation::Min {
            return std::array::from_fn(|i| s[i].min(t[i]));
        }
        if equation == BlendEquation::Max {
            return std::array::from_fn(|i| s[i].max(t[i]));
        }
        let fs = factor(blend.source[part], c, source, target, constant);
        let ft = factor(blend.target[part], c, source, target, constant);
        std::array::from_fn(|i| {
            let (s, t) = (s[i] * fs[i], t[i] * ft[i]);
            match equation {
                BlendEquation::Subtract => s - t,
                BlendEquation::ReverseSubtract => t - s,
                _ => s + t,
            }
        })
    })
}

/// How the colors of one output are stored.
pub struct Paint {
    pub surface: Surface,
    pub blend: Option<Blend>,
    /// Components that are written: 1 is red, 8 is alpha.
    pub mask: u8,
}

/// Formats whose numbers cannot be more than 1.
fn has_limit(format: Format) -> bool {
    matches!(format, Format::R8 | Format::Rg8 | Format::Rgba8 | Format::Srgba8 | Format::Rgb10a2)
}

impl Paint {
    /// Stores the colors of four pixels. `colors` has the bits of each component.
    pub fn store(&self, x: i32, y: i32, coverage: &[Lanes], colors: &[Lanes; 4], constant: &[f32; 4]) {
        let format = self.surface.format;
        if format.class() != Class::Float {
            return self.store_whole(x, y, coverage, colors);
        }
        let mut source = colors.map(|c| c.map(f32::from_bits));
        // Fixed numbers are limited before they are blended.
        if has_limit(format) {
            source = source.map(|c| c.map(|v| v.clamp(0.0, 1.0)));
        }
        let is_plain = matches!(format, Format::Rgba8);
        let opaque = self.surface.base == Base::Rgb;
        for (s, cover) in coverage.iter().enumerate() {
            if *cover == [0; 4] {
                continue;
            }
            let mut out = source;
            if let Some(blend) = &self.blend {
                let mut target = [[0.0; 4]; 4];
                for i in (0..4).filter(|i| cover[*i] != 0) {
                    let v = self.load(x, y, s, i);
                    (0..4).for_each(|c| target[c][i] = v[c]);
                }
                if opaque {
                    target[3] = [1.0; 4];
                }
                out = mix(blend, &source, &target, constant);
            }
            if opaque {
                out[3] = [1.0; 4];
            }
            if is_plain && self.mask == 15 {
                // The common case, for which the compiler can use vectors.
                let bytes = out.map(|c| c.map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u32));
                for i in (0..4).filter(|i| cover[*i] != 0) {
                    let v = bytes[0][i] | bytes[1][i] << 8 | bytes[2][i] << 16 | bytes[3][i] << 24;
                    let (px, py) = place(x, y, i);
                    // SAFETY: the sample has four bytes, and only this thread uses the row.
                    unsafe { self.surface.sample(px, py, s).cast::<[u8; 4]>().write(v.to_le_bytes()) };
                }
                continue;
            }
            for i in (0..4).filter(|i| cover[*i] != 0) {
                let v = from_light(format, [0, 1, 2, 3].map(|c| out[c][i]));
                self.write(x, y, s, i, v);
            }
        }
    }

    fn load(&self, x: i32, y: i32, s: usize, i: usize) -> [f32; 4] {
        let (px, py) = place(x, y, i);
        let at = self.surface.sample(px, py, s);
        let format = self.surface.format;
        if format == Format::Rgba8 {
            // SAFETY: the sample has four bytes, and only this thread uses the row.
            return unsafe { at.cast::<[u8; 4]>().read() }.map(|b| f32::from(b) * (1.0 / 255.0));
        }
        // SAFETY: the sample has as many bytes as its format says.
        let bytes = unsafe { std::slice::from_raw_parts(at, format.bytes()) };
        to_light(format, read_texel(format, bytes))
    }

    fn write(&self, x: i32, y: i32, s: usize, i: usize, mut v: [u32; 4]) {
        let (px, py) = place(x, y, i);
        let at = self.surface.sample(px, py, s);
        let format = self.surface.format;
        // SAFETY: as in `load`.
        let bytes = unsafe { std::slice::from_raw_parts_mut(at, format.bytes()) };
        if self.mask != 15 {
            let old = read_texel(format, bytes);
            (0..4).filter(|c| self.mask >> c & 1 == 0).for_each(|c| v[c] = old[c]);
        }
        write_texel(format, v, bytes);
    }

    fn store_whole(&self, x: i32, y: i32, coverage: &[Lanes], colors: &[Lanes; 4]) {
        for (s, cover) in coverage.iter().enumerate() {
            for i in (0..4).filter(|i| cover[*i] != 0) {
                self.write(x, y, s, i, [0, 1, 2, 3].map(|c| colors[c][i]));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::soft::shader::code::TRUE;

    fn surface(bytes: &mut [u8], format: Format) -> Surface {
        let pixel = format.bytes();
        Surface { at: bytes.as_mut_ptr(), format, row: pixel * 2, pixel, base: Base::Rgba }
    }

    #[test]
    fn colors_are_mixed_and_masked() {
        let mut bytes = [100u8; 16];
        let half = Blend {
            source: [BlendFactor::SrcAlpha, BlendFactor::One],
            target: [BlendFactor::OneMinusSrcAlpha, BlendFactor::Zero],
            equation: [BlendEquation::Add; 2],
        };
        let mut paint = Paint { surface: surface(&mut bytes, Format::Rgba8), blend: Some(half), mask: 15 };
        let red = [1.0f32, 0.0, 0.0, 0.5].map(|v| [v.to_bits(); 4]);
        paint.store(0, 0, &[[TRUE, 0, 0, TRUE]], &red, &[0.0; 4]);
        paint.mask = 2;
        paint.blend = None;
        paint.store(0, 0, &[[0, TRUE, 0, 0]], &[[1.0f32.to_bits(); 4]; 4], &[0.0; 4]);
        assert_eq!(bytes[..8], [178, 50, 50, 128, 100, 255, 100, 100]);
        assert_eq!(bytes[8..], [100, 100, 100, 100, 178, 50, 50, 128]);
    }

    #[test]
    fn depth_and_stencil_decide_together() {
        let mut bytes = Vec::new();
        for (depth, stencil) in [(0.5f32, 1u8), (0.5, 2), (0.1, 1), (0.1, 2)] {
            bytes.extend(depth.to_le_bytes());
            bytes.extend([stencil, 0, 0, 0]);
        }
        let s = surface(&mut bytes, Format::Depth32Stencil8);
        let side = StencilSide {
            compare: Compare::Equal,
            fail: StencilOp::Zero,
            depth_fail: StencilOp::Invert,
            pass: StencilOp::Increment,
            ..StencilSide::default()
        };
        let tests = Tests { depth: Some((s, Compare::Less)), depth_write: true, stencil: Some((s, side, 1)) };
        let mut coverage = [[TRUE; 4], [0; 4], [0; 4], [0; 4]];
        tests.run(0, 0, &mut coverage, &[[0.25; 4]; 4], false);
        assert_eq!(coverage[0], [TRUE; 4]);
        tests.run(0, 0, &mut coverage, &[[0.25; 4]; 4], true);
        assert_eq!(coverage[0], [TRUE, 0, 0, 0]);
        assert_eq!([4, 12, 20, 28].map(|i| bytes[i]), [2, 0, !1, 0]);
        assert_eq!(bytes[..4], 0.25f32.to_le_bytes());
    }
}
