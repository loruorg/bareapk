//! The pixels of a `Bitmap`: single colors, arrays, buffers and parcels.

use bareapk_gfx::bitmap::{AlphaType, Bitmap, ImageInfo, convert};
use bareapk_gfx::color::{Color, ColorSpace, Transfer};
use bareapk_gfx::geom::IRect;
use bareapk_gfx::raster::{PixelFormat, f32_to_f16};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};

use super::bitmap::{BitmapPeer, NewBitmap, new_object, no_memory};
use super::peers::{SpacePeer, color};
use super::streams::BufferPart;
use crate::natives::os::parcel;

type B = Peer<BitmapPeer>;
/// Left, top, width and height.
type Part = (i32, i32, i32, i32);

/// Colors of Java: sRGB, 8 bits each, alpha not multiplied into them.
fn java_colors(width: u32, height: u32) -> ImageInfo {
    ImageInfo { alpha: AlphaType::Unpremultiplied, ..ImageInfo::rgba(width, height) }
}

/// The part as unsigned numbers, if it lies in the bitmap.
fn check(env: &Env, bitmap: &Bitmap, (x, y, width, height): Part) -> Result<[usize; 4], Thrown> {
    let part = IRect::new(x, y, x.saturating_add(width), y.saturating_add(height));
    if x < 0 || y < 0 || width < 0 || height < 0 || !bitmap.info().bounds().contains(&part) {
        return Err(env.throw_argument("the pixels are outside of the bitmap"));
    }
    Ok([x, y, width, height].map(|v| v as usize))
}

/// Where a row begins in an array. Rows can go backwards.
fn row_start(offset: i32, stride: i32, row: usize) -> i32 {
    offset.saturating_add(stride.saturating_mul(row as i32))
}

/// Writes colors of an array of Java into a part of a bitmap.
pub(super) fn write_colors(
    env: &Env,
    bitmap: &Bitmap,
    colors: Ref,
    offset: i32,
    stride: i32,
    part: Part,
) -> Result<(), Thrown> {
    let [x, y, width, height] = check(env, bitmap, part)?;
    if width == 0 || height == 0 {
        return Ok(());
    }
    let mut row = vec![0i32; width];
    let mut bytes = Vec::with_capacity(width * height * 4);
    for i in 0..height {
        env.array_range::<i32>(colors, row_start(offset, stride, i), width as i32)?.read(0, &mut row);
        bytes.extend(row.iter().flat_map(|c| {
            let [a, r, g, b] = c.to_be_bytes();
            [r, g, b, a]
        }));
    }
    let info = *bitmap.info();
    let to = ImageInfo { width: width as u32, height: height as u32, ..info };
    let start = y * bitmap.stride() + x * info.format.bytes();
    let mut pixels = bitmap.write();
    convert(
        &java_colors(to.width, to.height),
        &bytes,
        width * 4,
        &to,
        &mut pixels.bytes_mut()[start..],
        bitmap.stride(),
    );
    Ok(())
}

/// A part of a bitmap as colors of Java.
fn read_colors(bitmap: &Bitmap, [x, y, width, height]: [usize; 4]) -> Vec<i32> {
    let mut info = *bitmap.info();
    if info.alpha == AlphaType::Opaque && info.format.has_alpha() {
        // Apps see the alpha that they have written, although drawing ignores it.
        info.alpha = AlphaType::Unpremultiplied;
    }
    let from = ImageInfo { width: width as u32, height: height as u32, ..info };
    let start = y * bitmap.stride() + x * info.format.bytes();
    let mut bytes = vec![0; width * height * 4];
    let pixels = bitmap.read();
    let to = java_colors(from.width, from.height);
    convert(&from, &pixels.bytes()[start..], bitmap.stride(), &to, &mut bytes, width * 4);
    bytes.as_chunks::<4>().0.iter().map(|[r, g, b, a]| i32::from_be_bytes([*a, *r, *g, *b])).collect()
}

fn get_pixels(
    env: &Env,
    b: B,
    to: Ref,
    offset: i32,
    stride: i32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> Result<(), Thrown> {
    let bitmap = b.live(env)?;
    let part = check(env, &bitmap, (x, y, width, height))?;
    if part[2] == 0 || part[3] == 0 {
        return Ok(());
    }
    let colors = read_colors(&bitmap, part);
    for (i, row) in colors.chunks(part[2]).enumerate() {
        env.array_range::<i32>(to, row_start(offset, stride, i), width)?.write(0, row);
    }
    Ok(())
}

fn set_pixels(
    env: &Env,
    b: B,
    from: Ref,
    offset: i32,
    stride: i32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> Result<(), Thrown> {
    write_colors(env, &b.live(env)?, from, offset, stride, (x, y, width, height))
}

fn get_pixel(env: &Env, b: B, x: i32, y: i32) -> Result<i32, Thrown> {
    let bitmap = b.live(env)?;
    let part = check(env, &bitmap, (x, y, 1, 1))?;
    Ok(read_colors(&bitmap, part)[0])
}

/// The color of a pixel in the color space of the bitmap, as four half floats with red in the lowest bits.
fn get_color(env: &Env, b: B, x: i32, y: i32) -> Result<i64, Thrown> {
    let color = b.live(env)?.pixel(x as u32, y as u32).unwrap_or(Color::TRANSPARENT);
    let parts = [color.a, color.b, color.g, color.r].map(|v| i64::from(f32_to_f16(v)));
    Ok(parts.iter().fold(0, |all, part| all << 16 | part))
}

fn set_pixel(env: &Env, b: B, x: i32, y: i32, color: i32) -> Result<(), Thrown> {
    let bitmap = b.live(env)?;
    let [x, y, ..] = check(env, &bitmap, (x, y, 1, 1))?;
    let info = *bitmap.info();
    let to = ImageInfo { width: 1, height: 1, ..info };
    let [a, r, g, b] = color.to_be_bytes();
    let start = y * bitmap.stride() + x * info.format.bytes();
    let mut pixels = bitmap.write();
    convert(&java_colors(1, 1), &[r, g, b, a], 4, &to, &mut pixels.bytes_mut()[start..], bitmap.stride());
    Ok(())
}

fn erase(env: &Env, b: B, color: Color, space: &ColorSpace) -> Result<(), Thrown> {
    let bitmap = b.live(env)?;
    env.blocking(|| bitmap.erase_in(color, space));
    Ok(())
}

fn erase_long(env: &Env, b: B, space: Option<Peer<SpacePeer>>, long: i64) -> Result<(), Thrown> {
    let space = space.map_or(ColorSpace::SRGB, |s| s.0);
    erase(env, b, color(long), &space)
}

fn to_buffer(env: &Env, b: B, buffer: Ref) -> Result<(), Thrown> {
    let bitmap = b.live(env)?;
    let buffer = BufferPart::new(env, buffer)?;
    let pixels = bitmap.read();
    buffer.write(&pixels.bytes()[..bitmap.byte_count()]);
    Ok(())
}

fn from_buffer(env: &Env, b: B, buffer: Ref) -> Result<(), Thrown> {
    let bitmap = b.live(env)?;
    let buffer = BufferPart::new(env, buffer)?;
    let count = bitmap.byte_count();
    buffer.read(&mut bitmap.write().bytes_mut()[..count]);
    Ok(())
}

fn format_number(format: PixelFormat) -> i32 {
    match format {
        PixelFormat::Alpha8 => 1,
        PixelFormat::Rgb565 => 2,
        PixelFormat::Rgba4444 => 3,
        PixelFormat::Rgba8888 => 4,
        PixelFormat::Rgba1010102 => 5,
        PixelFormat::RgbaF16 => 6,
    }
}

fn format_of(number: i32) -> Option<PixelFormat> {
    let all = [
        PixelFormat::Alpha8,
        PixelFormat::Rgb565,
        PixelFormat::Rgba4444,
        PixelFormat::Rgba8888,
        PixelFormat::Rgba1010102,
        PixelFormat::RgbaF16,
    ];
    all.into_iter().find(|f| format_number(*f) == number)
}

fn write_parcel(env: &Env, b: B, density: i32, to: Ref) -> Result<bool, Thrown> {
    if to.is_null() {
        return Ok(false);
    }
    let state = b.0.lock().clone();
    let bitmap = state.bitmap.ok_or_else(|| env.throw_state("Can't parcel a recycled bitmap"))?;
    let info = *bitmap.info();
    let parcel = parcel::of_object(env, to)?;
    let alpha = match info.alpha {
        AlphaType::Opaque => 1,
        AlphaType::Premultiplied => 2,
        AlphaType::Unpremultiplied => 3,
    };
    for number in [
        i32::from(state.immutable),
        format_number(info.format),
        alpha,
        info.width as i32,
        info.height as i32,
        density,
    ] {
        parcel.write_i32(number);
    }
    let t = info.space.transfer;
    for number in [t.g, t.a, t.b, t.c, t.d, t.e, t.f].iter().chain(&info.space.to_xyz) {
        parcel.write_f32(*number);
    }
    let pixels = bitmap.read();
    parcel.write_picture(&pixels.bytes()[..bitmap.byte_count()]);
    Ok(true)
}

fn read_parcel(env: &Env, from: Ref) -> Result<Ref, Thrown> {
    let broken = || env.throw("android/os/BadParcelableException", "the parcel has no bitmap here");
    let parcel = parcel::of_object(env, from)?;
    let [immutable, format, alpha, width, height, density] = std::array::from_fn(|_| parcel.read_i32());
    let numbers: [f32; 16] = std::array::from_fn(|_| parcel.read_f32());
    let [g, a, b, c, d, e, f, ..] = numbers;
    let to_xyz = std::array::from_fn(|i| numbers[i + 7]);
    let format = format_of(format).filter(|_| width >= 0 && height >= 0).ok_or_else(broken)?;
    let (width, height) = (width as u32, height as u32);
    let info = ImageInfo {
        width,
        height,
        format,
        alpha: match alpha {
            1 => AlphaType::Opaque,
            2 => AlphaType::Premultiplied,
            _ => AlphaType::Unpremultiplied,
        },
        space: ColorSpace { transfer: Transfer { g, a, b, c, d, e, f }, to_xyz },
    };
    let size = info.stride() as u64 * u64::from(height);
    let read = |bytes: &[u8]| (bytes.len() as u64 == size).then(|| Bitmap::from_bytes(info, bytes));
    let bitmap = parcel.read_picture(read).flatten().ok_or_else(broken)?;
    let bitmap = bitmap.ok_or_else(|| no_memory(env, width, height))?;
    // The pixels of hardware bitmaps come out as usual ones.
    let mutable = immutable == 0;
    let how = NewBitmap { mutable, shared: !mutable, density: Some(density), ..NewBitmap::default() };
    new_object(env, bitmap, how)
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/graphics/Bitmap")
        .method("nativeErase", "(JI)V", |env: &Env, b: B, c: i32| {
            erase(env, b, Color::from_argb(c as u32), &ColorSpace::SRGB)
        })
        .method("nativeErase", "(JJJ)V", erase_long)
        .method("nativeGetPixel", "(JII)I", get_pixel)
        .method("nativeGetColor", "(JII)J", get_color)
        .method("nativeGetPixels", "(J[IIIIIII)V", get_pixels)
        .method("nativeSetPixel", "(JIII)V", set_pixel)
        .method("nativeSetPixels", "(J[IIIIIII)V", set_pixels)
        .method("nativeCopyPixelsToBuffer", "(JLjava/nio/Buffer;)V", to_buffer)
        .method("nativeCopyPixelsFromBuffer", "(JLjava/nio/Buffer;)V", from_buffer)
        .method("nativeCreateFromParcel", "(Landroid/os/Parcel;)Landroid/graphics/Bitmap;", read_parcel)
        .method("nativeWriteToParcel", "(JILandroid/os/Parcel;)Z", write_parcel);
}
