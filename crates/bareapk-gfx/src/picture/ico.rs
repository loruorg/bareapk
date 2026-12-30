//! Icon files and the pictures of old mobile web pages (WBMP).

use super::{Depth, FileFormat, Flaw, PictureError, PictureInfo, Pixels, Raw, bmp, formats};
use crate::color::ColorSpace;

fn broken(e: &str) -> PictureError {
    PictureError::Broken(FileFormat::Ico, e.into())
}

/// The bytes of the largest picture in the file.
fn largest(b: &[u8]) -> Option<&[u8]> {
    let word = |at: usize| Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize);
    let count = u16::from_le_bytes(b.get(4..6)?.try_into().ok()?) as usize;
    let entry = |i: usize| -> Option<(usize, &[u8])> {
        let at = 6 + i * 16;
        let e = b.get(at..at + 16)?;
        // Zero stands for 256.
        let side = |v: u8| if v == 0 { 256 } else { v as usize };
        let (len, from) = (word(at + 8)?, word(at + 12)?);
        let data = b.get(from..)?;
        Some((side(e[0]) * side(e[1]) * 64 + e[6].min(63) as usize, &data[..len.min(data.len())]))
    };
    (0..count).filter_map(entry).max_by_key(|e| e.0).map(|e| e.1)
}

pub(super) fn info(b: &[u8]) -> Result<PictureInfo, PictureError> {
    let r = decode(b)?;
    Ok(PictureInfo {
        format: FileFormat::Ico,
        width: r.width,
        height: r.height,
        has_alpha: true,
        depth: Depth::Eight,
        gray: false,
        space: r.space,
        animated: false,
    })
}

pub(super) fn decode(b: &[u8]) -> Result<Raw, PictureError> {
    let data = largest(b).ok_or_else(|| broken("there is no picture inside"))?;
    if FileFormat::detect(data) == Some(FileFormat::Png) {
        return formats::png(data);
    }
    let (width, height, pixels) = bmp::decode_icon(data).ok_or_else(|| broken("the picture is broken"))?;
    Ok(Raw {
        width,
        height,
        pixels: Pixels::Bytes(pixels),
        has_alpha: true,
        space: ColorSpace::SRGB,
        flaw: None,
    })
}

/// Numbers with seven bits in each byte.
fn number(b: &[u8], at: &mut usize) -> Option<u32> {
    let mut v = 0u32;
    loop {
        let c = *b.get(*at)?;
        *at += 1;
        if v > 1 << 16 {
            return None;
        }
        v = v << 7 | u32::from(c & 0x7f);
        if c & 0x80 == 0 {
            return Some(v);
        }
    }
}

/// Size and place of the pixels.
fn wbmp_header(b: &[u8]) -> Option<(u32, u32, usize)> {
    if b.first() != Some(&0) || b.get(1)? & 0x9f != 0 {
        return None;
    }
    let mut at = 2;
    let (w, h) = (number(b, &mut at)?, number(b, &mut at)?);
    let size = (w as usize).div_ceil(8) * h as usize;
    (w > 0 && h > 0 && w <= 0xffff && h <= 0xffff && b.len() >= at + size).then_some((w, h, at))
}

/// The file has no mark, so all of its header must make sense.
pub(super) fn is_wbmp(b: &[u8]) -> bool {
    wbmp_header(b).is_some()
}

pub(super) fn wbmp_info(b: &[u8]) -> Result<PictureInfo, PictureError> {
    let (width, height, _) = wbmp_header(b).ok_or(PictureError::UnknownFormat)?;
    Ok(PictureInfo {
        format: FileFormat::Wbmp,
        width,
        height,
        has_alpha: false,
        depth: Depth::Eight,
        gray: false,
        space: ColorSpace::SRGB,
        animated: false,
    })
}

pub(super) fn wbmp(b: &[u8]) -> Result<Raw, PictureError> {
    let (width, height, at) = wbmp_header(b).ok_or(PictureError::UnknownFormat)?;
    let stride = (width as usize).div_ceil(8);
    let count = width as usize * height as usize * 4;
    let mut out = Vec::with_capacity(count);
    for row in b[at..].chunks(stride).take(height as usize) {
        for x in 0..width as usize {
            let v = if row.get(x / 8).is_some_and(|v| v >> (7 - x % 8) & 1 == 1) { 255 } else { 0 };
            out.extend([v, v, v, 255]);
        }
    }
    out.resize(count, 0);
    let flaw = (b.len() < at + stride * height as usize).then_some(Flaw::Incomplete);
    Ok(Raw { width, height, pixels: Pixels::Bytes(out), has_alpha: false, space: ColorSpace::SRGB, flaw })
}
