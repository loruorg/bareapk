//! `Bitmap`: creation, copies and what a bitmap knows about itself. Its pixels are in `pixels.rs`.

use std::sync::Arc;

use bareapk_gfx::bitmap::{AlphaType, Bitmap, ImageInfo};
use bareapk_gfx::color::ColorSpace;
use bareapk_gfx::filter::extract_alpha;
use bareapk_gfx::picture::{EncodeFormat, encode};
use bareapk_gfx::raster::PixelFormat;
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::gainmap::{self, Gainmap, GainmapPeer};
use super::paint::{PaintRef, paint_or_default};
use super::peers::SpacePeer;
use super::streams::JavaOutput;

/// The number of `Bitmap.Config.HARDWARE`.
pub(super) const HARDWARE: i32 = 7;

/// `Bitmap.Config`, by the numbers of the platform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Config {
    Unknown,
    Hardware,
    Pixels(PixelFormat),
}

impl Config {
    pub fn from_number(number: i32) -> Self {
        Self::Pixels(match number {
            1 => PixelFormat::Alpha8,
            3 => PixelFormat::Rgb565,
            // 4444 is out of use. The platform gives 8888 in its place.
            4 | 5 => PixelFormat::Rgba8888,
            6 => PixelFormat::RgbaF16,
            HARDWARE => return Self::Hardware,
            8 => PixelFormat::Rgba1010102,
            _ => return Self::Unknown,
        })
    }

    /// The format of the pixels in memory. Unknown and hardware bitmaps have 8888.
    pub fn format(self) -> PixelFormat {
        if let Self::Pixels(format) = self { format } else { PixelFormat::Rgba8888 }
    }
}

pub(super) fn number_of(format: PixelFormat) -> i32 {
    match format {
        PixelFormat::Alpha8 => 1,
        PixelFormat::Rgb565 => 3,
        PixelFormat::Rgba4444 => 4,
        PixelFormat::Rgba8888 => 5,
        PixelFormat::RgbaF16 => 6,
        PixelFormat::Rgba1010102 => 8,
    }
}

/// `Bitmap`.
pub(crate) struct BitmapPeer(pub(super) Mutex<State>);

#[derive(Clone)]
pub(super) struct State {
    /// None after `recycle`.
    pub bitmap: Option<Bitmap>,
    /// What was true when `recycle` came. Apps can ask for it later.
    last: Option<Facts>,
    pub immutable: bool,
    pub hardware: bool,
    /// Its pixels were made for sending to other processes.
    pub shared: bool,
    pub gainmap: Option<Arc<Gainmap>>,
}

/// What a bitmap knows about itself without its pixels.
#[derive(Clone, Copy)]
struct Facts {
    info: ImageInfo,
    stride: usize,
    allocation: usize,
    generation: u32,
    mipmaps: bool,
}

impl State {
    fn facts(&self) -> Option<Facts> {
        let of = |b: &Bitmap| Facts {
            info: *b.info(),
            stride: b.stride(),
            allocation: b.allocation(),
            generation: b.generation(),
            mipmaps: b.mipmaps,
        };
        self.bitmap.as_ref().map(of).or(self.last)
    }

    fn recycle(&mut self) {
        self.last = self.facts();
        self.bitmap = None;
    }
}

/// How a new `Bitmap` object of Java begins.
#[derive(Default)]
pub(crate) struct NewBitmap {
    pub mutable: bool,
    pub hardware: bool,
    pub shared: bool,
    /// 0 for the density of the display.
    pub density: Option<i32>,
    pub nine_patch: Option<Ref>,
    pub insets: Option<Ref>,
    pub gainmap: Option<Arc<Gainmap>>,
}

impl BitmapPeer {
    /// The bitmap, or None after `recycle`.
    pub fn get(&self) -> Option<Bitmap> {
        self.0.lock().bitmap.clone()
    }

    pub fn live(&self, env: &Env) -> Result<Bitmap, Thrown> {
        self.get().ok_or_else(|| env.throw_state("this bitmap was recycled"))
    }

    fn change(&self, f: impl FnOnce(&mut Bitmap)) {
        if let Some(bitmap) = &mut self.0.lock().bitmap {
            f(bitmap);
        }
    }

    fn facts(&self) -> Option<Facts> {
        self.0.lock().facts()
    }

    fn info(&self) -> Option<ImageInfo> {
        self.facts().map(|f| f.info)
    }
}

/// Makes the Java object for a bitmap.
pub(crate) fn new_object(env: &Env, bitmap: Bitmap, how: NewBitmap) -> Result<Ref, Thrown> {
    let info = *bitmap.info();
    let state = State {
        bitmap: Some(bitmap),
        last: None,
        immutable: !how.mutable,
        hardware: how.hardware,
        shared: how.shared,
        gainmap: how.gainmap,
    };
    let peer = Peer::new(env, BitmapPeer(Mutex::new(state)));
    let premultiplied = info.alpha != AlphaType::Unpremultiplied;
    env.new_object(
        "android/graphics/Bitmap",
        "(JIIIZ[BLandroid/graphics/NinePatch$InsetStruct;Z)V",
        (
            peer.raw(),
            info.width as i32,
            info.height as i32,
            how.density.unwrap_or(-1),
            premultiplied,
            how.nine_patch.unwrap_or(Ref::NULL),
            how.insets.unwrap_or(Ref::NULL),
            true,
        ),
    )
}

/// The bitmap behind a `Bitmap` object.
pub(crate) fn of_object(env: &Env, object: Ref) -> Result<Peer<BitmapPeer>, Thrown> {
    let raw = env.field::<i64>(object, "mNativePtr")?;
    Peer::from_raw(env, raw).ok_or_else(|| env.throw_state("this bitmap was freed"))
}

pub(crate) fn no_memory(env: &Env, width: u32, height: u32) -> Thrown {
    env.throw("java/lang/OutOfMemoryError", &format!("no memory for a bitmap of {width} x {height} pixels"))
}

fn create(
    env: &Env,
    colors: Ref,
    offset: i32,
    stride: i32,
    width: i32,
    height: i32,
    config: i32,
    mutable: bool,
    space: Option<Peer<SpacePeer>>,
) -> Result<Ref, Thrown> {
    let format = Config::from_number(config).format();
    let (w, h) = (width.max(0) as u32, height.max(0) as u32);
    if let Some(colors) = colors.non_null()
        && (env.array_len(colors) as u64) < u64::from(stride.unsigned_abs()) * u64::from(h)
    {
        return Err(env.throw("java/lang/ArrayIndexOutOfBoundsException", "too few colors for the bitmap"));
    }
    let space = space.filter(|_| format != PixelFormat::Alpha8).map_or(ColorSpace::SRGB, |s| s.0);
    let info = ImageInfo { space, ..ImageInfo::rgba(w, h) }.with_format(format);
    let bitmap = Bitmap::new(info).ok_or_else(|| no_memory(env, w, h))?;
    if let Some(colors) = colors.non_null() {
        super::pixels::write_colors(env, &bitmap, colors, offset, stride, (0, 0, width, height))?;
    }
    new_object(env, bitmap, NewBitmap { mutable, ..NewBitmap::default() })
}

/// A copy with other pixels. Bitmaps with only alpha have no color space, so they become sRGB.
pub(super) fn copy_as(from: &Bitmap, format: PixelFormat) -> Option<Bitmap> {
    let mut to = from.info().with_format(format);
    if from.info().format == PixelFormat::Rgb565 {
        to.alpha = AlphaType::Opaque;
    }
    if format == PixelFormat::Alpha8 {
        to.space = from.info().space;
    }
    from.converted(to)
}

fn copy(env: &Env, from: Peer<BitmapPeer>, config: i32, mutable: bool) -> Result<Ref, Thrown> {
    let state = from.0.lock().clone();
    let Some(bitmap) = state.bitmap else { return Ok(Ref::NULL) };
    let config = Config::from_number(config);
    let hardware = config == Config::Hardware;
    let format = match (hardware, bitmap.info().format) {
        // The memory of a graphics card takes these as they are.
        (true, same @ (PixelFormat::RgbaF16 | PixelFormat::Rgba1010102 | PixelFormat::Alpha8)) => same,
        _ => config.format(),
    };
    let info = *bitmap.info();
    let made = env.blocking(|| copy_as(&bitmap, format));
    let made = made.ok_or_else(|| no_memory(env, info.width, info.height))?;
    new_object(
        env,
        made,
        NewBitmap { mutable: mutable && !hardware, hardware, gainmap: state.gainmap, ..NewBitmap::default() },
    )
}

/// A copy that no one can change, for sending it elsewhere.
fn frozen_copy(env: &Env, from: Peer<BitmapPeer>, config: Option<i32>) -> Result<Ref, Thrown> {
    let bitmap = from.live(env)?;
    let format = config.map_or(bitmap.info().format, |c| Config::from_number(c).format());
    let made = env.blocking(|| copy_as(&bitmap, format));
    let made = made.ok_or_else(|| no_memory(env, bitmap.width(), bitmap.height()))?;
    new_object(env, made, NewBitmap { shared: true, ..NewBitmap::default() })
}

fn reconfigure(
    env: &Env,
    b: Peer<BitmapPeer>,
    width: i32,
    height: i32,
    config: i32,
    premultiplied: bool,
) -> Result<(), Thrown> {
    let mut state = b.0.lock();
    let Some(bitmap) = &mut state.bitmap else {
        return Err(env.throw_argument("the bitmap was recycled"));
    };
    let old = *bitmap.info();
    let format = Config::from_number(config).format();
    let keeps_opaque = old.format != PixelFormat::Rgb565 && old.alpha == AlphaType::Opaque;
    let alpha = match (keeps_opaque, premultiplied) {
        (true, _) => AlphaType::Opaque,
        (_, true) => AlphaType::Premultiplied,
        _ => AlphaType::Unpremultiplied,
    };
    let info = ImageInfo { width: width as u32, height: height as u32, alpha, ..old }.with_format(format);
    if width < 0 || height < 0 || !bitmap.reconfigure(info) {
        return Err(env.throw_argument("Bitmap not large enough to support new configuration"));
    }
    Ok(())
}

fn compress(
    env: &Env,
    b: Peer<BitmapPeer>,
    format: i32,
    quality: i32,
    stream: Ref,
    storage: Ref,
) -> Result<bool, Thrown> {
    let Some(bitmap) = b.get() else { return Ok(false) };
    let quality = quality.clamp(0, 100) as u8;
    let format = match format {
        0 => EncodeFormat::Jpeg(quality),
        1 => EncodeFormat::Png,
        2 if quality >= 100 => EncodeFormat::WebpLossless,
        2 | 3 => EncodeFormat::WebpLossy(quality),
        4 => EncodeFormat::WebpLossless,
        _ => return Ok(false),
    };
    let bytes = env.blocking(|| {
        let mut out = Vec::new();
        encode(&bitmap, format, &mut out).then_some(out)
    });
    let Some(bytes) = bytes else { return Ok(false) };
    JavaOutput::new(env, stream, storage).write(&bytes)?;
    Ok(true)
}

fn make_alpha(env: &Env, from: Peer<BitmapPeer>, paint: PaintRef, offset: Ref) -> Result<Ref, Thrown> {
    let bitmap = from.live(env)?;
    let filter = paint_or_default(paint).mask_filter.clone();
    let made = env.blocking(|| extract_alpha(&bitmap, filter.as_ref()));
    let (made, (x, y)) = made.ok_or_else(|| no_memory(env, bitmap.width(), bitmap.height()))?;
    if let Some(offset) = offset.non_null().filter(|o| env.array_len(*o) >= 2) {
        env.array_range::<i32>(offset, 0, 2)?.write(0, &[x, y]);
    }
    new_object(env, made, NewBitmap { mutable: true, ..NewBitmap::default() })
}

/// The `ColorSpace` object for the pixels of a bitmap. Null when it has only alpha.
pub(crate) fn color_space_object(env: &Env, info: &ImageInfo) -> Result<Ref, Thrown> {
    const CLASS: &str = "android/graphics/ColorSpace";
    const NAMED: &str = "Landroid/graphics/ColorSpace$Named;";
    if info.format == PixelFormat::Alpha8 {
        return Ok(Ref::NULL);
    }
    let wide = info.format == PixelFormat::RgbaF16;
    let name = match (info.space.is_srgb(), info.space.nearly(&ColorSpace::LINEAR_SRGB)) {
        (true, _) => Some(if wide { "EXTENDED_SRGB" } else { "SRGB" }),
        (_, true) => Some(if wide { "LINEAR_EXTENDED_SRGB" } else { "LINEAR_SRGB" }),
        _ => None,
    };
    if let Some(name) = name {
        let named = env.static_field::<Ref>("android/graphics/ColorSpace$Named", name)?;
        return env.call_static(CLASS, "get", &format!("({NAMED})Landroid/graphics/ColorSpace;"), (named,));
    }
    const PARAMETERS: &str = "android/graphics/ColorSpace$Rgb$TransferParameters";
    let t = info.space.transfer;
    let numbers = [t.a, t.b, t.c, t.d, t.e, t.f, t.g].map(f64::from);
    let parameters = env.new_object(PARAMETERS, "(DDDDDDD)V", &numbers[..])?;
    // Java has the columns first.
    let columns: [f32; 9] = std::array::from_fn(|i| info.space.to_xyz[i % 3 * 3 + i / 3]);
    let columns = env.new_array_from(&columns)?;
    let descriptor = format!("([FL{PARAMETERS};)Landroid/graphics/ColorSpace;");
    let known: Ref = env.call_static(CLASS, "match", &descriptor, (columns, parameters))?;
    if !known.is_null() {
        return Ok(known);
    }
    let name = env.new_string("Unknown")?;
    let descriptor = format!("(Ljava/lang/String;[FL{PARAMETERS};)V");
    env.new_object("android/graphics/ColorSpace$Rgb", &descriptor, (name, columns, parameters))
}

type B = Peer<BitmapPeer>;

fn register_making(reg: &mut Registry) {
    reg.class("android/graphics/Bitmap")
        .method("nativeCreate", "([IIIIIIZJ)Landroid/graphics/Bitmap;", create)
        .method("nativeCopy", "(JIZ)Landroid/graphics/Bitmap;", copy)
        .method("nativeCopyAshmem", "(J)Landroid/graphics/Bitmap;", |env: &Env, b: B| {
            frozen_copy(env, b, None)
        })
        .method("nativeCopyAshmemConfig", "(JI)Landroid/graphics/Bitmap;", |env: &Env, b: B, config: i32| {
            frozen_copy(env, b, Some(config))
        })
        .method("nativeCopyPreserveInternalConfig", "(J)Landroid/graphics/Bitmap;", |env: &Env, b: B| {
            new_object(env, b.live(env)?, NewBitmap::default())
        })
        .method("nativeGetNativeFinalizer", "()J", |env: &Env| Peer::<BitmapPeer>::finalizer(env))
        .method("nativeRecycle", "(J)V", |_: &Env, b: B| b.0.lock().recycle())
        .method("nativeReconfigure", "(JIIIZ)V", reconfigure)
        .method("nativeCompress", "(JIILjava/io/OutputStream;[B)Z", compress)
        .method("nativeExtractAlpha", "(JJ[I)Landroid/graphics/Bitmap;", make_alpha);
}

fn is(b: &BitmapPeer, f: impl FnOnce(&ImageInfo) -> bool) -> bool {
    b.info().is_some_and(|i| f(&i))
}

fn register_facts(reg: &mut Registry) {
    reg.class("android/graphics/Bitmap")
        .method("nativeRowBytes", "(J)I", |_: &Env, b: B| b.facts().map_or(0, |f| f.stride as i32))
        .method("nativeGetAllocationByteCount", "(J)I", |_: &Env, b: B| {
            b.facts().map_or(0, |f| f.allocation as i32)
        })
        .method("nativeConfig", "(J)I", |_: &Env, b: B| {
            let state = b.0.lock();
            if state.hardware { HARDWARE } else { state.facts().map_or(0, |f| number_of(f.info.format)) }
        })
        .method("nativeGenerationId", "(J)I", |_: &Env, b: B| b.facts().map_or(0, |f| f.generation as i32))
        .method("nativeIsPremultiplied", "(J)Z", |_: &Env, b: B| {
            is(&b, |i| i.alpha == AlphaType::Premultiplied)
        })
        .method("nativeHasAlpha", "(J)Z", |_: &Env, b: B| is(&b, |i| i.alpha != AlphaType::Opaque))
        .method("nativeSetHasAlpha", "(JZZ)V", |_: &Env, b: B, has: bool, premultiplied: bool| {
            b.change(|b| {
                b.set_alpha_type(match (has, premultiplied) {
                    (false, _) => AlphaType::Opaque,
                    (_, true) => AlphaType::Premultiplied,
                    _ => AlphaType::Unpremultiplied,
                });
            });
        })
        .method("nativeSetPremultiplied", "(JZ)V", |_: &Env, b: B, premultiplied: bool| {
            let alpha = if premultiplied { AlphaType::Premultiplied } else { AlphaType::Unpremultiplied };
            b.change(|b| {
                if b.info().alpha != AlphaType::Opaque {
                    b.set_alpha_type(alpha);
                }
            });
        })
        .method("nativeHasMipMap", "(J)Z", |_: &Env, b: B| b.facts().is_some_and(|f| f.mipmaps))
        .method("nativeSetHasMipMap", "(JZ)V", |_: &Env, b: B, has: bool| b.change(|b| b.mipmaps = has))
        .method("nativeIsImmutable", "(J)Z", |_: &Env, b: B| b.0.lock().immutable)
        .method("nativeSetImmutable", "(J)V", |_: &Env, b: B| b.0.lock().immutable = true)
        .method("nativeIsBackedByAshmem", "(J)Z", |_: &Env, b: B| b.0.lock().shared)
        .method("nativeGetAshmemFD", "(J)I", |_: &Env, _: B| -1)
        .method("nativePrepareToDraw", "(J)V", |_: &Env, _: B| {})
        .method("nativeIsSRGB", "(J)Z", |_: &Env, b: B| b.info().is_none_or(|i| i.space.is_srgb()))
        .method("nativeIsSRGBLinear", "(J)Z", |_: &Env, b: B| {
            is(&b, |i| i.space.nearly(&ColorSpace::LINEAR_SRGB))
        })
        .method("nativeComputeColorSpace", "(J)Landroid/graphics/ColorSpace;", |env: &Env, b: B| {
            b.info().map_or(Ok(Ref::NULL), |i| color_space_object(env, &i))
        })
        .method("nativeSetColorSpace", "(JJ)V", |_: &Env, b: B, space: Option<Peer<SpacePeer>>| {
            b.change(|b| b.set_color_space(space.map_or(ColorSpace::SRGB, |s| s.0)));
        })
        .method("nativeSameAs", "(JJ)Z", |env: &Env, a: B, b: B| {
            if a.0.lock().hardware != b.0.lock().hardware {
                return false;
            }
            let (Some(a), Some(b)) = (a.get(), b.get()) else { return false };
            env.blocking(|| a.same_as(&b))
        })
        .method("nativeHasGainmap", "(J)Z", |_: &Env, b: B| b.0.lock().gainmap.is_some())
        .method("nativeSetGainmap", "(JJ)V", |_: &Env, b: B, gainmap: Option<Peer<GainmapPeer>>| {
            b.0.lock().gainmap = gainmap.map(|g| g.get());
        })
        .method("nativeExtractGainmap", "(J)Landroid/graphics/Gainmap;", |env: &Env, b: B| {
            let gainmap = b.0.lock().gainmap.clone();
            gainmap.map_or(Ok(Ref::NULL), |g| gainmap::new_object(env, &g))
        });
}

pub(super) fn register(reg: &mut Registry) {
    register_making(reg);
    register_facts(reg);
    super::pixels::register(reg);
}
