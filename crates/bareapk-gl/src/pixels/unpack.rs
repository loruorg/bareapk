//! Unpacks compressed textures for back ends that cannot read them.

use super::format::Compressed;
use super::{astc, atc, etc, half, pvrtc, s3tc};

fn eight(b: &[u8]) -> [u8; 8] {
    std::array::from_fn(|i| b.get(i).copied().unwrap_or(0))
}

/// Unpacks a picture. The result has the form of [`Compressed::unpacked`], in rows without gaps. `opaque` is for the
/// format without alpha whose blocks can still have clear pixels.
pub fn unpack(c: Compressed, width: usize, height: usize, data: &[u8], srgb: bool, opaque: bool) -> Vec<u8> {
    if let Compressed::Pvr2 | Compressed::Pvr4 = c {
        return pvrtc::unpack(c == Compressed::Pvr2, width, height, data);
    }
    let (block_width, block_height, bytes) = c.block();
    let texel = c.unpacked(srgb).bytes();
    let stride = width * texel;
    let mut out = vec![0; stride * height];
    let columns = width.div_ceil(block_width);
    let mut pixels = vec![[0u8; 4]; block_width * block_height];
    for (i, block) in data.chunks_exact(bytes).enumerate().take(columns * height.div_ceil(block_height)) {
        one_block(c, block, srgb, opaque, &mut pixels);
        let (left, top) = (i % columns * block_width, i / columns * block_height);
        for y in 0..block_height.min(height - top) {
            for x in 0..block_width.min(width - left) {
                let to = (top + y) * stride + (left + x) * texel;
                out[to..to + texel].copy_from_slice(&pixels[y * block_width + x][..texel]);
            }
        }
    }
    out
}

fn one_block(c: Compressed, b: &[u8], srgb: bool, opaque: bool, out: &mut [[u8; 4]]) {
    let first = eight(b);
    let second = eight(b.get(8..).unwrap_or_default());
    let halves = |out: &mut [[u8; 4]], red: [f32; 16], green: Option<[f32; 16]>| {
        for (i, p) in out.iter_mut().enumerate() {
            let [a, b] = half::from_f32(red[i]).to_le_bytes();
            let [c, d] = green.map_or([0; 2], |g| half::from_f32(g[i]).to_le_bytes());
            *p = [a, b, c, d];
        }
    };
    match c {
        Compressed::Etc2Rgb => out.copy_from_slice(&etc::color(first, false)),
        Compressed::Etc2RgbA1 => out.copy_from_slice(&etc::color(first, true)),
        Compressed::Etc2Rgba => {
            out.copy_from_slice(&etc::color(second, false));
            out.iter_mut().zip(etc::alpha(first)).for_each(|(p, a)| p[3] = a as u8);
        }
        Compressed::EacR | Compressed::EacRSigned => {
            halves(out, etc::eleven(first, c == Compressed::EacRSigned), None);
        }
        Compressed::EacRg | Compressed::EacRgSigned => {
            let signed = c == Compressed::EacRgSigned;
            halves(out, etc::eleven(first, signed), Some(etc::eleven(second, signed)));
        }
        Compressed::Bc1 => out.copy_from_slice(&s3tc::color(first, false, !opaque)),
        Compressed::Bc2 | Compressed::Bc3 => {
            out.copy_from_slice(&s3tc::color(second, true, true));
            let alpha =
                if c == Compressed::Bc2 { s3tc::plain_alpha(first) } else { s3tc::mixed_alpha(first) };
            out.iter_mut().zip(alpha).for_each(|(p, a)| p[3] = a);
        }
        Compressed::Atc => out.copy_from_slice(&atc::color(first)),
        Compressed::AtcPlain | Compressed::AtcMixed => {
            out.copy_from_slice(&atc::color(second));
            let alpha =
                if c == Compressed::AtcPlain { s3tc::plain_alpha(first) } else { s3tc::mixed_alpha(first) };
            out.iter_mut().zip(alpha).for_each(|(p, a)| p[3] = a);
        }
        // These are whole pictures.
        Compressed::Pvr2 | Compressed::Pvr4 => {}
        Compressed::Astc(w, h) => {
            let bytes = std::array::from_fn(|i| b.get(i).copied().unwrap_or(0));
            astc::block(bytes, w as usize, h as usize, srgb, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_can_end_inside_of_a_block() {
        let red = [0x00, 0xf8, 0x00, 0xf8, 0, 0, 0, 0];
        let out = unpack(Compressed::Bc1, 5, 3, &red.repeat(2), false, false);
        assert_eq!(out, [255, 0, 0, 255].repeat(15));
        assert_eq!(unpack(Compressed::EacRg, 2, 2, &[0; 16], false, false).len(), 16);
        assert_eq!(unpack(Compressed::Astc(4, 4), 4, 4, &[], false, false), [0; 64]);
    }
}
