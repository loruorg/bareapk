//! Decoding to a wanted size, as `ImageDecoder.setTargetSize` and `setCrop` do.

use super::{
    DecodeOptions, FileFormat, Orientation, Picture, PictureError, PictureInfo, decode_alone, gain, inspect,
    sampled_size,
};
use crate::bitmap::{AlphaType, Bitmap, ImageInfo};
use crate::canvas::{Paint, Surface};
use crate::color::Color;
use crate::geom::{IRect, Matrix};
use crate::raster::{BlendMode, PixelFormat};

/// How large a picture becomes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    /// Size of the whole picture after it was turned upright.
    pub width: u32,
    pub height: u32,
    /// The part of it that is wanted.
    pub crop: Option<IRect>,
}

/// The best sample size for a target, and the size that comes out of it. That size is smaller than the target only when
/// the file has too few pixels.
fn best_sample(info: &PictureInfo, wanted: (u32, u32)) -> (u32, (u32, u32)) {
    let whole = (info.width, info.height);
    let wanted = (wanted.0.max(1), wanted.1.max(1));
    if whole == wanted || whole.0 < wanted.0 || whole.1 < wanted.1 {
        return (1, whole);
    }
    let fits = |size: (u32, u32)| size.0 >= wanted.0 && size.1 >= wanted.1;
    let mut sample = (whole.0 / wanted.0).min(whole.1 / wanted.1);
    while sample > 1 && !fits(sampled_size(info, sample)) {
        sample -= 1;
    }
    // Blocks of a JPEG file round up, so a larger number can fit too.
    while sampled_size(info, sample) != wanted
        && fits(sampled_size(info, sample + 1))
        && sampled_size(info, sample + 1) != sampled_size(info, sample)
    {
        sample += 1;
    }
    (sample, sampled_size(info, sample))
}

/// Scales a bitmap together with its gain map.
pub fn resize(b: &Bitmap, width: u32, height: u32) -> Option<Bitmap> {
    let scale = (width as f32 / b.width().max(1) as f32, height as f32 / b.height().max(1) as f32);
    let sized = |b: &Bitmap, width, height| {
        let m =
            Matrix::scale(width as f32 / b.width().max(1) as f32, height as f32 / b.height().max(1) as f32);
        redraw(b, &m, width, height)
    };
    let mut out = sized(b, width, height)?;
    let size = |v: u32, scale: f32| ((v as f32 * scale).round() as u32).max(1);
    out.gain = b
        .gain
        .as_ref()
        .and_then(|g| g.with(|map| sized(map, size(map.width(), scale.0), size(map.height(), scale.1))));
    Some(out)
}

/// Cuts a part out of a bitmap and out of its gain map.
pub fn cut(b: &Bitmap, part: IRect) -> Option<Bitmap> {
    let mut out = b.cropped(part)?;
    out.gain = b.gain.as_ref().and_then(|g| {
        g.with(|map| {
            let (picture, own) = ((b.width(), b.height()), (map.width(), map.height()));
            map.cropped(gain::part_of_map(&part, picture, own).intersect(&map.info().bounds()))
        })
    });
    Some(out)
}

/// Draws a bitmap with a matrix into a new one of the same format.
pub fn redraw(b: &Bitmap, m: &Matrix, width: u32, height: u32) -> Option<Bitmap> {
    let own = *b.info();
    let flat = |i: ImageInfo| match i.alpha {
        AlphaType::Unpremultiplied => ImageInfo { alpha: AlphaType::Premultiplied, ..i },
        _ => i,
    };
    let from = if own.alpha == AlphaType::Unpremultiplied { b.converted(flat(own))? } else { b.clone() };
    let out = Bitmap::new(flat(ImageInfo { width, height, ..own }))?;
    let paint = Paint { filter_bitmap: true, anti_alias: false, ..Paint::fill(Color::BLACK) };
    Surface::new(&out).draw(|p| p.draw_bitmap_matrix(&from, m, &paint.with_blend(BlendMode::Src)));
    if own.alpha == AlphaType::Unpremultiplied {
        out.converted(ImageInfo { width, height, ..own })
    } else {
        Some(out)
    }
}

/// Whether a target needs more than a sample size. Pixels that are not premultiplied cannot be scaled then.
pub fn needs_scaling(info: &PictureInfo, width: u32, height: u32) -> bool {
    let (_, size) = best_sample(info, (width, height));
    // WebP files are made smaller while they are decoded.
    let is_smaller = width <= info.width && height <= info.height;
    size != (width, height) && !(info.format == FileFormat::Webp && is_smaller)
}

/// Decodes a picture, turns it upright, scales it and cuts it. The sample size of the options has no effect.
pub fn decode_to(bytes: &[u8], target: &Target, options: &DecodeOptions) -> Result<Picture, PictureError> {
    let info = inspect(bytes)?;
    let turn = Orientation::read(bytes);
    let mut picture = decode_turned(bytes, &info, turn, target, options)?;
    if info.format == FileFormat::Jpeg {
        let size = if turn.swaps() { (info.height, info.width) } else { (info.width, info.height) };
        picture.bitmap.gain = gain::decode_to(bytes, size, turn, target);
    }
    Ok(picture)
}

/// As [`decode_to`], but the work is done when somebody needs the pixels. Nobody hears of a flaw then, so this is for files that
/// are known to be good. None for a picture whose form is only known after the work.
pub fn decode_later(
    bytes: impl AsRef<[u8]> + Send + Sync + 'static,
    info: &PictureInfo,
    target: &Target,
    options: &DecodeOptions,
) -> Option<Bitmap> {
    let wanted = options.format.unwrap_or(PixelFormat::Rgba8888);
    let format = if options.exact { wanted } else { info.output_format(wanted) };
    if info.format != FileFormat::Png
        || format != PixelFormat::Rgba8888
        || target.crop.is_some()
        || !Orientation::read(bytes.as_ref()).is_upright()
    {
        return None;
    }
    let alpha = match (info.has_alpha, options.unpremultiplied) {
        (false, _) => AlphaType::Opaque,
        (true, true) => AlphaType::Unpremultiplied,
        (true, false) => AlphaType::Premultiplied,
    };
    let (width, height) = (target.width, target.height);
    let made = ImageInfo { width, height, format, alpha, space: options.space.unwrap_or(info.space) };
    let (target, options) = (*target, options.clone());
    Bitmap::later(made, move || Some(decode_to(bytes.as_ref(), &target, &options).ok()?.bitmap))
}

/// As [`decode_to`], but with a known orientation and without the gain map.
pub(super) fn decode_turned(
    bytes: &[u8],
    info: &PictureInfo,
    turn: Orientation,
    target: &Target,
    options: &DecodeOptions,
) -> Result<Picture, PictureError> {
    let whole = IRect::new(0, 0, target.width as i32, target.height as i32);
    let part = target.crop.unwrap_or(whole);
    if part.is_empty() || !whole.contains(&part) {
        return Err(PictureError::BadOptions("the part is outside of the picture"));
    }
    let swap = |(w, h): (u32, u32)| if turn.swaps() { (h, w) } else { (w, h) };
    let lying = swap((target.width, target.height));
    let (sample, size) = best_sample(info, lying);
    let picture = decode_alone(bytes, info, &DecodeOptions { sample, region: None, ..options.clone() })?;
    if size == lying && turn.is_upright() && part == whole {
        return Ok(picture);
    }
    let scale = Matrix::scale(lying.0 as f32 / size.0 as f32, lying.1 as f32 / size.1 as f32);
    let m = Matrix::translate(-part.left as f32, -part.top as f32)
        .concat(&turn.matrix(target.width as f32, target.height as f32))
        .concat(&scale);
    let (width, height) = (part.width() as u32, part.height() as u32);
    let bitmap = redraw(&picture.bitmap, &m, width, height).ok_or(PictureError::TooLarge(width, height))?;
    Ok(Picture { bitmap, ..picture })
}

#[cfg(test)]
mod tests {
    use super::super::{EncodeFormat, encode};
    use super::*;

    /// Red left, blue right.
    fn file(format: EncodeFormat) -> Vec<u8> {
        let b = Bitmap::new(ImageInfo::rgba(64, 32)).unwrap();
        b.erase(Color::new(0.0, 0.0, 1.0, 1.0));
        Surface::new(&b).draw(|p| {
            let red = Paint::fill(Color::new(1.0, 0.0, 0.0, 1.0));
            p.draw_rect(&crate::geom::Rect::new(0.0, 0.0, 32.0, 32.0), &red);
        });
        let mut out = Vec::new();
        assert!(encode(&b, format, &mut out));
        out
    }

    #[test]
    fn sizes_and_parts() {
        let png = file(EncodeFormat::Png);
        let options = DecodeOptions::default();
        for (width, height) in [(64, 32), (32, 16), (20, 10), (100, 100), (1, 1)] {
            let b = decode_to(&png, &Target { width, height, crop: None }, &options).unwrap().bitmap;
            assert_eq!((b.width(), b.height()), (width, height));
            if width > 1 {
                assert_eq!(b.pixel(0, 0).map(|c| c.to_argb()), Some(0xffff_0000), "{width}");
                assert_eq!(b.pixel(width - 1, 0).map(|c| c.to_argb()), Some(0xff00_00ff), "{width}");
            }
        }
        let crop = Some(IRect::new(30, 0, 34, 2));
        let b = decode_to(&png, &Target { width: 64, height: 32, crop }, &options).unwrap().bitmap;
        let row: Vec<u32> = (0..4).map(|x| b.pixel(x, 1).unwrap().to_argb()).collect();
        assert_eq!(row, [0xffff_0000, 0xffff_0000, 0xff00_00ff, 0xff00_00ff]);
        let crop = Some(IRect::new(30, 0, 65, 2));
        assert!(decode_to(&png, &Target { width: 64, height: 32, crop }, &options).is_err());
    }

    #[test]
    fn later_is_the_same() {
        let clear = Bitmap::new(ImageInfo::rgba(5, 3)).unwrap();
        clear.erase(Color::new(0.0, 1.0, 0.0, 0.5));
        let mut half = Vec::new();
        assert!(encode(&clear, EncodeFormat::Png, &mut half));
        for (png, unpremultiplied) in [(file(EncodeFormat::Png), false), (half.clone(), false), (half, true)]
        {
            let info = inspect(&png).unwrap();
            let options = DecodeOptions { unpremultiplied, ..DecodeOptions::default() };
            let mut sizes = vec![(info.width, info.height)];
            if !unpremultiplied {
                sizes.extend([
                    (info.width * 2, info.height),
                    (info.width.div_ceil(2), info.height.div_ceil(2)),
                ]);
            }
            for (width, height) in sizes {
                let target = Target { width, height, crop: None };
                let now = decode_to(&png, &target, &options).unwrap().bitmap;
                let later = decode_later(png.clone(), &info, &target, &options).unwrap();
                assert_eq!(later.info(), now.info());
                assert_eq!(later.read().bytes(), now.read().bytes(), "{width}x{height}");
                let part = Target { crop: Some(IRect::new(0, 0, 1, 1)), ..target };
                assert!(decode_later(png.clone(), &info, &part, &options).is_none());
            }
        }
        let jpeg = file(EncodeFormat::Jpeg(90));
        let target = Target { width: 64, height: 32, crop: None };
        let options = DecodeOptions::default();
        assert!(decode_later(jpeg.clone(), &inspect(&jpeg).unwrap(), &target, &options).is_none());
    }

    #[test]
    fn turned_photos() {
        let jpeg = file(EncodeFormat::Jpeg(100));
        // Turned to the right by a quarter: the left side of the file is at the top.
        let exif = b"\xff\xe1\0\x22Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0";
        let turned = [&jpeg[..2], exif, &jpeg[2..]].concat();
        let b = decode_to(&turned, &Target { width: 32, height: 64, crop: None }, &DecodeOptions::default());
        let b = b.unwrap().bitmap;
        let (top, bottom) = (b.pixel(16, 4).unwrap(), b.pixel(16, 60).unwrap());
        assert!(top.r > 0.9 && top.b < 0.1 && bottom.b > 0.9 && bottom.r < 0.1, "{top:?} {bottom:?}");
    }
}
