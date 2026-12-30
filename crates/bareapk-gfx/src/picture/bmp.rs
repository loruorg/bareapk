//! BMP files, also without their file header, as they are in icon files.

use super::{Depth, FileFormat, Flaw, PictureError, PictureInfo, Pixels, Raw};
use crate::color::ColorSpace;

fn broken(e: &str) -> PictureError {
    PictureError::Broken(FileFormat::Bmp, e.into())
}

fn u16_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u16::from_le_bytes(b.get(at..at.checked_add(2)?)?.try_into().ok()?).into())
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

/// What the header says.
struct Header {
    width: u32,
    height: u32,
    /// The first row in the file is the upper one.
    top_down: bool,
    bits: u32,
    compression: u32,
    /// Which bits belong to red, green, blue and alpha.
    masks: [u32; 4],
    palette: Vec<[u8; 3]>,
    pixels: usize,
}

impl Header {
    /// The bytes of a row without compression.
    fn stride(&self) -> usize {
        (self.width as usize * self.bits as usize).div_ceil(32) * 4
    }
}

const NONE: u32 = 0;
const RLE8: u32 = 1;
const RLE4: u32 = 2;
const FIELDS: u32 = 3;
const ALPHA_FIELDS: u32 = 6;

impl Header {
    /// `start` is the place of the information header. `pixels` is where the pixels start, or `None` when they
    /// follow the palette.
    fn new(b: &[u8], start: usize, pixels: Option<usize>) -> Option<Header> {
        let size = u32_at(b, start)? as usize;
        let old = size == 12;
        if !old && size < 16 {
            return None;
        }
        let (width, height, bits) = if old {
            (u16_at(b, start + 4)? as i32, u16_at(b, start + 6)? as i32, u16_at(b, start + 10)?)
        } else {
            (u32_at(b, start + 4)? as i32, u32_at(b, start + 8)? as i32, u16_at(b, start + 14)?)
        };
        let compression = if size >= 20 { u32_at(b, start + 16)? } else { NONE };
        let used = if size >= 36 { u32_at(b, start + 32)? } else { 0 };
        let mut after = start + size;
        let mut masks = match bits {
            16 => [0x7c00, 0x3e0, 0x1f, 0],
            _ => [0xff_0000, 0xff00, 0xff, 0],
        };
        if compression == FIELDS || compression == ALPHA_FIELDS {
            // Later versions have the masks inside of the header, at the same place.
            let count = if compression == ALPHA_FIELDS || size >= 56 { 4 } else { 3 };
            for (i, m) in masks.iter_mut().enumerate().take(count) {
                *m = u32_at(b, start + 40 + i * 4)?;
            }
            if size == 40 {
                after += count * 4;
            }
        }
        let mut palette = Vec::new();
        if bits <= 8 {
            let count = if used == 0 || used > 256 { 1usize << bits } else { used as usize };
            let entry = if old { 3 } else { 4 };
            for i in 0..count {
                // A short palette is filled with black.
                let c = b.get(after + i * entry..after + i * entry + 3).unwrap_or(&[0; 3]);
                palette.push([c[2], c[1], c[0]]);
            }
            after += count * entry;
        }
        Some(Header {
            width: u32::try_from(width).ok()?,
            height: height.unsigned_abs(),
            top_down: height < 0,
            bits,
            compression,
            masks,
            palette,
            pixels: pixels.filter(|p| *p >= start + size).unwrap_or(after),
        })
    }

    fn of_file(b: &[u8]) -> Option<Header> {
        Header::new(b, 14, Some(u32_at(b, 10)? as usize))
    }
}

pub(super) fn info(b: &[u8]) -> Result<PictureInfo, PictureError> {
    let h = Header::of_file(b).ok_or_else(|| broken("the header is too short"))?;
    Ok(PictureInfo {
        format: FileFormat::Bmp,
        width: h.width,
        height: h.height,
        has_alpha: h.masks[3] != 0,
        depth: Depth::Eight,
        gray: false,
        space: ColorSpace::SRGB,
        animated: false,
    })
}

pub(super) fn decode(b: &[u8]) -> Result<Raw, PictureError> {
    let h = Header::of_file(b).ok_or_else(|| broken("the header is too short"))?;
    let has_alpha = h.masks[3] != 0;
    let pixels = pixels(b, &h)?;
    // Runs end with a mark, so only rows of a known size show that something is missing.
    let is_plain = matches!(h.compression, NONE | FIELDS | ALPHA_FIELDS);
    let is_cut = is_plain && b.len() < h.pixels + h.stride() * h.height as usize;
    Ok(Raw {
        width: h.width,
        height: h.height,
        pixels: Pixels::Bytes(pixels),
        has_alpha,
        space: ColorSpace::SRGB,
        flaw: is_cut.then_some(Flaw::Incomplete),
    })
}

/// A picture in an icon file: twice the height, with a mask of one bit in the lower half.
pub(super) fn decode_icon(b: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut h = Header::new(b, 0, None)?;
    h.height /= 2;
    if h.width == 0 || h.height == 0 || h.width > 1024 || h.height > 1024 {
        return None;
    }
    if h.bits == 32 {
        h.masks[3] = 0xff00_0000;
    }
    let mut out = pixels(b, &h).ok()?;
    let has_alpha = h.bits == 32 && out.as_chunks::<4>().0.iter().any(|p| p[3] != 0);
    if !has_alpha {
        let mask = h.pixels + h.stride() * h.height as usize;
        let mask_row = (h.width as usize).div_ceil(32) * 4;
        for y in 0..h.height as usize {
            for x in 0..h.width as usize {
                let at = mask + (h.height as usize - 1 - y) * mask_row + x / 8;
                let hidden = b.get(at).is_some_and(|v| v >> (7 - x % 8) & 1 == 1);
                out[(y * h.width as usize + x) * 4 + 3] = if hidden { 0 } else { 255 };
            }
        }
    }
    Some((h.width, h.height, out))
}

/// Shift and width of a mask, to bring its value to eight bits.
fn channel(v: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let max = mask >> shift;
    (((v & mask) >> shift) as u64 * 255 / max as u64) as u8
}

fn pixels(b: &[u8], h: &Header) -> Result<Vec<u8>, PictureError> {
    let (w, height) = (h.width as usize, h.height as usize);
    if w as u64 * height as u64 > 1 << 29 {
        return Err(PictureError::TooLarge(h.width, h.height));
    }
    let src = b.get(h.pixels..).ok_or_else(|| broken("there are no pixels"))?;
    let mut out = vec![0u8; w * height * 4];
    let row_at = |y: usize| if h.top_down { y } else { height - 1 - y };
    if h.compression == RLE8 || h.compression == RLE4 {
        run_lengths(src, h, &mut out);
        return Ok(out);
    }
    if !matches!(h.compression, NONE | FIELDS | ALPHA_FIELDS) {
        return Err(PictureError::Unsupported(FileFormat::Bmp, "this compression"));
    }
    if !matches!(h.bits, 1 | 2 | 4 | 8 | 16 | 24 | 32) {
        return Err(PictureError::Unsupported(FileFormat::Bmp, "this count of bits"));
    }
    for (y, row) in src.chunks(h.stride().max(1)).take(height).enumerate() {
        let to = &mut out[row_at(y) * w * 4..][..w * 4];
        for (x, p) in to.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let get = |i: usize| row.get(i).copied().unwrap_or(0);
            *p = match h.bits {
                1 | 2 | 4 | 8 => {
                    let bits = h.bits as usize;
                    let shift = 8 - bits - (x * bits) % 8;
                    let i = get(x * bits / 8) >> shift & ((1u16 << bits) - 1) as u8;
                    let c = h.palette.get(i as usize).copied().unwrap_or_default();
                    [c[0], c[1], c[2], 255]
                }
                24 => [get(x * 3 + 2), get(x * 3 + 1), get(x * 3), 255],
                n => {
                    let v = if n == 16 {
                        u32::from(u16::from_le_bytes([get(x * 2), get(x * 2 + 1)]))
                    } else {
                        u32::from_le_bytes([get(x * 4), get(x * 4 + 1), get(x * 4 + 2), get(x * 4 + 3)])
                    };
                    let m = &h.masks;
                    let a = if m[3] == 0 { 255 } else { channel(v, m[3]) };
                    [channel(v, m[0]), channel(v, m[1]), channel(v, m[2]), a]
                }
            };
        }
    }
    Ok(out)
}

/// Runs of the same colour. Pixels that no run reaches stay black.
fn run_lengths(src: &[u8], h: &Header, out: &mut [u8]) {
    let (w, height) = (h.width as usize, h.height as usize);
    out.as_chunks_mut::<4>().0.fill([0, 0, 0, 255]);
    let mut put = |x: &mut usize, y: usize, i: u8| {
        if *x < w && y < height {
            let c = h.palette.get(i as usize).copied().unwrap_or_default();
            let row = if h.top_down { y } else { height - 1 - y };
            out[(row * w + *x) * 4..][..4].copy_from_slice(&[c[0], c[1], c[2], 255]);
        }
        *x += 1;
    };
    let four = h.compression == RLE4;
    let nibble = |v: u8, k: usize| if k.is_multiple_of(2) { v >> 4 } else { v & 15 };
    let (mut x, mut y, mut at) = (0usize, 0usize, 0usize);
    while let (Some(&n), Some(&v)) = (src.get(at), src.get(at + 1)) {
        at += 2;
        if n > 0 {
            for k in 0..n as usize {
                put(&mut x, y, if four { nibble(v, k) } else { v });
            }
            continue;
        }
        match v {
            0 => {
                x = 0;
                y += 1;
            }
            1 => return,
            2 => {
                x += src.get(at).copied().unwrap_or(0) as usize;
                y += src.get(at + 1).copied().unwrap_or(0) as usize;
                at += 2;
            }
            n => {
                let n = n as usize;
                for k in 0..n {
                    let i = if four { at + k / 2 } else { at + k };
                    let Some(&v) = src.get(i) else { return };
                    put(&mut x, y, if four { nibble(v, k) } else { v });
                }
                // Each group starts at an even place.
                at += (if four { n.div_ceil(2) } else { n }).next_multiple_of(2);
            }
        }
        if y >= height {
            return;
        }
    }
}
