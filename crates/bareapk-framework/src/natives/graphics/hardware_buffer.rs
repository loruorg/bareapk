//! `HardwareBuffer`: pixels that several programs and chips share on a phone. Here they are plain memory.

use std::sync::Arc;

use bareapk_gfx::bitmap::{AlphaType, Bitmap, ImageInfo};
use bareapk_gfx::color::ColorSpace;
use bareapk_gfx::raster::PixelFormat;
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};

use super::bitmap::{BitmapPeer, NewBitmap, new_object, no_memory};
use super::canvas::CanvasPeer;
use super::peers::{SpacePeer, read_rect, write_rect};
use crate::natives::os::parcel;
use crate::natives::view::surface::Target;
use crate::screen::Picture;

/// The same pixels for OpenGL, after the app has made an image of the buffer.
#[cfg(feature = "code")]
pub(crate) type Drawn = Arc<parking_lot::Mutex<Option<Arc<dyn bareapk_gl::device::Texture>>>>;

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
    #[cfg(feature = "code")]
    pub drawn: Drawn,
}

const CLASS: &str = "android/hardware/HardwareBuffer";
/// `HardwareBuffer.BLOB`: bytes without a meaning.
const BLOB: i32 = 0x21;
const RGBA_8888: i32 = 1;

fn format_of(format: i32) -> Option<PixelFormat> {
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

pub(crate) fn is_known(format: i32) -> bool {
    format_of(format).is_some()
}

pub(crate) fn create(width: i32, height: i32, format: i32, layers: i32, usage: i64) -> Option<BufferPeer> {
    let pixels = format_of(format)?;
    let rows = height.checked_mul(layers).filter(|r| *r > 0)?;
    let size = u32::try_from(width).ok().filter(|w| *w > 0)?;
    let bitmap = Bitmap::new(ImageInfo::rgba(size, rows as u32).with_format(pixels))?;
    Some(BufferPeer { format, width, height, layers, ..BufferPeer::of(bitmap, usage) })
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
    env.new_object(CLASS, "(J)V", (Peer::new(env, BufferPeer::of(bitmap, USAGE)).raw(),))
}

/// `Bitmap.wrapHardwareBuffer`
fn to_bitmap(env: &Env, buffer: Ref, space: Option<Peer<SpacePeer>>) -> Result<Ref, Thrown> {
    let buffer = of_object(env, buffer)?;
    let mut bitmap = env.blocking(|| buffer.seen().clone());
    bitmap.set_color_space(space.map_or(ColorSpace::SRGB, |s| s.0));
    new_object(env, bitmap, NewBitmap { hardware: true, ..NewBitmap::default() })
}

fn write_parcel(env: &Env, b: Peer<BufferPeer>, to: Ref) -> Result<(), Thrown> {
    parcel::of_object(env, to)?.write_host(Arc::new(b.share()));
    Ok(())
}

fn read_parcel(env: &Env, from: Ref) -> Result<i64, Thrown> {
    let buffer = parcel::of_object(env, from)?.read_host::<BufferPeer>();
    Ok(buffer.map_or(0, |b| Peer::new(env, b.share()).raw()))
}

impl BufferPeer {
    /// A buffer with one layer that has the pixels of the bitmap.
    pub fn of(bitmap: Bitmap, usage: i64) -> Self {
        Self {
            format: number_of(bitmap.info().format),
            width: bitmap.width() as i32,
            height: bitmap.height() as i32,
            layers: 1,
            usage,
            bitmap,
            #[cfg(feature = "code")]
            drawn: Drawn::default(),
        }
    }

    /// Pixels from one row to the next.
    pub fn stride(&self) -> u32 {
        (self.bitmap.stride() / self.bitmap.info().format.bytes()) as u32
    }

    /// The pixels for a part of the system that reads them, with all that OpenGL has drawn.
    pub fn seen(&self) -> &Bitmap {
        #[cfg(feature = "code")]
        self.bring();
        &self.bitmap
    }

    /// Lets OpenGL have what a part of the system has written.
    pub fn changed(&self) {
        #[cfg(feature = "code")]
        self.give();
    }

    /// Another name for the same memory.
    pub fn share(&self) -> Self {
        Self {
            bitmap: self.bitmap.clone(),
            #[cfg(feature = "code")]
            drawn: self.drawn.clone(),
            ..*self
        }
    }
}

/// `GraphicBuffer`: the older name of the same thing, for the system itself.
const OLD_CLASS: &str = "android/graphics/GraphicBuffer";

fn lock_canvas(env: &Env, b: Peer<BufferPeer>, canvas: Ref, dirty: Ref) -> Result<bool, Thrown> {
    let raw = env.field::<i64>(canvas, "mNativeCanvasWrapper")?;
    let Some(canvas) = Peer::<CanvasPeer>::from_raw(env, raw) else { return Ok(false) };
    canvas.set_bitmap(env.blocking(|| b.seen()));
    let all = b.bitmap.info().bounds();
    if let Some(dirty) = dirty.non_null() {
        let part = read_rect(env, dirty)?.intersect(&all);
        canvas.clip(&part.to_rect());
        write_rect(env, dirty, part)?;
    }
    Ok(true)
}

fn unlock_canvas(env: &Env, b: Peer<BufferPeer>, canvas: Ref) -> Result<bool, Thrown> {
    let raw = env.field::<i64>(canvas, "mNativeCanvasWrapper")?;
    let Some(canvas) = Peer::<CanvasPeer>::from_raw(env, raw) else { return Ok(false) };
    canvas.leave_bitmap();
    env.blocking(|| b.changed());
    Ok(true)
}

fn register_old(reg: &mut Registry) {
    type H = Peer<BufferPeer>;
    reg.class(OLD_CLASS)
        .method(
            "nCreateGraphicBuffer",
            "(IIII)J",
            |env: &Env, width: i32, height: i32, format: i32, usage: i32| {
                create(width, height, format, 1, i64::from(usage)).map_or(0, |b| Peer::new(env, b).raw())
            },
        )
        .method(
            "nCreateFromHardwareBuffer",
            "(Landroid/hardware/HardwareBuffer;)Landroid/graphics/GraphicBuffer;",
            |env: &Env, from: Ref| {
                let b = of_object(env, from)?;
                let raw = Peer::new(env, b.share()).raw();
                env.new_object(OLD_CLASS, "(IIIIJ)V", (b.width, b.height, b.format, b.usage as i32, raw))
            },
        )
        .method("nDestroyGraphicBuffer", "(J)V", |_: &Env, b: H| b.free())
        .method("nLockCanvas", "(JLandroid/graphics/Canvas;Landroid/graphics/Rect;)Z", lock_canvas)
        .method("nUnlockCanvasAndPost", "(JLandroid/graphics/Canvas;)Z", unlock_canvas)
        .method("nWriteGraphicBufferToParcel", "(JLandroid/os/Parcel;)V", write_parcel)
        .method("nReadGraphicBufferFromParcel", "(Landroid/os/Parcel;)J", read_parcel);
    reg.class(CLASS).method(
        "nCreateFromGraphicBuffer",
        "(Landroid/graphics/GraphicBuffer;)J",
        |env: &Env, from: Ref| {
            let raw = env.field::<i64>(from, "mNativeObject")?;
            Ok::<i64, Thrown>(
                Peer::<BufferPeer>::from_raw(env, raw).map_or(0, |b| Peer::new(env, b.share()).raw()),
            )
        },
    );
}

/// `Surface.attachAndQueueBufferWithColorSpace`: shows a buffer as the next picture of a surface.
fn show(env: &Env, target: Peer<Target>, buffer: Ref, _space: i32) -> Result<i32, Thrown> {
    target.present(picture_of(env, &*of_object(env, buffer)?)?);
    Ok(0)
}

/// The pixels of a buffer as a picture for the screen. None when there is no memory for it.
pub(crate) fn pixels_of(buffer: &BufferPeer) -> Option<Picture> {
    let bitmap = buffer.seen();
    let (width, height) = (bitmap.width(), bitmap.height());
    let info = ImageInfo { alpha: AlphaType::Premultiplied, ..ImageInfo::rgba(width, height) };
    let shown = bitmap.converted(info)?;
    let pixels = shown.read().bytes()[..shown.byte_count()].to_vec();
    Some(Picture { width, height, pixels })
}

pub(crate) fn picture_of(env: &Env, buffer: &BufferPeer) -> Result<Picture, Thrown> {
    let made = env.blocking(|| pixels_of(buffer));
    made.ok_or_else(|| no_memory(env, buffer.bitmap.width(), buffer.bitmap.height()))
}

pub(super) fn register(reg: &mut Registry) {
    type H = Peer<BufferPeer>;
    register_old(reg);
    reg.class("android/view/Surface").method(
        "nativeAttachAndQueueBufferWithColorSpace",
        "(JLandroid/hardware/HardwareBuffer;I)I",
        show,
    );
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
                width > 0 && height > 0 && layers > 0 && format_of(format).is_some()
            },
        )
        .method("nGetNativeFinalizer", "()J", |env: &Env| Peer::<BufferPeer>::finalizer(env))
        .method("nGetWidth", "(J)I", |_: &Env, b: H| b.width)
        .method("nGetHeight", "(J)I", |_: &Env, b: H| b.height)
        .method("nGetFormat", "(J)I", |_: &Env, b: H| b.format)
        .method("nGetLayers", "(J)I", |_: &Env, b: H| b.layers)
        .method("nGetUsage", "(J)J", |_: &Env, b: H| b.usage)
        .method("nGetId", "(J)J", |_: &Env, b: H| b.bitmap.id() as i64)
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
