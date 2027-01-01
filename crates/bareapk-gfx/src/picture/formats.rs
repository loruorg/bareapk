//! PNG, JPEG and WebP, with the decoders of others.

use std::io::Cursor;

use zune_jpeg::JpegDecoder;
use zune_jpeg::errors::DecodeErrors;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace as JpegColors;
use zune_jpeg::zune_core::options::DecoderOptions;

use super::{Depth, FileFormat, Flaw, PictureError, PictureInfo, Pixels, Raw, icc};
use crate::bitmap::{AlphaType, Bitmap, ImageInfo};
use crate::color::{ColorSpace, Transfer};
use crate::raster::PixelFormat;

fn broken(f: FileFormat, e: impl ToString) -> PictureError {
    PictureError::Broken(f, e.to_string())
}

/// The error of a PNG file, and what it means for the rows that came before it.
fn png_flaw(e: &png::DecodingError) -> Flaw {
    match e {
        png::DecodingError::IoError(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Flaw::Incomplete,
        _ => Flaw::Malformed,
    }
}

fn png_reader(bytes: &[u8]) -> Result<png::Reader<Cursor<&[u8]>>, PictureError> {
    let mut d = png::Decoder::new(Cursor::new(bytes));
    d.set_transformations(png::Transformations::EXPAND);
    let gray = |i: &png::Info<'_>| i.color_type == png::ColorType::Grayscale;
    if d.read_header_info().is_ok_and(gray) {
        d.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    }
    d.read_info().map_err(|e| match png_flaw(&e) {
        Flaw::Incomplete => PictureError::Incomplete(FileFormat::Png),
        Flaw::Malformed => broken(FileFormat::Png, e),
    })
}

fn png_space(i: &png::Info<'_>) -> ColorSpace {
    let points = i.coding_independent_code_points.as_ref();
    if let Some(s) = points
        .and_then(|c| ColorSpace::from_code_points(c.color_primaries.into(), c.transfer_function.into()))
    {
        return s;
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
        depth: match (i.bit_depth, i.color_type) {
            // Shades of gray come out with eight bits.
            (_, png::ColorType::Grayscale) => Depth::Eight,
            (png::BitDepth::Sixteen, _) => Depth::Sixteen,
            _ => Depth::Eight,
        },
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
    let flaw = r.next_frame(&mut buffer).err().map(|e| png_flaw(&e));
    let has_alpha = matches!(color, png::ColorType::Rgba | png::ColorType::GrayscaleAlpha);
    let pixels = if depth == png::BitDepth::Sixteen {
        let words: Vec<u16> = buffer.as_chunks::<2>().0.iter().map(|b| u16::from_be_bytes(*b)).collect();
        Pixels::Words(to_rgba(words, color, u16::MAX))
    } else {
        Pixels::Bytes(to_rgba(buffer, color, u8::MAX))
    };
    Ok(Raw { width, height, pixels, has_alpha, space, flaw })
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
    d.decode_headers().map_err(|e| match e {
        DecodeErrors::IoErrors(_) | DecodeErrors::ExhaustedData => PictureError::Incomplete(FileFormat::Jpeg),
        e => broken(FileFormat::Jpeg, format!("{e:?}")),
    })?;
    Ok(d)
}

/// Whether a JPEG file has the mark for its end behind its last scan.
fn has_end(b: &[u8]) -> bool {
    const END: u8 = 0xd9;
    const SCAN: u8 = 0xda;
    let mut at = 2;
    loop {
        // Between scans and marks can be anything. Zeros and restarts belong to the scan.
        while !(b.get(at) == Some(&0xff) && !matches!(b.get(at + 1), Some(0 | 0xff | 0xd0..=0xd7))) {
            if at >= b.len() {
                return false;
            }
            at += 1;
        }
        match b.get(at + 1) {
            None => return false,
            Some(&END) => return true,
            _ => {}
        }
        let Some(size) = b.get(at + 2..at + 4) else { return false };
        let length = usize::from(u16::from_be_bytes([size[0], size[1]]));
        at += 2 + if b[at + 1] == SCAN { length.max(2) } else { length };
    }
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
        depth: Depth::Eight,
        gray: d.info().is_some_and(|i| i.components == 1),
        space,
        animated: false,
    })
}

/// Writes a whole JPEG file into the memory of an earlier picture. None for a file that needs more than that.
pub(super) fn jpeg_again(bytes: &[u8]) -> Option<Bitmap> {
    let mut d = jpeg_decoder(bytes).ok()?;
    let (width, height) = d.output_dimensions().filter(|_| has_end(bytes))?;
    let space = d.icc_profile().and_then(|p| icc::parse(&p)).unwrap_or(ColorSpace::SRGB);
    let info = ImageInfo {
        width: width as u32,
        height: height as u32,
        format: PixelFormat::Rgba8888,
        alpha: AlphaType::Opaque,
        space,
    };
    let out = Bitmap::scratch(info).filter(|out| d.output_buffer_size() == Some(out.byte_count()))?;
    d.decode_into(out.write().bytes_mut()).ok()?;
    Some(out)
}

pub(super) fn jpeg(bytes: &[u8]) -> Result<Raw, PictureError> {
    let mut d = jpeg_decoder(bytes)?;
    let (w, h) = d.output_dimensions().ok_or_else(|| broken(FileFormat::Jpeg, "no size"))?;
    let space = d.icc_profile().and_then(|p| icc::parse(&p)).unwrap_or(ColorSpace::SRGB);
    let pixels = d.decode().map_err(|e| broken(FileFormat::Jpeg, format!("{e:?}")))?;
    if pixels.len() != w * h * 4 {
        return Err(PictureError::Unsupported(FileFormat::Jpeg, "this kind of colours"));
    }
    // Many files lack only the mark at the end. A cut one has no pixels in its last row, which gives middle gray.
    let last = &pixels[(h - 1) * w * 4..];
    let is_cut = !has_end(bytes) && last.as_chunks::<4>().0.iter().all(|p| p[..3] == last[..3]);
    let flaw = is_cut.then_some(Flaw::Incomplete);
    Ok(Raw {
        width: w as u32,
        height: h as u32,
        pixels: Pixels::Bytes(pixels),
        has_alpha: false,
        space,
        flaw,
    })
}

/// The size that a WebP file says it has, when it has less.
fn webp_missing(b: &[u8]) -> Option<usize> {
    let size = u32::from_le_bytes(b.get(4..8)?.try_into().ok()?) as usize;
    size.checked_add(8).filter(|size| *size > b.len())
}

pub(super) fn webp_decoder(bytes: &[u8]) -> Result<image_webp::WebPDecoder<Cursor<&[u8]>>, PictureError> {
    let mut d = image_webp::WebPDecoder::new(Cursor::new(bytes)).map_err(|e| match webp_missing(bytes) {
        Some(_) => PictureError::Incomplete(FileFormat::Webp),
        None => broken(FileFormat::Webp, e),
    })?;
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
        depth: Depth::Eight,
        gray: false,
        space: webp_space(&mut d),
        animated: d.is_animated(),
    })
}

pub(super) fn webp(bytes: &[u8]) -> Result<Raw, PictureError> {
    // Zeros in place of the missing bytes let the decoder go on to the end.
    const MOST: usize = 1 << 27;
    if let Some(size) = webp_missing(bytes).filter(|size| *size <= MOST) {
        let mut whole = bytes.to_vec();
        whole.resize(size, 0);
        let raw = webp(&whole).map_err(|_| PictureError::Incomplete(FileFormat::Webp))?;
        return Ok(Raw { flaw: Some(Flaw::Incomplete), ..raw });
    }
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
    Ok(Raw { width, height, pixels: Pixels::Bytes(pixels), has_alpha, space, flaw: None })
}
