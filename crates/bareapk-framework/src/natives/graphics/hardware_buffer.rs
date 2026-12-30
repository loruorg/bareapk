//! `HardwareBuffer`: pixels that several programs and chips share on a phone. Here they are plain memory.

use bareapk_gfx::bitmap::{Bitmap, ImageInfo};
use bareapk_gfx::color::ColorSpace;
use bareapk_gfx::raster::PixelFormat;
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};

use super::bitmap::{BitmapPeer, NewBitmap, new_object};
use super::peers::SpacePeer;
use crate::natives::os::parcel;

/// The Rust side of a `HardwareBuffer`.
pub(crate) struct BufferPeer {
    /// The bytes. Buffers without pixels have one row.
    pub bitmap: Bitmap,
    /// The number of a `HardwareBuffer.Format`.
    pub format: i32,
    pub width: i32,
    pub height: i32,
    pub layers: i32,
    pub usage: i64,
}

const CLASS: &str = "android/hardware/HardwareBuffer";
/// `HardwareBuffer.BLOB`: bytes without a meaning.
const BLOB: i32 = 0x21;
const RGBA_8888: i32 = 1;

fn pixels_of(format: i32) -> Option<PixelFormat> {
    Some(match format {
        RGBA_8888 | 2 => PixelFormat::Rgba8888,
        4 => PixelFormat::Rgb565,
        0x16 => PixelFormat::RgbaF16,
        0x2b => PixelFormat::Rgba1010102,
        BLOB | 0x38 => PixelFormat::Alpha8,
        _ => return None,
    })
}

fn number_of(format: PixelFormat) -> i32 {
    match format {
        PixelFormat::Rgb565 => 4,
        PixelFormat::RgbaF16 => 0x16,
        PixelFormat::Rgba1010102 => 0x2b,
        PixelFormat::Alpha8 => 0x38,
        PixelFormat::Rgba8888 | PixelFormat::Rgba4444 => RGBA_8888,
    }
}

fn create(width: i32, height: i32, format: i32, layers: i32, usage: i64) -> Option<BufferPeer> {
    let pixels = pixels_of(format)?;
    let rows = height.checked_mul(layers).filter(|r| *r > 0)?;
    let size = u32::try_from(width).ok().filter(|w| *w > 0)?;
    let bitmap = Bitmap::new(ImageInfo::rgba(size, rows as u32).with_format(pixels))?;
    Some(BufferPeer { bitmap, format, width, height, layers, usage })
}

/// The buffer behind a `HardwareBuffer` object.
pub(crate) fn of_object(env: &Env, object: Ref) -> Result<Peer<BufferPeer>, Thrown> {
    let raw = env.field::<i64>(object, "mNativeObject")?;
    Peer::from_raw(env, raw).ok_or_else(|| env.throw_state("This HardwareBuffer has been closed"))
}

/// `Bitmap.getHardwareBuffer`. The buffer has the pixels of the bitmap, not a copy.
fn of_bitmap(env: &Env, b: Peer<BitmapPeer>) -> Result<Ref, Thrown> {
    // `USAGE_GPU_SAMPLED_IMAGE`
    const USAGE: i64 = 0x100;
    let bitmap = b.live(env)?;
    if !b.0.lock().hardware {
        return Err(env.throw_state("Hardware config is only supported config in Bitmap_getHardwareBuffer"));
    }
    let buffer = BufferPeer {
        format: number_of(bitmap.info().format),
        width: bitmap.width() as i32,
        height: bitmap.height() as i32,
        layers: 1,
        usage: USAGE,
        bitmap,
    };
    env.new_object(CLASS, "(J)V", (Peer::new(env, buffer).raw(),))
}

/// `Bitmap.wrapHardwareBuffer`
fn to_bitmap(env: &Env, buffer: Ref, space: Option<Peer<SpacePeer>>) -> Result<Ref, Thrown> {
    let mut bitmap = of_object(env, buffer)?.bitmap.clone();
    bitmap.set_color_space(space.map_or(ColorSpace::SRGB, |s| s.0));
    new_object(env, bitmap, NewBitmap { hardware: true, ..NewBitmap::default() })
}

/// Buffers stay in the process, so their number is enough. The one in the parcel lives as long as the runtime.
fn write_parcel(env: &Env, b: Peer<BufferPeer>, to: Ref) -> Result<(), Thrown> {
    let kept = Peer::new(env, b.share());
    parcel::of_object(env, to)?.write_i64(kept.raw());
    Ok(())
}

fn read_parcel(env: &Env, from: Ref) -> Result<i64, Thrown> {
    let raw = parcel::of_object(env, from)?.read_i64();
    Ok(Peer::<BufferPeer>::from_raw(env, raw).map_or(0, |b| Peer::new(env, b.share()).raw()))
}

impl BufferPeer {
    /// Another name for the same memory.
    fn share(&self) -> Self {
        Self { bitmap: self.bitmap.clone(), ..*self }
    }
}

pub(super) fn register(reg: &mut Registry) {
    type H = Peer<BufferPeer>;
    reg.class(CLASS)
        .method(
            "nCreateHardwareBuffer",
            "(IIIIJ)J",
            |env: &Env, width: i32, height: i32, format: i32, layers: i32, usage: i64| {
                create(width, height, format, layers, usage).map_or(0, |b| Peer::new(env, b).raw())
            },
        )
        .method(
            "nIsSupported",
            "(IIIIJ)Z",
            |_: &Env, width: i32, height: i32, format: i32, layers: i32, _usage: i64| {
                width > 0 && height > 0 && layers > 0 && pixels_of(format).is_some()
            },
        )
        .method("nGetNativeFinalizer", "()J", |env: &Env| Peer::<BufferPeer>::finalizer(env))
        .method("nGetWidth", "(J)I", |_: &Env, b: H| b.width)
        .method("nGetHeight", "(J)I", |_: &Env, b: H| b.height)
        .method("nGetFormat", "(J)I", |_: &Env, b: H| b.format)
        .method("nGetLayers", "(J)I", |_: &Env, b: H| b.layers)
        .method("nGetUsage", "(J)J", |_: &Env, b: H| b.usage)
        .method("nGetId", "(J)J", |_: &Env, b: H| b.bitmap.address() as i64)
        .method("nEstimateSize", "(J)J", |_: &Env, b: H| b.bitmap.allocation() as i64)
        .method("nWriteHardwareBufferToParcel", "(JLandroid/os/Parcel;)V", write_parcel)
        .method("nReadHardwareBufferFromParcel", "(Landroid/os/Parcel;)J", read_parcel);
    reg.class("android/graphics/Bitmap")
        .method("nativeGetHardwareBuffer", "(J)Landroid/hardware/HardwareBuffer;", of_bitmap)
        .method(
            "nativeWrapHardwareBufferBitmap",
            "(Landroid/hardware/HardwareBuffer;J)Landroid/graphics/Bitmap;",
            to_bitmap,
        );
}
