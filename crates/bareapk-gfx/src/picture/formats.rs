//! PNG, JPEG and WebP, with the decoders of others.

use std::io::Cursor;

use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace as JpegColors;
use zune_jpeg::zune_core::options::DecoderOptions;

use super::{FileFormat, PictureError, PictureInfo, Pixels, Raw, icc};
use crate::color::{ColorSpace, Transfer};

fn broken(f: FileFormat, e: impl ToString) -> PictureError {
    PictureError::Broken(f, e.to_string())
}

fn png_reader(bytes: &[u8]) -> Result<png::Reader<Cursor<&[u8]>>, PictureError> {
    let mut d = png::Decoder::new(Cursor::new(bytes));
    // Wrong check sums are common in files that other programs show.
    d.ignore_checksums(true);
    d.set_transformations(png::Transformations::EXPAND);
    let gray = |i: &png::Info<'_>| i.color_type == png::ColorType::Grayscale;
    if d.read_header_info().is_ok_and(gray) {
        d.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    }
    d.read_info().map_err(|e| broken(FileFormat::Png, e))
}

fn png_space(i: &png::Info<'_>) -> ColorSpace {
    if let Some(c) = &i.coding_independent_code_points {
        let transfer = match c.transfer_function {
            8 => Some(Transfer::LINEAR),
            13 => Some(Transfer::SRGB),
            16 => Some(Transfer::PQ_CURVE),
            18 => Some(Transfer::HLG_CURVE),
            1 | 6 | 14 | 15 => Some(ColorSpace::BT2020.transfer),
            _ => None,
        };
        let gamut = match c.color_primaries {
            1 => Some(ColorSpace::SRGB),
            9 => Some(ColorSpace::BT2020),
            12 => Some(ColorSpace::DISPLAY_P3),
            _ => None,
        };
        if let (Some(transfer), Some(g)) = (transfer, gamut) {
            return ColorSpace { transfer, to_xyz: g.to_xyz };
        }
    }
    if let Some(s) = i.icc_profile.as_deref().and_then(icc::parse) {
        return s;
    }
    if i.srgb.is_some() {
        return ColorSpace::SRGB;
    }
    let gamma = i.gama_chunk.map(|g| g.into_value()).filter(|g| *g > 0.0);
    match (gamma, i.chrm_chunk) {
        (Some(g), c) => {
            // The value of nearly every file, which means sRGB.
            let transfer =
                if (g - 0.45455).abs() < 0.001 { Transfer::SRGB } else { Transfer::gamma(1.0 / g) };
            let gamut = c.and_then(|c| {
                let v = |p: (png::ScaledFloat, png::ScaledFloat)| [p.0.into_value(), p.1.into_value()];
                let (r, g, b) = (v(c.red), v(c.green), v(c.blue));
                ColorSpace::from_primaries(transfer, [r[0], r[1], g[0], g[1], b[0], b[1]], v(c.white))
            });
            let s = gamut.unwrap_or(ColorSpace { transfer, ..ColorSpace::SRGB });
            if s.is_srgb() { ColorSpace::SRGB } else { s }
        }
        _ => ColorSpace::SRGB,
    }
}

pub(super) fn png_info(bytes: &[u8]) -> Result<PictureInfo, PictureError> {
    let r = png_reader(bytes)?;
    let i = r.info();
    let has_alpha =
        i.trns.is_some() || matches!(i.color_type, png::ColorType::Rgba | png::ColorType::GrayscaleAlpha);
    Ok(PictureInfo {
        format: FileFormat::Png,
        width: i.width,
        height: i.height,
        has_alpha,
        deep: i.bit_depth == png::BitDepth::Sixteen && i.color_type != png::ColorType::Grayscale,
        gray: i.color_type == png::ColorType::Grayscale && !has_alpha,
        space: png_space(i),
        animated: false,
    })
}

pub(super) fn png(bytes: &[u8]) -> Result<Raw, PictureError> {
    let mut r = png_reader(bytes)?;
    let (width, height) = (r.info().width, r.info().height);
    let space = png_space(r.info());
    let large = || PictureError::TooLarge(width, height);
    let size = r.output_buffer_size().ok_or_else(large)?;
    let mut buffer = Vec::new();
    buffer.try_reserve_exact(size).map_err(|_| large())?;
    buffer.resize(size, 0);
    let (color, depth) = r.output_color_type();
    // Files that end too early show the rows that are there.
    if let Err(e) = r.next_frame(&mut buffer)
        && buffer.iter().all(|b| *b == 0)
    {
        return Err(broken(FileFormat::Png, e));
    }
    let has_alpha = matches!(color, png::ColorType::Rgba | png::ColorType::GrayscaleAlpha);
    let pixels = if depth == png::BitDepth::Sixteen {
        let words: Vec<u16> = buffer.as_chunks::<2>().0.iter().map(|b| u16::from_be_bytes(*b)).collect();
        Pixels::Words(to_rgba(words, color, u16::MAX))
    } else {
        Pixels::Bytes(to_rgba(buffer, color, u8::MAX))
    };
    Ok(Raw { width, height, pixels, has_alpha, space })
}

/// Four channels from one to four.
fn to_rgba<T: Copy>(v: Vec<T>, color: png::ColorType, full: T) -> Vec<T> {
    match color {
        png::ColorType::Rgba => v,
        png::ColorType::Rgb => v.as_chunks::<3>().0.iter().flat_map(|p| [p[0], p[1], p[2], full]).collect(),
        png::ColorType::GrayscaleAlpha => {
            v.as_chunks::<2>().0.iter().flat_map(|p| [p[0], p[0], p[0], p[1]]).collect()
        }
        _ => v.iter().flat_map(|g| [*g, *g, *g, full]).collect(),
    }
}

fn jpeg_decoder(bytes: &[u8]) -> Result<JpegDecoder<ZCursor<&[u8]>>, PictureError> {
    let options = DecoderOptions::default()
        .set_strict_mode(false)
        .set_max_width(usize::from(u16::MAX))
        .set_max_height(usize::from(u16::MAX))
        .jpeg_set_out_colorspace(JpegColors::RGBA);
    let mut d = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    d.decode_headers().map_err(|e| broken(FileFormat::Jpeg, format!("{e:?}")))?;
    Ok(d)
}

pub(super) fn jpeg_info(bytes: &[u8]) -> Result<PictureInfo, PictureError> {
    let d = jpeg_decoder(bytes)?;
    let (w, h) = d.output_dimensions().ok_or_else(|| broken(FileFormat::Jpeg, "no size"))?;
    let space = d.icc_profile().and_then(|p| icc::parse(&p)).unwrap_or(ColorSpace::SRGB);
    Ok(PictureInfo {
        format: FileFormat::Jpeg,
        width: w as u32,
        height: h as u32,
        has_alpha: false,
        deep: false,
        gray: d.info().is_some_and(|i| i.components == 1),
        space,
        animated: false,
    })
}

pub(super) fn jpeg(bytes: &[u8]) -> Result<Raw, PictureError> {
    let mut d = jpeg_decoder(bytes)?;
    let (w, h) = d.output_dimensions().ok_or_else(|| broken(FileFormat::Jpeg, "no size"))?;
    let space = d.icc_profile().and_then(|p| icc::parse(&p)).unwrap_or(ColorSpace::SRGB);
    let pixels = d.decode().map_err(|e| broken(FileFormat::Jpeg, format!("{e:?}")))?;
    if pixels.len() != w * h * 4 {
        return Err(PictureError::Unsupported(FileFormat::Jpeg, "this kind of colours"));
    }
    Ok(Raw { width: w as u32, height: h as u32, pixels: Pixels::Bytes(pixels), has_alpha: false, space })
}

pub(super) fn webp_decoder(bytes: &[u8]) -> Result<image_webp::WebPDecoder<Cursor<&[u8]>>, PictureError> {
    let mut d = image_webp::WebPDecoder::new(Cursor::new(bytes)).map_err(|e| broken(FileFormat::Webp, e))?;
    d.set_memory_limit(1 << 31);
    Ok(d)
}

pub(super) fn webp_space(d: &mut image_webp::WebPDecoder<Cursor<&[u8]>>) -> ColorSpace {
    d.icc_profile().ok().flatten().and_then(|p| icc::parse(&p)).unwrap_or(ColorSpace::SRGB)
}

pub(super) fn webp_info(bytes: &[u8]) -> Result<PictureInfo, PictureError> {
    let mut d = webp_decoder(bytes)?;
    let (width, height) = d.dimensions();
    Ok(PictureInfo {
        format: FileFormat::Webp,
        width,
        height,
        has_alpha: d.has_alpha(),
        deep: false,
        gray: false,
        space: webp_space(&mut d),
        animated: d.is_animated(),
    })
}

pub(super) fn webp(bytes: &[u8]) -> Result<Raw, PictureError> {
    let mut d = webp_decoder(bytes)?;
    let (width, height) = d.dimensions();
    let space = webp_space(&mut d);
    let has_alpha = d.has_alpha();
    let size = d.output_buffer_size().ok_or(PictureError::TooLarge(width, height))?;
    let mut buffer = vec![0; size];
    let result =
        if d.is_animated() { d.read_frame(&mut buffer).map(|_| ()) } else { d.read_image(&mut buffer) };
    result.map_err(|e| broken(FileFormat::Webp, e))?;
    let pixels = if has_alpha { buffer } else { to_rgba(buffer, png::ColorType::Rgb, 255) };
    Ok(Raw { width, height, pixels: Pixels::Bytes(pixels), has_alpha, space })
}
