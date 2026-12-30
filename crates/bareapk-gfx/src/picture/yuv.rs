//! JPEG files from the pictures of cameras: `YuvImage`.

use jpeg_encoder::{ColorType, Encoder, SamplingFactor};

/// Where brightness and colours lie in the bytes. Each place is a start and the bytes of a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum YuvLayout {
    /// NV21: the brightness of every pixel, then pairs of red and blue for blocks of two by two pixels.
    Planes { luma: (usize, usize), chroma: (usize, usize) },
    /// YUY2: brightness, blue, brightness and red for two pixels.
    Packed { start: usize, row: usize },
}

/// Writes a JPEG file. `None` when there are too few bytes for the size.
pub fn encode_yuv(
    bytes: &[u8],
    layout: YuvLayout,
    (width, height): (u32, u32),
    quality: u8,
) -> Option<Vec<u8>> {
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || w > usize::from(u16::MAX) || h > usize::from(u16::MAX) {
        return None;
    }
    let mut pixels = Vec::with_capacity(w * h * 3);
    let get = |start: usize, row: usize, y: usize, x: usize| bytes.get(start + row * y + x).copied();
    for y in 0..h {
        for x in 0..w {
            let pair = x / 2 * 2;
            pixels.extend(match layout {
                YuvLayout::Planes { luma, chroma } => [
                    get(luma.0, luma.1, y, x)?,
                    get(chroma.0, chroma.1, y / 2, pair + 1)?,
                    get(chroma.0, chroma.1, y / 2, pair)?,
                ],
                YuvLayout::Packed { start, row } => [
                    get(start, row, y, x * 2)?,
                    get(start, row, y, pair * 2 + 1)?,
                    get(start, row, y, pair * 2 + 3)?,
                ],
            });
        }
    }
    let mut out = Vec::new();
    let mut encoder = Encoder::new(&mut out, quality.clamp(1, 100));
    encoder.set_sampling_factor(match layout {
        YuvLayout::Planes { .. } => SamplingFactor::R_4_2_0,
        YuvLayout::Packed { .. } => SamplingFactor::R_4_2_2,
    });
    encoder.encode(&pixels, width as u16, height as u16, ColorType::Ycbcr).ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_layouts_give_the_same_colour() {
        // Red has much more red than its brightness and less blue.
        let (y, u, v) = (76u8, 85u8, 255u8);
        let planes = [vec![y; 16 * 16], [v, u].repeat(8 * 8)].concat();
        let packed = [y, u, y, v].repeat(8 * 16);
        let layouts = [
            (&planes, YuvLayout::Planes { luma: (0, 16), chroma: (256, 16) }),
            (&packed, YuvLayout::Packed { start: 0, row: 32 }),
        ];
        for (bytes, layout) in layouts {
            let file = encode_yuv(bytes, layout, (16, 16), 95).unwrap();
            let c = super::super::decode(&file).unwrap().pixel(7, 9).unwrap();
            assert!(c.r > 0.97 && c.g < 0.03 && c.b < 0.03, "{layout:?} {c:?}");
            assert_eq!(encode_yuv(&bytes[1..], layout, (16, 16), 95), None);
        }
    }
}
