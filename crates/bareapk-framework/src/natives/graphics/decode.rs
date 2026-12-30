//! `BitmapFactory` and `BitmapRegionDecoder`.

use std::sync::Arc;

use bareapk_gfx::bitmap::{AlphaType, Bitmap, ImageInfo};
use bareapk_gfx::geom::{IRect, Matrix};
use bareapk_gfx::picture::{
    DecodeOptions, FileFormat, Insets, NinePatchFile, PictureError, PictureInfo, cut, decode_with, inspect,
    redraw, resize, sampled_size,
};
use bareapk_gfx::raster::PixelFormat;
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use bytes::Bytes;
use parking_lot::Mutex;

use super::bitmap::{self, BitmapPeer, Config, NewBitmap, color_space_object, new_object};
use super::peers::{SpacePeer, write_rect};
use super::streams::{read_all, read_asset, read_descriptor, read_into};

type B = Option<Peer<BitmapPeer>>;
type Space = Option<Peer<SpacePeer>>;

/// Says in the list of missing things which files nobody can decode here.
pub(super) fn note(env: &Env, error: &PictureError) {
    if let PictureError::Unsupported(format, what) = error {
        env.vm().note_missing(&format!("a decoder for {} ({what})", format.mime()));
    }
}

/// `BitmapFactory.Options`.
struct Options {
    object: Ref,
    sample: u32,
    only_bounds: bool,
    config: Config,
    mutable: bool,
    unpremultiplied: bool,
    reuse: Ref,
    /// By how much the picture grows for the density of the display.
    scale: f32,
}

impl Options {
    fn read(env: &Env, object: Ref) -> Result<Self, Thrown> {
        if object.is_null() {
            return Ok(Self {
                object,
                sample: 1,
                only_bounds: false,
                config: Config::Pixels(PixelFormat::Rgba8888),
                mutable: false,
                unpremultiplied: false,
                reuse: Ref::NULL,
                scale: 1.0,
            });
        }
        let int = |name: &str| env.field::<i32>(object, name);
        let flag = |name: &str| env.field::<bool>(object, name);
        let config: Ref = env.field(object, "inPreferredConfig")?;
        let config = match config.non_null() {
            Some(config) => Config::from_number(env.field(config, "nativeInt")?),
            None => Config::Unknown,
        };
        let mut scale = 1.0;
        if flag("inScaled")? {
            let (from, to) = (int("inDensity")?, int("inTargetDensity")?);
            if from != 0 && to != 0 && from != int("inScreenDensity")? {
                scale = to as f32 / from as f32;
            }
        }
        for name in ["outWidth", "outHeight"] {
            env.set_field(object, name, -1)?;
        }
        for name in ["outMimeType", "outConfig", "outColorSpace"] {
            env.set_field(object, name, Ref::NULL)?;
        }
        Ok(Self {
            object,
            sample: int("inSampleSize")?.max(1) as u32,
            only_bounds: flag("inJustDecodeBounds")?,
            config,
            mutable: flag("inMutable")?,
            unpremultiplied: !flag("inPremultiplied")?,
            reuse: env.field(object, "inBitmap")?,
            scale,
        })
    }

    /// Tells the app what the bitmap will be.
    fn answer(&self, env: &Env, file: &PictureInfo, info: &ImageInfo) -> Result<(), Thrown> {
        const CONFIG: &str = "android/graphics/Bitmap$Config";
        if self.object.is_null() {
            return Ok(());
        }
        env.set_field(self.object, "outWidth", info.width as i32)?;
        env.set_field(self.object, "outHeight", info.height as i32)?;
        let mime = env.new_string(file.format.mime())?;
        env.set_field(self.object, "outMimeType", mime)?;
        let number =
            if self.config == Config::Hardware { bitmap::HARDWARE } else { bitmap::number_of(info.format) };
        let descriptor = format!("(I)L{CONFIG};");
        let config: Ref = env.call_static(CONFIG, "nativeToConfig", &descriptor, (number,))?;
        env.set_field(self.object, "outConfig", config)?;
        env.set_field(self.object, "outColorSpace", color_space_object(env, info)?)
    }
}

/// The insets of a nine-patch as an object of Java.
pub(super) fn insets_object(env: &Env, i: &Insets, scale: f32) -> Result<Ref, Thrown> {
    let ([ol, ot, or, ob], [l, t, r, b]) = (i.optical, i.outline);
    env.new_object(
        "android/graphics/NinePatch$InsetStruct",
        "(IIIIIIIIFIF)V",
        (ol, ot, or, ob, l, t, r, b, i.outline_radius, i.outline_alpha, scale),
    )
}

pub(super) fn bytes_object(env: &Env, bytes: &[u8]) -> Result<Ref, Thrown> {
    env.new_array_from(bytemuck::cast_slice::<u8, i8>(bytes))
}

/// Puts pixels into a bitmap that the app gives again. False when it is too small.
fn refill(env: &Env, object: Ref, peer: &BitmapPeer, made: &Bitmap) -> Result<bool, Thrown> {
    let info = *made.info();
    let fits = {
        let mut state = peer.0.lock();
        let Some(own) = &mut state.bitmap else { return Ok(false) };
        let fits = own.reconfigure(info);
        if fits {
            let count = made.byte_count();
            own.write().bytes_mut()[..count].copy_from_slice(&made.read().bytes()[..count]);
            own.gain = made.gain.clone();
        }
        fits
    };
    if fits {
        let premultiplied = info.alpha != AlphaType::Unpremultiplied;
        let size = (info.width as i32, info.height as i32, premultiplied);
        env.call::<()>(object, "reinit", "(IIZ)V", size)?;
    }
    Ok(fits)
}

fn grown(size: u32, scale: f32) -> u32 {
    ((size as f32 * scale + 0.5) as u32).max(1)
}

/// Lets a decoded bitmap drop its pixels while nobody uses them, if its file takes much less memory.
pub(super) fn keep_origin(
    made: &Bitmap,
    bytes: &[u8],
    again: impl Fn() -> Option<Bitmap> + Send + Sync + 'static,
) {
    /// A smaller bitmap is not worth the time to decode it again.
    const WORTH: usize = 128 << 10;
    let pixels = made.byte_count();
    if pixels >= WORTH && (bytes.len() * 4 <= pixels || bareapk_mem::is_in_file(bytes)) {
        made.set_origin(again);
    }
}

/// `BitmapFactory.decode*`. Null when the bytes are no picture.
fn decode(
    env: &Env,
    bytes: Bytes,
    padding: Ref,
    options: Ref,
    reuse: B,
    space: Space,
) -> Result<Ref, Thrown> {
    let o = Options::read(env, options)?;
    if o.mutable && o.config == Config::Hardware {
        return Err(env.throw_argument("Bitmaps with Config.HARDWARE are always immutable"));
    }
    let file = match inspect(&bytes) {
        Ok(file) => file,
        Err(error) => {
            note(env, &error);
            return Ok(Ref::NULL);
        }
    };
    let mut nine = NinePatchFile::read(&bytes);
    let wanted = match o.config.format() {
        // Transparent parts of a nine-patch must stay so.
        PixelFormat::Rgb565 if nine.patch.is_some() => PixelFormat::Rgba8888,
        format => format,
    };
    let format = file.output_format(wanted);
    let decode = DecodeOptions {
        sample: o.sample,
        region: None,
        format: Some(wanted),
        space: space.map(|s| s.0),
        unpremultiplied: o.unpremultiplied,
        ..DecodeOptions::default()
    };
    // Files whose blocks shrink while they are decoded can come out one pixel too large.
    let exact = ((file.width / o.sample).max(1), (file.height / o.sample).max(1));
    let raw = sampled_size(&file, o.sample);
    let shown = ImageInfo {
        width: exact.0,
        height: exact.1,
        space: decode.space.unwrap_or(file.space),
        ..ImageInfo::rgba(0, 0)
    };
    o.answer(env, &file, &shown.with_format(format))?;
    if o.only_bounds {
        return Ok(Ref::NULL);
    }
    let size = if o.scale == 1.0 { exact } else { (grown(exact.0, o.scale), grown(exact.1, o.scale)) };
    let factor = (size.0 as f32 / raw.0 as f32, size.1 as f32 / raw.1 as f32);
    let source = bytes.clone();
    let make = move || {
        let made = decode_with(&source, &decode)?;
        if raw == size {
            return Ok(made);
        }
        resize(&made, size.0, size.1).ok_or(PictureError::TooLarge(size.0, size.1))
    };
    let made = env.blocking(&make);
    let made = match made {
        Ok(made) => made,
        Err(error) => {
            note(env, &error);
            return Ok(Ref::NULL);
        }
    };
    if let Some(patch) = &mut nine.patch
        && raw != size
    {
        patch.scale(factor.0, factor.1, size.0 as i32, size.1 as i32);
    }
    if let Some(padding) = padding.non_null() {
        let [l, t, r, b] = nine.patch.as_ref().map_or([-1; 4], |p| p.padding);
        write_rect(env, padding, IRect::new(l, t, r, b))?;
    }
    let insets = nine.insets.map(|i| insets_object(env, &i, o.scale)).transpose()?;
    if let (Some(object), Some(peer)) = (o.reuse.non_null(), reuse)
        && !peer.0.lock().immutable
    {
        if let Some(insets) = insets {
            env.set_field(object, "mNinePatchInsets", insets)?;
        }
        return Ok(if refill(env, object, &peer, &made)? { object } else { Ref::NULL });
    }
    keep_origin(&made, &bytes, move || make().ok());
    let nine_patch = nine.patch.map(|p| bytes_object(env, &p.to_memory())).transpose()?;
    let hardware = o.config == Config::Hardware;
    new_object(
        env,
        made,
        NewBitmap { mutable: o.mutable, hardware, nine_patch, insets, ..NewBitmap::default() },
    )
}

fn register_factory(reg: &mut Registry) {
    /// Descriptors of methods live as long as the program.
    macro_rules! descriptor {
        ($start:literal) => {
            concat!($start, "Landroid/graphics/BitmapFactory$Options;JJ)Landroid/graphics/Bitmap;")
        };
    }
    reg.class("android/graphics/BitmapFactory")
        .method(
            "nativeDecodeStream",
            descriptor!("(Ljava/io/InputStream;[BLandroid/graphics/Rect;"),
            |env: &Env, stream: Ref, storage: Ref, padding: Ref, options: Ref, reuse: B, space: Space| {
                if stream.is_null() {
                    return Ok(Ref::NULL);
                }
                // Apps get what came before an exception, or null.
                let mut bytes = Vec::new();
                env.ignore(read_into(env, stream, storage, &mut bytes));
                decode(env, bytes.into(), padding, options, reuse, space)
            },
        )
        .method(
            "nativeDecodeFileDescriptor",
            descriptor!("(Ljava/io/FileDescriptor;Landroid/graphics/Rect;"),
            |env: &Env, file: Ref, padding: Ref, options: Ref, reuse: B, space: Space| {
                decode(env, read_descriptor(env, file, None)?.into(), padding, options, reuse, space)
            },
        )
        .method(
            "nativeDecodeAsset",
            descriptor!("(JLandroid/graphics/Rect;"),
            |env: &Env, asset: i64, padding: Ref, options: Ref, reuse: B, space: Space| {
                decode(env, read_asset(env, asset)?, padding, options, reuse, space)
            },
        )
        .method(
            "nativeDecodeByteArray",
            descriptor!("([BII"),
            |env: &Env, array: Ref, start: i32, count: i32, options: Ref, reuse: B, space: Space| {
                let bytes = env.array_range::<i8>(array, start, count)?.to_vec();
                decode(
                    env,
                    bytemuck::allocation::cast_vec::<i8, u8>(bytes).into(),
                    Ref::NULL,
                    options,
                    reuse,
                    space,
                )
            },
        )
        .method("nativeIsSeekable", "(Ljava/io/FileDescriptor;)Z", |env: &Env, file: Ref| {
            super::streams::is_seekable(env, file)
        });
}

/// `BitmapRegionDecoder`: a file from which the app wants parts.
struct Regions {
    bytes: Arc<[u8]>,
    file: PictureInfo,
    /// The whole picture, when it is small enough to keep. Apps ask for many parts of one picture.
    whole: Mutex<Option<Bitmap>>,
}

/// Pictures with more pixels are decoded again for each part.
const KEPT: u64 = 24 << 20;

impl Regions {
    fn decode(&self, options: &DecodeOptions, part: IRect) -> Result<Bitmap, PictureError> {
        let plain = options.sample == 1
            && options.format == Some(PixelFormat::Rgba8888)
            && options.space.is_none()
            && !options.unpremultiplied
            && u64::from(self.file.width) * u64::from(self.file.height) <= KEPT;
        if !plain {
            return decode_with(&self.bytes, &DecodeOptions { region: Some(part), ..options.clone() });
        }
        let mut whole = self.whole.lock();
        if whole.is_none() {
            *whole = Some(decode_with(&self.bytes, options)?);
        }
        let part = whole.as_ref().and_then(|w| cut(w, part));
        part.ok_or(PictureError::BadOptions("the part is outside of the picture"))
    }
}

fn new_regions(env: &Env, bytes: Vec<u8>) -> Result<Ref, Thrown> {
    let file = inspect(&bytes).map_err(|error| {
        note(env, &error);
        env.throw_io(&format!("Image format not supported: {error}"))
    })?;
    use FileFormat::{Avif, Heif, Jpeg, Png, Webp};
    if !matches!(file.format, Jpeg | Png | Webp | Heif | Avif) {
        return Err(env.throw_io(&format!("Image format not supported: {}", file.format.mime())));
    }
    let peer = Peer::new(env, Regions { bytes: bytes.into(), file, whole: Mutex::default() });
    env.new_object("android/graphics/BitmapRegionDecoder", "(J)V", (peer.raw(),))
}

/// A bitmap of another size with a picture in it. The rest is transparent.
fn framed(b: &Bitmap, (x, y): (i32, i32), width: u32, height: u32) -> Option<Bitmap> {
    let gain = b.gain.as_ref().and_then(|g| {
        g.with(|map| {
            let k = (map.width() as f32 / b.width() as f32, map.height() as f32 / b.height() as f32);
            let size = |v: u32, k: f32| ((v as f32 * k).round() as u32).max(1);
            let m = Matrix::translate((x as f32 * k.0).round(), (y as f32 * k.1).round());
            redraw(map, &m, size(width, k.0), size(height, k.1))
        })
    });
    Some(redraw(b, &Matrix::translate(x as f32, y as f32), width, height)?.with_gain(gain))
}

fn decode_region(
    env: &Env,
    r: Peer<Regions>,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    options: Ref,
    reuse: B,
    space: Space,
) -> Result<Ref, Thrown> {
    let mut o = Options::read(env, options)?;
    let wanted = IRect::new(x, y, x.saturating_add(width), y.saturating_add(height));
    let part = wanted.intersect(&IRect::new(0, 0, r.file.width as i32, r.file.height as i32));
    if part.is_empty() {
        return Ok(Ref::NULL);
    }
    if let Some(own) = reuse.as_ref().and_then(|b| b.get()) {
        o.config = Config::Pixels(own.info().format);
    }
    let decode = DecodeOptions {
        sample: o.sample,
        region: None,
        format: Some(o.config.format()),
        space: space.map(|s| s.0),
        unpremultiplied: o.unpremultiplied,
        ..DecodeOptions::default()
    };
    let sample = o.sample as i32;
    let made = env.blocking(|| {
        let made = r.decode(&decode, part)?;
        // A bitmap of the app keeps its size. A new one has only what is inside of the picture.
        if part == wanted || reuse.is_none() {
            return Ok(made);
        }
        let at = ((part.left - wanted.left) / sample, (part.top - wanted.top) / sample);
        let width = (width / sample).max(at.0 + made.width() as i32) as u32;
        let height = (height / sample).max(at.1 + made.height() as i32) as u32;
        framed(&made, at, width, height).ok_or(PictureError::TooLarge(width, height))
    });
    let made = match made {
        Ok(made) => made,
        Err(error) => {
            note(env, &error);
            return Ok(Ref::NULL);
        }
    };
    o.answer(env, &r.file, made.info())?;
    if let (Some(object), Some(peer)) = (o.reuse.non_null(), reuse) {
        return Ok(if cover(env, object, &peer, &made)? { object } else { Ref::NULL });
    }
    let hardware = o.config == Config::Hardware;
    new_object(env, made, NewBitmap { hardware, ..NewBitmap::default() })
}

/// Puts a part of a picture into the corner of a bitmap that keeps its size.
fn cover(env: &Env, object: Ref, peer: &BitmapPeer, made: &Bitmap) -> Result<bool, Thrown> {
    let info = *made.info();
    let size = {
        let mut state = peer.0.lock();
        let Some(own) = &mut state.bitmap else { return Ok(false) };
        let framed = made.gain.as_ref().and_then(|_| framed(made, (0, 0), own.width(), own.height()));
        own.gain = framed.and_then(|b| b.gain);
        own.set_color_space(info.space);
        own.set_alpha_type(info.alpha);
        let row = info.stride().min(own.info().stride());
        let stride = own.stride();
        let from = made.read();
        let mut to = own.write();
        let rows = from.bytes().chunks(made.stride()).zip(to.bytes_mut().chunks_mut(stride));
        rows.for_each(|(from, to)| to[..row].copy_from_slice(&from[..row]));
        (own.width() as i32, own.height() as i32)
    };
    let premultiplied = info.alpha != AlphaType::Unpremultiplied;
    env.call::<()>(object, "reinit", "(IIZ)V", (size.0, size.1, premultiplied))?;
    Ok(true)
}

fn register_regions(reg: &mut Registry) {
    reg.class("android/graphics/BitmapRegionDecoder")
        .method(
            "nativeNewInstance",
            "([BII)Landroid/graphics/BitmapRegionDecoder;",
            |env: &Env, array: Ref, start: i32, count: i32| {
                let bytes = env.array_range::<i8>(array, start, count)?.to_vec();
                new_regions(env, bytes.into_iter().map(|b| b as u8).collect())
            },
        )
        .method(
            "nativeNewInstance",
            "(Ljava/io/InputStream;[B)Landroid/graphics/BitmapRegionDecoder;",
            |env: &Env, stream: Ref, storage: Ref| {
                if stream.is_null() {
                    return Ok(Ref::NULL);
                }
                let bytes = read_all(env, stream, storage)?;
                new_regions(env, bytes)
            },
        )
        .method(
            "nativeNewInstance",
            "(Ljava/io/FileDescriptor;)Landroid/graphics/BitmapRegionDecoder;",
            |env: &Env, file: Ref| {
                let bytes = read_descriptor(env, file, None)?;
                new_regions(env, bytes)
            },
        )
        .method("nativeNewInstance", "(J)Landroid/graphics/BitmapRegionDecoder;", |env: &Env, asset: i64| {
            let bytes = read_asset(env, asset)?.to_vec();
            new_regions(env, bytes)
        })
        .method(
            "nativeDecodeRegion",
            "(JIIIILandroid/graphics/BitmapFactory$Options;JJ)Landroid/graphics/Bitmap;",
            decode_region,
        )
        .method("nativeGetWidth", "(J)I", |_: &Env, r: Peer<Regions>| r.file.width as i32)
        .method("nativeGetHeight", "(J)I", |_: &Env, r: Peer<Regions>| r.file.height as i32)
        .method("nativeClean", "(J)V", |_: &Env, r: Peer<Regions>| r.free());
}

pub(super) fn register(reg: &mut Registry) {
    register_factory(reg);
    register_regions(reg);
}
