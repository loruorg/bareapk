//! Picture files: decoding whole or in part, smaller, in another format, and encoding.

mod animated;
mod bmp;
mod encode;
mod exif;
mod extras;
mod formats;
mod gain;
mod heif;
mod icc;
mod ico;
mod isobmff;
mod moving;
mod pair;
mod sample;
#[cfg(feature = "heif")]
mod sequence;
mod target;
mod yuv;

use std::fmt;

use crate::bitmap::{AlphaType, Bitmap, ImageInfo};
use crate::color::ColorSpace;
use crate::geom::IRect;
use crate::raster::PixelFormat;

pub use animated::{Animation, Frame};
pub use encode::{EncodeFormat, encode};
pub use exif::Taken;
pub use extras::{Insets, NinePatchFile, Orientation};
pub use moving::{After, Look, Moving, Shape};
pub use pair::YuvPair;
pub use target::{Target, cut, decode_later, decode_to, needs_scaling, redraw, resize};
pub use yuv::{YuvLayout, encode_yuv};

/// The kind of a picture file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FileFormat {
    Png,
    Jpeg,
    Webp,
    Gif,
    Bmp,
    Ico,
    Wbmp,
    Heif,
    Avif,
}

impl FileFormat {
    /// `BitmapFactory.Options.outMimeType`
    pub fn mime(self) -> &'static str {
        match self {
            FileFormat::Png => "image/png",
            FileFormat::Jpeg => "image/jpeg",
            FileFormat::Webp => "image/webp",
            FileFormat::Gif => "image/gif",
            FileFormat::Bmp => "image/bmp",
            FileFormat::Ico => "image/x-ico",
            FileFormat::Wbmp => "image/vnd.wap.wbmp",
            FileFormat::Heif => "image/heif",
            FileFormat::Avif => "image/avif",
        }
    }

    /// Looks at the first bytes.
    pub fn detect(b: &[u8]) -> Option<FileFormat> {
        if b.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Some(FileFormat::Png);
        }
        if b.starts_with(&[0xff, 0xd8, 0xff]) {
            return Some(FileFormat::Jpeg);
        }
        if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") {
            return Some(FileFormat::Webp);
        }
        if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
            return Some(FileFormat::Gif);
        }
        if b.starts_with(b"BM") {
            return Some(FileFormat::Bmp);
        }
        if b.starts_with(&[0, 0, 1, 0]) || b.starts_with(&[0, 0, 2, 0]) {
            return Some(FileFormat::Ico);
        }
        if let Some(f) = isobmff::detect(b) {
            return Some(f);
        }
        ico::is_wbmp(b).then_some(FileFormat::Wbmp)
    }
}

/// Why a picture cannot be decoded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PictureError {
    /// No known kind of file.
    UnknownFormat,
    /// The file ends before there is anything to show.
    Incomplete(FileFormat),
    /// The file is broken, with what the decoder said.
    Broken(FileFormat, String),
    /// The kind of file is known, but this part of it is not supported.
    Unsupported(FileFormat, &'static str),
    /// There is not enough memory for the pixels.
    TooLarge(u32, u32),
    /// The region or the options make no sense for the picture.
    BadOptions(&'static str),
}

impl fmt::Display for PictureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PictureError::UnknownFormat => f.write_str("the file is no picture of a known kind"),
            PictureError::Incomplete(k) => write!(f, "the {} file ends too early", k.mime()),
            PictureError::Broken(k, e) => write!(f, "the {} file is broken: {e}", k.mime()),
            PictureError::Unsupported(k, what) => write!(f, "{} with {what} is not supported", k.mime()),
            PictureError::TooLarge(w, h) => write!(f, "no memory for {w} x {h} pixels"),
            PictureError::BadOptions(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for PictureError {}

/// How many bits the colours of a file have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
    /// Eight or less.
    Eight,
    /// Ten or twelve, as videos and photos with a high range have.
    Ten,
    Sixteen,
}

/// What the start of a file says.
#[derive(Clone, Debug, PartialEq)]
pub struct PictureInfo {
    pub format: FileFormat,
    pub width: u32,
    pub height: u32,
    /// Some pixels can be transparent.
    pub has_alpha: bool,
    pub depth: Depth,
    /// Only shades of gray, all opaque, in eight bits or less.
    pub gray: bool,
    pub space: ColorSpace,
    /// More than one frame.
    pub animated: bool,
}

/// How a picture is decoded.
#[derive(Clone, Debug, Default)]
pub struct DecodeOptions {
    /// `inSampleSize`: only one of this many pixels in each direction. Zero counts as one.
    pub sample: u32,
    /// `BitmapRegionDecoder`: a part of the picture, in pixels of the file.
    pub region: Option<IRect>,
    /// `inPreferredConfig`
    pub format: Option<PixelFormat>,
    /// The format is an order: deep colours lose their depth for it.
    pub exact: bool,
    /// `inPreferredColorSpace`
    pub space: Option<ColorSpace>,
    /// `inPremultiplied` set to false.
    pub unpremultiplied: bool,
}

/// What is wrong with a file that has a picture all the same. The pixels that are not in it stay empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flaw {
    /// It ends too early.
    Incomplete,
    /// Its bytes make no sense from some place on.
    Malformed,
}

/// A decoded picture.
#[derive(Clone, Debug)]
pub struct Picture {
    pub bitmap: Bitmap,
    pub flaw: Option<Flaw>,
}

/// Pixels as the decoders give them: red, green, blue and alpha, not premultiplied.
pub(crate) struct Raw {
    pub width: u32,
    pub height: u32,
    pub pixels: Pixels,
    pub has_alpha: bool,
    pub space: ColorSpace,
    pub flaw: Option<Flaw>,
}

pub(crate) enum Pixels {
    Bytes(Vec<u8>),
    /// Sixteen bits for each channel.
    Words(Vec<u16>),
}

/// Reads the size and the kind of a picture without its pixels.
pub fn inspect(bytes: &[u8]) -> Result<PictureInfo, PictureError> {
    let format = FileFormat::detect(bytes).ok_or(PictureError::UnknownFormat)?;
    let info = match format {
        FileFormat::Png => formats::png_info(bytes),
        FileFormat::Jpeg => formats::jpeg_info(bytes),
        FileFormat::Webp => formats::webp_info(bytes),
        FileFormat::Gif => animated::gif_info(bytes),
        FileFormat::Bmp => bmp::info(bytes),
        FileFormat::Ico => ico::info(bytes),
        FileFormat::Wbmp => ico::wbmp_info(bytes),
        FileFormat::Heif | FileFormat::Avif => heif::info(bytes, format),
    }?;
    if info.width == 0 || info.height == 0 {
        return Err(PictureError::Broken(format, "the picture has no pixels".into()));
    }
    Ok(info)
}

/// The size of the bitmap for a sample size. JPEG rounds up for powers of two, because its blocks can be made
/// smaller while they are decoded.
pub fn sampled_size(info: &PictureInfo, sample: u32) -> (u32, u32) {
    let sample = sample.max(1);
    let native = if info.format == FileFormat::Jpeg { sample::native_factor(sample) } else { 1 };
    let k = |v: u32| (v.div_ceil(native) / (sample / native)).max(1);
    (k(info.width), k(info.height))
}

/// Decodes the first picture of a file with the usual options. `None` when that is not possible.
pub fn decode(bytes: &[u8]) -> Option<Bitmap> {
    decode_with(bytes, &DecodeOptions::default()).ok()
}

/// Decodes one of many pictures of something that moves. When nobody has it any more, the next ones get its memory, because new
/// memory for a whole screen takes longer than the decoding.
pub fn decode_moving(bytes: &[u8]) -> Option<Bitmap> {
    let is_jpeg = FileFormat::detect(bytes) == Some(FileFormat::Jpeg);
    is_jpeg.then(|| formats::jpeg_again(bytes)).flatten().or_else(|| decode(bytes))
}

/// Decodes the first picture of a file. A file with a flaw gives what is there.
pub fn decode_with(bytes: &[u8], options: &DecodeOptions) -> Result<Bitmap, PictureError> {
    decode_partly(bytes, options).map(|p| p.bitmap)
}

/// Decodes the first picture of a file, and says whether it is whole.
pub fn decode_partly(bytes: &[u8], options: &DecodeOptions) -> Result<Picture, PictureError> {
    let info = inspect(bytes)?;
    let mut picture = decode_alone(bytes, &info, options)?;
    if info.format == FileFormat::Jpeg {
        picture.bitmap.gain = gain::decode(bytes, (info.width, info.height), options);
    }
    Ok(picture)
}

/// Decodes a picture without its gain map.
fn decode_alone(bytes: &[u8], info: &PictureInfo, options: &DecodeOptions) -> Result<Picture, PictureError> {
    let raw = decode_raw(bytes, info)?;
    let flaw = raw.flaw;
    Ok(Picture { bitmap: finish(raw, info, options)?, flaw })
}

impl PictureInfo {
    /// The format of the bitmap when an app asks for `wanted`. Pictures with alpha never lose it, and colours with more
    /// than eight bits keep them.
    pub fn output_format(&self, wanted: PixelFormat) -> PixelFormat {
        match wanted {
            PixelFormat::Alpha8 if self.gray => PixelFormat::Alpha8,
            PixelFormat::Rgb565 if !self.has_alpha => PixelFormat::Rgb565,
            PixelFormat::RgbaF16 | PixelFormat::Rgba1010102 => wanted,
            _ => match self.depth {
                Depth::Eight => PixelFormat::Rgba8888,
                Depth::Ten if !self.has_alpha => PixelFormat::Rgba1010102,
                Depth::Ten | Depth::Sixteen => PixelFormat::RgbaF16,
            },
        }
    }
}

fn decode_raw(bytes: &[u8], info: &PictureInfo) -> Result<Raw, PictureError> {
    // Android refuses pictures that need more memory than a bitmap can have.
    if info.width as u64 * info.height as u64 > 1 << 29 {
        return Err(PictureError::TooLarge(info.width, info.height));
    }
    match info.format {
        FileFormat::Png => formats::png(bytes),
        FileFormat::Jpeg => formats::jpeg(bytes),
        FileFormat::Webp => formats::webp(bytes),
        FileFormat::Gif => animated::gif_first(bytes),
        FileFormat::Bmp => bmp::decode(bytes),
        FileFormat::Ico => ico::decode(bytes),
        FileFormat::Wbmp => ico::wbmp(bytes),
        FileFormat::Heif | FileFormat::Avif => heif::decode(bytes, info.format),
    }
}

/// Cuts, shrinks and converts decoded pixels.
pub(crate) fn finish(raw: Raw, info: &PictureInfo, o: &DecodeOptions) -> Result<Bitmap, PictureError> {
    let deep = matches!(raw.pixels, Pixels::Words(_));
    let raw = sample::apply(raw, o.region, o.sample.max(1), info.format == FileFormat::Jpeg)?;
    let wanted = o.format.unwrap_or(PixelFormat::Rgba8888);
    let format = if o.exact { wanted } else { info.output_format(wanted) };
    if format == PixelFormat::Alpha8 {
        return shades(&raw).ok_or(PictureError::TooLarge(raw.width, raw.height));
    }
    let from = ImageInfo {
        width: raw.width,
        height: raw.height,
        format: if deep { PixelFormat::RgbaF16 } else { PixelFormat::Rgba8888 },
        alpha: if raw.has_alpha { AlphaType::Unpremultiplied } else { AlphaType::Opaque },
        space: raw.space,
    };
    let space = o.space.unwrap_or(raw.space);
    let alpha = match (raw.has_alpha && format.has_alpha(), o.unpremultiplied) {
        (false, _) => AlphaType::Opaque,
        (true, true) => AlphaType::Unpremultiplied,
        (true, false) => AlphaType::Premultiplied,
    };
    let to = ImageInfo { format, alpha, space, ..from };
    let large = PictureError::TooLarge(raw.width, raw.height);
    let out = Bitmap::new(to).ok_or(large)?;
    {
        let mut w = out.write();
        let stride = from.stride();
        match raw.pixels {
            Pixels::Bytes(mut b) => {
                if to.format == PixelFormat::Rgba8888 && from.space == to.space {
                    if alpha == AlphaType::Premultiplied {
                        premultiply(&mut b);
                    }
                    w.bytes_mut().copy_from_slice(&b);
                } else {
                    crate::bitmap::convert(&from, &b, stride, &to, w.bytes_mut(), to.stride());
                }
            }
            Pixels::Words(words) => {
                let half: Vec<u8> = words
                    .iter()
                    .flat_map(|v| crate::raster::f32_to_f16(*v as f32 / 65535.0).to_le_bytes())
                    .collect();
                crate::bitmap::convert(&from, &half, stride, &to, w.bytes_mut(), to.stride());
            }
        }
    }
    Ok(out)
}

/// Shades of gray in a bitmap that has only alpha.
fn shades(raw: &Raw) -> Option<Bitmap> {
    let Pixels::Bytes(bytes) = &raw.pixels else { return None };
    let gray: Vec<u8> = bytes.as_chunks::<4>().0.iter().map(|p| p[0]).collect();
    Bitmap::from_bytes(ImageInfo::rgba(raw.width, raw.height).with_format(PixelFormat::Alpha8), &gray)
}

fn premultiply(bytes: &mut [u8]) {
    for p in bytes.as_chunks_mut::<4>().0 {
        let a = p[3] as u32;
        if a != 255 {
            for v in &mut p[..3] {
                *v = crate::raster::blit::mul255(*v as u32, a) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests;
