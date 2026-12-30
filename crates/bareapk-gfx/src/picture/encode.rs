//! `Bitmap.compress`

use std::io::Write;

use super::{gain, icc};
use crate::bitmap::{AlphaType, Bitmap, ImageInfo};
use crate::raster::PixelFormat;

/// Kinds of files that can be written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncodeFormat {
    Png,
    /// Quality from 0 to 100.
    Jpeg(u8),
    WebpLossy(u8),
    WebpLossless,
}

/// Writes a bitmap as a file. False when it is empty or cannot be written in this format.
pub fn encode(b: &Bitmap, format: EncodeFormat, out: &mut dyn Write) -> bool {
    let i = b.info();
    // None of the formats has a picture of alpha alone.
    if i.width == 0 || i.height == 0 || i.format == PixelFormat::Alpha8 {
        return false;
    }
    let opaque = i.alpha == AlphaType::Opaque;
    let deep = i.format == PixelFormat::RgbaF16 && format == EncodeFormat::Png;
    let straight = ImageInfo {
        format: PixelFormat::Rgba8888,
        alpha: if opaque { AlphaType::Opaque } else { AlphaType::Unpremultiplied },
        ..*i
    };
    let profile = (!i.space.is_srgb()).then(|| icc::write(&i.space));
    match format {
        EncodeFormat::Png => png(b, &straight, deep, profile, out).is_some(),
        EncodeFormat::Jpeg(q) => match &b.gain {
            Some(map) => gain::encode(b, map, |b, segments| jpeg_with(b, q, segments), out).is_some(),
            None => jpeg_with(b, q, &[]).is_some_and(|file| out.write_all(&file).is_ok()),
        },
        EncodeFormat::WebpLossless => webp_lossless(b, &straight, profile, out).is_some(),
        EncodeFormat::WebpLossy(q) => webp_lossy(b, &straight, q, profile, out).is_some(),
    }
}

fn webp_lossless(b: &Bitmap, i: &ImageInfo, profile: Option<Vec<u8>>, out: &mut dyn Write) -> Option<()> {
    let b = b.converted(*i)?;
    let read = b.read();
    let mut e = image_webp::WebPEncoder::new(out);
    if let Some(p) = profile {
        e.set_icc_profile(p);
    }
    if i.alpha == AlphaType::Opaque {
        return e.encode(&without_alpha(read.bytes()), i.width, i.height, image_webp::ColorType::Rgb8).ok();
    }
    e.encode(read.bytes(), i.width, i.height, image_webp::ColorType::Rgba8).ok()
}

fn without_alpha(rgba: &[u8]) -> Vec<u8> {
    rgba.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect()
}

/// The content of a chunk in a WebP file.
fn chunk<'a>(file: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    let mut at = 12;
    loop {
        let len = u32::from_le_bytes(file.get(at + 4..at + 8)?.try_into().ok()?) as usize;
        if file.get(at..at + 4)? == name {
            return file.get(at + 8..at + 8 + len);
        }
        at += 8 + len.next_multiple_of(2);
    }
}

/// The quality for the encoder that loses as much as the platform does with the wanted one. Its steps are finer than
/// those of the platform, because it does not search for the best rounding.
fn fineness(quality: u8) -> u8 {
    let q = f32::from(quality.min(100)) / 100.0;
    let even = if q < 0.75 { q * 2.0 / 3.0 } else { 2.0 * q - 1.0 };
    (100.0 - (1.0 - even.cbrt()) * (50.0 - 25.0 * q)).round() as u8
}

/// Gives transparent pixels the colour of the visible ones next to them. Four pixels share their colour in the file, so
/// what nobody sees would change what is seen.
fn hide_transparent(rgba: &mut [u8], width: usize) {
    let mut last = [0u8; 3];
    for rows in rgba.chunks_mut(width * 4 * 2) {
        let (upper, lower) = rows.split_at_mut(width * 4);
        for (a, b) in upper.chunks_mut(8).zip(lower.chunks_mut(8)) {
            let mut sum = [0u32; 4];
            for p in a.as_chunks::<4>().0.iter().chain(b.as_chunks::<4>().0) {
                let alpha = u32::from(p[3]);
                sum[3] += alpha;
                for i in 0..3 {
                    sum[i] += u32::from(p[i]) * alpha;
                }
            }
            if sum[3] > 0 {
                last = std::array::from_fn(|i| ((sum[i] + sum[3] / 2) / sum[3]) as u8);
            }
            for p in a.as_chunks_mut::<4>().0.iter_mut().chain(b.as_chunks_mut::<4>().0) {
                if p[3] == 0 {
                    p[..3].copy_from_slice(&last);
                }
            }
        }
    }
}

fn webp_lossy(
    b: &Bitmap,
    i: &ImageInfo,
    quality: u8,
    profile: Option<Vec<u8>>,
    out: &mut dyn Write,
) -> Option<()> {
    // Sizes have 14 bits in this format.
    if i.width > 0x3fff || i.height > 0x3fff {
        return None;
    }
    let b = b.converted(*i)?;
    let (w, h) = (i.width as usize, i.height as usize);
    let has_alpha = i.alpha != AlphaType::Opaque;
    let mut pixels = b.read().bytes()[..b.byte_count()].to_vec();
    if has_alpha {
        hide_transparent(&mut pixels, w);
    }
    // The picture is made of blocks. The last ones are filled up with copies of the edge, so that no colour from
    // outside shines into it.
    let (bw, bh) = (w.next_multiple_of(16), h.next_multiple_of(16));
    let mut rgb = Vec::with_capacity(bw * bh * 3);
    for y in 0..bh {
        let row = pixels[y.min(h - 1) * w * 4..][..w * 4].as_chunks::<4>().0;
        for x in 0..bw {
            rgb.extend_from_slice(&row[x.min(w - 1)][..3]);
        }
    }
    let encode = |data: &[u8], w: usize, h: usize, quality: Option<u8>| -> Option<Vec<u8>> {
        let mut file = Vec::new();
        let mut e = image_webp::WebPEncoder::new(&mut file);
        let mut params = image_webp::EncoderParams::default();
        params.use_lossy = quality.is_some();
        params.lossy_quality = quality.unwrap_or(100);
        e.set_params(params);
        e.encode(data, w as u32, h as u32, image_webp::ColorType::Rgb8).ok()?;
        Some(file)
    };
    let mut frame = chunk(&encode(&rgb, bw, bh, Some(fineness(quality)))?, b"VP8 ")?.to_vec();
    // The true size, behind the tag of the frame and its start code.
    frame.get_mut(6..8)?.copy_from_slice(&(w as u16).to_le_bytes());
    frame.get_mut(8..10)?.copy_from_slice(&(h as u16).to_le_bytes());
    let mut chunks: Vec<(&[u8; 4], Vec<u8>)> = Vec::new();
    if has_alpha || profile.is_some() {
        let mut head = vec![u8::from(has_alpha) << 4 | u8::from(profile.is_some()) << 5, 0, 0, 0];
        head.extend_from_slice(&(i.width - 1).to_le_bytes()[..3]);
        head.extend_from_slice(&(i.height - 1).to_le_bytes()[..3]);
        chunks.push((b"VP8X", head));
    }
    if let Some(p) = profile {
        chunks.push((b"ICCP", p));
    }
    if has_alpha {
        // Alpha is a picture without losses that has it as green, but without the five bytes of its header.
        let green: Vec<u8> = pixels.as_chunks::<4>().0.iter().flat_map(|p| [0, p[3], 0]).collect();
        let file = encode(&green, w, h, None)?;
        let mut alpha = vec![1];
        alpha.extend_from_slice(chunk(&file, b"VP8L")?.get(5..)?);
        chunks.push((b"ALPH", alpha));
    }
    chunks.push((b"VP8 ", frame));
    let size: usize = 4 + chunks.iter().map(|c| 8 + c.1.len().next_multiple_of(2)).sum::<usize>();
    let mut file = b"RIFF".to_vec();
    file.extend(u32::try_from(size).ok()?.to_le_bytes());
    file.extend_from_slice(b"WEBP");
    for (name, data) in chunks {
        file.extend_from_slice(name);
        file.extend((data.len() as u32).to_le_bytes());
        file.extend_from_slice(&data);
        if data.len() % 2 == 1 {
            file.push(0);
        }
    }
    out.write_all(&file).ok()
}

fn png(b: &Bitmap, i: &ImageInfo, deep: bool, profile: Option<Vec<u8>>, out: &mut dyn Write) -> Option<()> {
    let opaque = i.alpha == AlphaType::Opaque;
    let mut info = png::Info::with_size(i.width, i.height);
    info.color_type = if opaque { png::ColorType::Rgb } else { png::ColorType::Rgba };
    info.bit_depth = if deep { png::BitDepth::Sixteen } else { png::BitDepth::Eight };
    match profile {
        Some(p) => info.icc_profile = Some(p.into()),
        None => info.srgb = Some(png::SrgbRenderingIntent::Perceptual),
    }
    let mut e = png::Encoder::with_info(out, info).ok()?;
    e.set_compression(png::Compression::Fast);
    let mut w = e.write_header().ok()?;
    let keep = |c: &usize| !opaque || c % 4 != 3;
    let bytes: Vec<u8> = if deep {
        let half = b.converted(ImageInfo { format: PixelFormat::RgbaF16, ..*i })?;
        let read = half.read();
        let words = read.bytes().as_chunks::<2>().0.iter().enumerate().filter(|(c, _)| keep(c));
        words
            .flat_map(|(_, h)| {
                let v = crate::raster::f16_to_f32(u16::from_le_bytes(*h));
                ((v.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16).to_be_bytes()
            })
            .collect()
    } else {
        let eight = b.converted(*i)?;
        let read = eight.read();
        read.bytes().iter().enumerate().filter(|(c, _)| keep(c)).map(|(_, v)| *v).collect()
    };
    w.write_image_data(&bytes).ok()?;
    w.finish().ok()
}

/// Writes a JPEG file with more segments: their numbers and contents. Bitmaps with only alpha become gray.
fn jpeg_with(b: &Bitmap, quality: u8, segments: &[(u8, Vec<u8>)]) -> Option<Vec<u8>> {
    let (w, h) = (u16::try_from(b.width()).ok()?, u16::try_from(b.height()).ok()?);
    let mut out = Vec::new();
    let mut e = jpeg_encoder::Encoder::new(&mut out, quality.clamp(1, 100));
    for (number, content) in segments {
        e.add_app_segment(*number, content.clone()).ok()?;
    }
    let i = b.info();
    if i.format == PixelFormat::Alpha8 {
        let read = b.read();
        let rows = read.bytes().chunks(b.stride()).take(b.height() as usize);
        let gray: Vec<u8> = rows.flat_map(|row| &row[..usize::from(w)]).copied().collect();
        e.encode(&gray, w, h, jpeg_encoder::ColorType::Luma).ok()?;
        return Some(out);
    }
    let opaque = i.alpha == AlphaType::Opaque;
    let straight = ImageInfo {
        format: PixelFormat::Rgba8888,
        alpha: if opaque { AlphaType::Opaque } else { AlphaType::Unpremultiplied },
        ..*i
    };
    let b = b.converted(straight)?;
    // The file has no alpha. Transparent pixels show their colour on black, as in Android.
    let mut rgb = Vec::with_capacity(b.byte_count() / 4 * 3);
    for p in b.read().bytes().as_chunks::<4>().0 {
        let a = if opaque { 255 } else { p[3] as u32 };
        rgb.extend([p[0], p[1], p[2]].map(|v| crate::raster::blit::mul255(v as u32, a) as u8));
    }
    e.set_sampling_factor(jpeg_encoder::SamplingFactor::F_2_2);
    if !i.space.is_srgb() {
        e.add_icc_profile(&icc::write(&i.space)).ok()?;
    }
    e.encode(&rgb, w, h, jpeg_encoder::ColorType::Rgb).ok()?;
    Some(out)
}
