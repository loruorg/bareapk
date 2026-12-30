//! A picture in normal and in high range, as YUV from a camera, written as one JPEG file with a gain map.

use std::sync::Arc;

use super::{EncodeFormat, encode};
use crate::bitmap::{AlphaType, Bitmap, ImageInfo};
use crate::color::ColorSpace;
use crate::gain::{GainInfo, GainMap};
use crate::raster::PixelFormat;

/// Two pictures of the same size, without gaps between rows.
pub struct YuvPair<'a> {
    /// `ImageFormat.YCBCR_P010`: ten bits at the upper end of sixteen. Light first, then blue and red in turns.
    pub hdr: &'a [u8],
    pub hdr_space: ColorSpace,
    /// `ImageFormat.YUV_420_888`: light, then blue, then red.
    pub sdr: &'a [u8],
    pub sdr_space: ColorSpace,
    pub width: u32,
    pub height: u32,
}

/// Shares of red and blue in the light of a picture.
const BT601: (f32, f32) = (0.299, 0.114);
const BT709: (f32, f32) = (0.2126, 0.0722);
const BT2020: (f32, f32) = (0.2627, 0.0593);

fn rgb([y, u, v]: [f32; 3], (red, blue): (f32, f32)) -> [f32; 3] {
    let r = y + 2.0 * (1.0 - red) * v;
    let b = y + 2.0 * (1.0 - blue) * u;
    let g = (y - red * r - blue * b) / (1.0 - red - blue);
    [r, g, b].map(|v| v.clamp(0.0, 1.0))
}

/// The light of an encoded colour, with one for white.
fn light(space: &ColorSpace, rgb: [f32; 3]) -> f32 {
    let linear = rgb.map(|v| space.transfer.to_linear(v));
    (0..3).map(|i| space.to_xyz[3 + i] * linear[i]).sum()
}

impl YuvPair<'_> {
    fn sizes(&self) -> Option<(usize, usize)> {
        let (w, h) = (self.width as usize, self.height as usize);
        let is_even = w.is_multiple_of(2) && h.is_multiple_of(2) && w * h > 0;
        (is_even && self.hdr.len() >= w * h * 3 && self.sdr.len() >= w * h * 3 / 2).then_some((w, h))
    }

    fn sdr_at(&self, x: usize, y: usize) -> [f32; 3] {
        let (w, h) = (self.width as usize, self.height as usize);
        let at = y / 2 * (w / 2) + x / 2;
        let value = |i: usize| f32::from(self.sdr[i]);
        let color = |i: usize| (value(i) - 128.0) / 255.0;
        // Files in the space of displays have the shares of old television, as JPEG itself.
        let shares = if self.sdr_space.is_srgb() { BT709 } else { BT601 };
        rgb([value(y * w + x) / 255.0, color(w * h + at), color(w * h * 5 / 4 + at)], shares)
    }

    fn hdr_at(&self, x: usize, y: usize) -> [f32; 3] {
        let (w, h) = (self.width as usize, self.height as usize);
        let value = |i: usize| f32::from(u16::from_le_bytes([self.hdr[i * 2], self.hdr[i * 2 + 1]]) >> 6);
        let at = w * h + y / 2 * w + x / 2 * 2;
        let color = |i: usize| (value(i) - 512.0) / 896.0;
        rgb([(value(y * w + x) - 64.0) / 876.0, color(at), color(at + 1)], BT2020)
    }

    /// How much brighter the parts of the second picture are, in blocks.
    fn map(&self, (w, h): (usize, usize)) -> Option<GainMap> {
        const BLOCK: usize = 4;
        let most = self.hdr_space.headroom();
        let (mw, mh) = (w.div_ceil(BLOCK), h.div_ceil(BLOCK));
        let mut bytes = Vec::with_capacity(mw * mh);
        for y in (0..h).step_by(BLOCK) {
            for x in (0..w).step_by(BLOCK) {
                let (mut sdr, mut hdr) = (0.0, 0.0);
                for y in y..(y + BLOCK).min(h) {
                    for x in x..(x + BLOCK).min(w) {
                        sdr += light(&self.sdr_space, self.sdr_at(x, y));
                        hdr += light(&self.hdr_space, self.hdr_at(x, y));
                    }
                }
                let ratio = if sdr > 0.0 { (hdr / sdr).clamp(1.0, most) } else { 1.0 };
                bytes.push((ratio.ln() / most.ln() * 255.0).round() as u8);
            }
        }
        let info = ImageInfo::rgba(mw as u32, mh as u32).with_format(PixelFormat::Alpha8);
        let numbers = GainInfo { ratio_max: [most; 3], display_hdr: most, ..GainInfo::default() };
        Some(GainMap::new(Some(Bitmap::from_bytes(info, &bytes)?), numbers))
    }

    /// The file. `None` when the bytes are too few or a side is odd.
    pub fn encode(&self, quality: u8) -> Option<Vec<u8>> {
        let (w, h) = self.sizes()?;
        let places = (0..h).flat_map(|y| (0..w).map(move |x| (x, y)));
        let bytes: Vec<u8> = places
            .flat_map(|(x, y)| {
                let [r, g, b] = self.sdr_at(x, y).map(|v| (v * 255.0).round() as u8);
                [r, g, b, 255]
            })
            .collect();
        let info = ImageInfo {
            alpha: AlphaType::Opaque,
            space: self.sdr_space,
            ..ImageInfo::rgba(self.width, self.height)
        };
        let base = Bitmap::from_bytes(info, &bytes)?.with_gain(Some(Arc::new(self.map((w, h))?)));
        let mut out = Vec::new();
        encode(&base, EncodeFormat::Jpeg(quality), &mut out).then_some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Transfer;
    use crate::picture::{DecodeOptions, decode_with};

    #[test]
    fn the_map_has_the_ratio_of_both() {
        let (w, h) = (16u32, 8u32);
        let count = (w * h) as usize;
        // Gray at half of the range, and the light of the high range at its upper end.
        let sdr = vec![128u8; count * 3 / 2];
        let word = |v: u16| (v << 6).to_le_bytes();
        let hdr: Vec<u8> = (0..count * 3 / 2).flat_map(|i| word(if i < count { 940 } else { 512 })).collect();
        let hdr_space = ColorSpace { transfer: Transfer::HLG_CURVE, to_xyz: ColorSpace::BT2020.to_xyz };
        let pair =
            YuvPair { hdr: &hdr, hdr_space, sdr: &sdr, sdr_space: ColorSpace::SRGB, width: w, height: h };
        let file = pair.encode(95).unwrap();
        let b = decode_with(&file, &DecodeOptions::default()).unwrap();
        assert_eq!((b.width(), b.height()), (w, h));
        let near = |v: f32, wanted: f32| (v - wanted).abs() < 0.02;
        assert!(near(b.pixel(3, 3).unwrap().g, 0.5));
        let gain = b.gain.unwrap();
        assert!(near(gain.info().display_hdr, 1000.0 / 203.0));
        let map = gain.bitmap().unwrap();
        // The ratio is larger than what a display shows, so the map is full.
        assert!(near(map.pixel(1, 1).unwrap().a, 1.0));
        assert!(YuvPair { width: 15, ..pair }.encode(95).is_none());
    }
}
