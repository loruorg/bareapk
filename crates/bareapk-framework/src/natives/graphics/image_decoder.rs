//! `ImageDecoder` and `AnimatedImageDrawable`.

use std::sync::Arc;

use bareapk_gfx::bitmap::{AlphaType, Bitmap, ImageInfo};
use bareapk_gfx::canvas::{Op, Recorder};
use bareapk_gfx::geom::IRect;
use bareapk_gfx::picture::{
    After, DecodeOptions, Flaw, Moving, NinePatchFile, Orientation, Picture, PictureError, PictureInfo, Shape, Target,
    decode_later, decode_to, inspect, needs_scaling, sampled_size,
};
use bareapk_gfx::raster::PixelFormat;
use bareapk_vm::{Env, Global, Peer, Ref, Registry, Thrown};
use bytes::Bytes;

use super::bitmap::{NewBitmap, color_space_object, new_object};
use super::canvas::CanvasPeer;
use super::decode::{bytes_object, insets_object, note};
use super::peers::{ColorFilterPeer, SpacePeer, read_rect, write_rect};
use super::streams::{read_all, read_asset, read_buffer, read_descriptor, read_into};
use crate::natives::content::assets::is_system;
use crate::natives::os::looper::Looper;

/// The Rust side of an `ImageDecoder`.
struct Decoder {
    bytes: Bytes,
    /// The file is known to be good, so nobody has to look at its pixels before they are drawn.
    is_system: bool,
    file: PictureInfo,
    turn: Orientation,
    nine: NinePatchFile,
    /// The exception that ended the stream before its end.
    failure: Option<Global>,
}

type D = Peer<Decoder>;
type Space = Option<Peer<SpacePeer>>;
const CLASS: &str = "android/graphics/ImageDecoder";

/// Numbers of `ImageDecoder.DecodeException`.
const FAILED: i32 = 1;
const INCOMPLETE: i32 = 2;
const MALFORMED: i32 = 3;

/// Numbers of `ImageDecoder.Allocator`.
const DEFAULT: i32 = 0;
const SHARED: i32 = 2;
const HARDWARE: i32 = 3;

/// Numbers of `PixelFormat`.
const UNKNOWN: i32 = 0;
const TRANSLUCENT: i32 = -3;
const OPAQUE: i32 = -1;

fn no_picture(env: &Env, error: i32, text: &str, cause: Ref, source: Ref) -> Thrown {
    const EXCEPTION: &str = "android/graphics/ImageDecoder$DecodeException";
    let made = env.new_string(text).and_then(|text| {
        env.new_object(
            EXCEPTION,
            "(ILjava/lang/String;Ljava/lang/Throwable;Landroid/graphics/ImageDecoder$Source;)V",
            (error, text, cause, source),
        )
    });
    match made {
        Ok(exception) => env.throw_object(exception),
        Err(thrown) => thrown,
    }
}

impl Decoder {
    /// Width and height of the picture when it is upright.
    fn upright(&self, (width, height): (u32, u32)) -> (u32, u32) {
        if self.turn.swaps() { (height, width) } else { (width, height) }
    }
}

fn create(env: &Env, bytes: Vec<u8>, source: Ref) -> Result<Ref, Thrown> {
    create_from(env, bytes.into(), false, None, source)
}

fn create_from(
    env: &Env,
    bytes: Bytes,
    is_system: bool,
    failure: Option<Global>,
    source: Ref,
) -> Result<Ref, Thrown> {
    let file = match (inspect(&bytes), &failure) {
        (Ok(file), None) => file,
        // The frames of an animation are counted at once, so all of them must be there.
        (Ok(file), Some(_)) if !file.animated => file,
        (_, Some(failure)) => return Err(no_picture(env, FAILED, "", failure.get(env), source)),
        (Err(error), None) => {
            note(env, &error);
            let text = format!("Failed to create image decoder with message '{error}'");
            let number = if matches!(error, PictureError::Incomplete(_)) { INCOMPLETE } else { MALFORMED };
            return Err(no_picture(env, number, &text, Ref::NULL, source));
        }
    };
    let (turn, nine) = (Orientation::read(&bytes), NinePatchFile::read(&bytes));
    let (animated, is_nine) = (file.animated, nine.patch.is_some());
    let decoder = Decoder { bytes, is_system, turn, nine, file, failure };
    let (width, height) = decoder.upright((decoder.file.width, decoder.file.height));
    let peer = Peer::new(env, decoder);
    env.new_object(CLASS, "(JIIZZ)V", (peer.raw(), width as i32, height as i32, animated, is_nine))
}

/// Lets the app draw over a decoded picture. Returns the number of a `PixelFormat`.
fn post_process(env: &Env, decoder: Ref, canvas: CanvasPeer) -> Result<i32, Thrown> {
    let peer = Peer::new(env, canvas);
    let canvas = env.new_object("android/graphics/Canvas", "(J)V", (peer.raw(),))?;
    env.call(decoder, "postProcessAndRelease", "(Landroid/graphics/Canvas;)I", (canvas,))
}

/// The format of the pixels, and whether they may lie in the memory of a graphics card.
fn choose(
    d: &Decoder,
    processed: bool,
    allocator: i32,
    mutable: bool,
    small: bool,
    mask: bool,
    wide: bool,
) -> PixelFormat {
    if mask && d.file.gray {
        return PixelFormat::Alpha8;
    }
    if small {
        let on_card = allocator == HARDWARE || (allocator == DEFAULT && !mutable);
        let fits = !d.file.has_alpha && !processed && !on_card;
        return if fits { PixelFormat::Rgb565 } else { PixelFormat::Rgba8888 };
    }
    if wide { PixelFormat::RgbaF16 } else { d.file.output_format(PixelFormat::Rgba8888) }
}

fn decode(
    env: &Env,
    d: D,
    object: Ref,
    processed: bool,
    width: i32,
    height: i32,
    crop: Ref,
    mutable: bool,
    allocator: i32,
    unpremultiplied: bool,
    small: bool,
    mask: bool,
    space: Space,
    wide: bool,
) -> Result<Ref, Thrown> {
    if width <= 0 || height <= 0 {
        return Err(env.throw_state("Could not scale to target size!"));
    }
    let crop = crop.non_null().map(|c| read_rect(env, c)).transpose()?;
    let whole = IRect::new(0, 0, width, height);
    if crop.is_some_and(|c| c.is_empty() || !whole.contains(&c)) {
        return Err(env.throw_state("Invalid crop rect!"));
    }
    let format = choose(&d, processed, allocator, mutable, small, mask, wide);
    if unpremultiplied && d.file.has_alpha {
        let (width, height) = d.upright((width as u32, height as u32));
        if needs_scaling(&d.file, width, height) {
            return Err(env.throw_state("Cannot scale unpremultiplied pixels!"));
        }
    }
    let options = DecodeOptions {
        format: Some(format),
        exact: true,
        space: space.map(|s| s.0),
        unpremultiplied,
        ..DecodeOptions::default()
    };
    let target = Target { width: width as u32, height: height as u32, crop };
    let later = (d.is_system && !processed)
        .then(|| decode_later(d.bytes.clone(), &d.file, &target, &options))
        .flatten();
    let made = match later {
        Some(bitmap) => Ok(Picture { bitmap, flaw: None }),
        None => env.blocking(|| decode_to(&d.bytes, &target, &options)),
    };
    let picture = made.map_err(|error| {
        note(env, &error);
        env.throw_io(&format!("getPixels failed with error {error}"))
    })?;
    if let Some(flaw) = picture.flaw {
        let (error, cause) = match (&d.failure, flaw) {
            (Some(failure), _) => (FAILED, failure.get(env)),
            (None, Flaw::Incomplete) => (INCOMPLETE, Ref::NULL),
            (None, Flaw::Malformed) => (MALFORMED, Ref::NULL),
        };
        env.call::<()>(object, "onPartialImage", "(ILjava/lang/Throwable;)V", (error, cause))?;
    }
    let mut bitmap = picture.bitmap;
    if !processed {
        let bytes = d.bytes.clone();
        let again = move || Some(decode_to(&bytes, &target, &options).ok()?.bitmap);
        super::decode::keep_origin(&bitmap, &d.bytes, again);
    }
    let (mut nine_patch, mut insets) = (None, None);
    if processed {
        match post_process(env, object, CanvasPeer::on_bitmap(&bitmap))? {
            UNKNOWN => {}
            TRANSLUCENT => bitmap.set_alpha_type(AlphaType::Premultiplied),
            OPAQUE => bitmap.set_alpha_type(AlphaType::Opaque),
            other => return Err(env.throw_argument(&format!("invalid return from postProcess: {other}"))),
        }
    } else {
        nine_patch = d.nine.patch.as_ref().map(|p| bytes_object(env, &p.to_memory())).transpose()?;
        insets = d.nine.insets.map(|i| insets_object(env, &i, 1.0)).transpose()?;
    }
    let hardware =
        !mutable && matches!(allocator, DEFAULT | HARDWARE) && bitmap.info().format != PixelFormat::Alpha8;
    let shared = !mutable && allocator == SHARED;
    let how = NewBitmap { mutable, hardware, shared, nine_patch, insets, ..NewBitmap::default() };
    new_object(env, bitmap, how)
}

fn color_space(env: &Env, d: D) -> Result<Ref, Thrown> {
    let format = d.file.output_format(PixelFormat::Rgba8888);
    color_space_object(env, &ImageInfo { space: d.file.space, ..ImageInfo::rgba(1, 1).with_format(format) })
}

fn register_decoder(reg: &mut Registry) {
    macro_rules! descriptor {
        ($start:literal) => {
            concat!($start, "ZLandroid/graphics/ImageDecoder$Source;)Landroid/graphics/ImageDecoder;")
        };
    }
    reg.class(CLASS)
        .method("nCreate", descriptor!("(J"), |env: &Env, asset: i64, _animated: bool, source: Ref| {
            create_from(env, read_asset(env, asset)?, is_system(env, asset), None, source)
        })
        .method(
            "nCreate",
            descriptor!("(Ljava/nio/ByteBuffer;II"),
            |env: &Env, buffer: Ref, start: i32, end: i32, _animated: bool, source: Ref| {
                create(env, read_buffer(env, buffer, start, end)?, source)
            },
        )
        .method(
            "nCreate",
            descriptor!("([BII"),
            |env: &Env, array: Ref, start: i32, count: i32, _animated: bool, source: Ref| {
                let bytes = env.array_range::<i8>(array, start, count)?.to_vec();
                create(env, bytes.into_iter().map(|b| b as u8).collect(), source)
            },
        )
        .method(
            "nCreate",
            descriptor!("(Ljava/io/InputStream;[B"),
            |env: &Env, stream: Ref, storage: Ref, _animated: bool, source: Ref| {
                let mut bytes = Vec::new();
                let read = read_into(env, stream, storage, &mut bytes);
                let failure = read.err().map(|thrown| env.global(env.catch(thrown)));
                create_from(env, bytes.into(), false, failure, source)
            },
        )
        .method(
            "nCreate",
            descriptor!("(Ljava/io/FileDescriptor;J"),
            |env: &Env, file: Ref, length: i64, _animated: bool, source: Ref| {
                let bytes = read_descriptor(env, file, usize::try_from(length).ok())?;
                create(env, bytes, source)
            },
        )
        .method(
            "nDecodeBitmap",
            "(JLandroid/graphics/ImageDecoder;ZIILandroid/graphics/Rect;ZIZZZJZ)Landroid/graphics/Bitmap;",
            decode,
        )
        .method("nGetSampledSize", "(JI)Landroid/util/Size;", |env: &Env, d: D, sample: i32| {
            let (width, height) = d.upright(sampled_size(&d.file, sample.max(1) as u32));
            env.new_object("android/util/Size", "(II)V", (width as i32, height as i32))
        })
        .method("nGetPadding", "(JLandroid/graphics/Rect;)V", |env: &Env, d: D, to: Ref| {
            let [l, t, r, b] = d.nine.patch.as_ref().map_or([-1; 4], |p| p.padding);
            write_rect(env, to, IRect::new(l, t, r, b))
        })
        .method("nGetMimeType", "(J)Ljava/lang/String;", |_: &Env, d: D| d.file.format.mime().to_owned())
        .method("nGetColorSpace", "(J)Landroid/graphics/ColorSpace;", color_space)
        .method("nClose", "(J)V", |_: &Env, d: D| d.free());
}

/// The Rust side of an `AnimatedImageDrawable`.
struct MovingPeer(Arc<Moving>);

type A = Peer<MovingPeer>;

/// What `nDraw` says after the last frame.
const FINISHED: i64 = -1;
/// `AnimatedImageDrawable.REPEAT_INFINITE`.
const FOREVER: i32 = -1;

fn new_moving(
    env: &Env,
    d: D,
    object: Ref,
    width: i32,
    height: i32,
    _space: Space,
    _wide: bool,
    crop: Ref,
) -> Result<A, Thrown> {
    let crop = crop.non_null().map(|c| read_rect(env, c)).transpose()?;
    let (width, height) = (width.max(0) as u32, height.max(0) as u32);
    let mut shape = Shape { width, height, crop, overlay: None };
    if !object.is_null() {
        let size = crop.map_or((width as i32, height as i32), |c| (c.width(), c.height()));
        let canvas = Peer::new(env, CanvasPeer::recording(size.0, size.1));
        let java = env.new_object("android/graphics/Canvas", "(J)V", (canvas.raw(),))?;
        env.call::<i32>(object, "postProcessAndRelease", "(Landroid/graphics/Canvas;)I", (java,))?;
        shape.overlay = canvas.record(Recorder::finish).map(Arc::new);
    }
    let made = env.blocking(|| Moving::new(&d.bytes, shape));
    let made = made.map_err(|error| env.throw_io(&error.to_string()))?;
    Ok(Peer::new(env, MovingPeer(Arc::new(made))))
}

fn draw_moving(env: &Env, a: A, canvas: Peer<CanvasPeer>) -> i64 {
    let now = env.vm().os().monotonic_nanos() / 1_000_000;
    let mut after = After::Nothing;
    let recorded = canvas.record(|r| r.push(Op::Live(a.0.clone()))).is_some();
    if !recorded {
        canvas.draw_now(|painter| after = a.0.draw_now(painter, now));
    }
    match after {
        After::Nothing => 0,
        After::Wait(ms) => ms,
        After::Ended => FINISHED,
    }
}

/// The listener runs on the thread that sets it, whichever thread draws the last frame.
fn set_end_listener(env: &Env, a: A, listener: Ref) -> Result<(), Thrown> {
    let Some(weak) = listener.non_null() else {
        a.0.set_listener(None);
        return Ok(());
    };
    let looper = Looper::of_this_thread(env.vm()).ok_or_else(|| {
        env.throw_state("Must set AnimatedImageDrawable's AnimationCallback on a thread with a looper!")
    })?;
    let weak = Arc::new(env.global(weak));
    a.0.set_listener(Some(Arc::new(move || {
        let weak = weak.clone();
        looper.post(move |env| {
            const DRAWABLE: &str = "android/graphics/drawable/AnimatedImageDrawable";
            let descriptor = "(Ljava/lang/ref/WeakReference;)V";
            env.call_static(DRAWABLE, "callOnAnimationEnd", descriptor, (weak.get(env),))
        });
    })));
    Ok(())
}

fn register_moving(reg: &mut Registry) {
    reg.class("android/graphics/drawable/AnimatedImageDrawable")
        .method("nCreate", "(JLandroid/graphics/ImageDecoder;IIJZLandroid/graphics/Rect;)J", new_moving)
        .method("nGetNativeFinalizer", "()J", |env: &Env| Peer::<MovingPeer>::finalizer(env))
        .method("nDraw", "(JJ)J", draw_moving)
        .method("nSetAlpha", "(JI)V", |_: &Env, a: A, alpha: i32| {
            a.0.look(|l| l.alpha = alpha.clamp(0, 255) as f32 / 255.0);
        })
        .method("nGetAlpha", "(J)I", |_: &Env, a: A| a.0.look(|l| (l.alpha * 255.0).round() as i32))
        .method("nSetColorFilter", "(JJ)V", |_: &Env, a: A, filter: Option<Peer<ColorFilterPeer>>| {
            a.0.look(|l| l.filter = filter.map(|f| f.0.clone()));
        })
        .method("nSetMirrored", "(JZ)V", |_: &Env, a: A, on: bool| a.0.look(|l| l.mirrored = on))
        .method("nSetBounds", "(JLandroid/graphics/Rect;)V", |env: &Env, a: A, bounds: Ref| {
            let bounds = read_rect(env, bounds)?.to_rect();
            a.0.look(|l| l.bounds = bounds);
            Ok::<(), Thrown>(())
        })
        .method("nIsRunning", "(J)Z", |_: &Env, a: A| bareapk_gfx::canvas::Live::is_running(&*a.0))
        .method("nStart", "(J)Z", |_: &Env, a: A| a.0.start())
        .method("nStop", "(J)Z", |_: &Env, a: A| a.0.stop())
        .method("nGetRepeatCount", "(J)I", |_: &Env, a: A| a.0.repeats().map_or(FOREVER, |n| n as i32))
        .method("nSetRepeatCount", "(JI)V", |_: &Env, a: A, count: i32| {
            a.0.set_repeats(u32::try_from(count).ok());
        })
        .method("nSetOnAnimationEndListener", "(JLjava/lang/ref/WeakReference;)V", set_end_listener)
        .method("nNativeByteSize", "(J)J", |_: &Env, a: A| a.0.size() as i64);
}

/// `Movie`: all frames of a GIF file with the times when they end.
struct Film {
    frames: Vec<(i32, Bitmap)>,
    now: parking_lot::Mutex<Now>,
}

/// What a movie shows.
#[derive(Default)]
struct Now {
    time: Option<u32>,
    frame: usize,
    drawn: Option<usize>,
}

impl Film {
    fn duration(&self) -> i32 {
        self.frames.last().map_or(0, |f| f.0)
    }

    /// True when another frame must be drawn.
    fn set_time(&self, ms: i32) -> bool {
        let time = (ms as u32).min(self.duration() as u32);
        let mut now = self.now.lock();
        if now.time.replace(time) == Some(time) {
            return false;
        }
        now.frame = self.frames.partition_point(|f| (f.0 as u32) < time).min(self.frames.len() - 1);
        now.drawn != Some(now.frame)
    }
}

fn new_film(env: &Env, bytes: &[u8]) -> Result<Ref, Thrown> {
    let frames = env.blocking(|| {
        let mut animation = bareapk_gfx::picture::Animation::new(bytes).ok()?;
        let mut end = 0;
        let mut frames = Vec::new();
        while let Some(frame) = animation.next_frame() {
            end += frame.millis as i32;
            frames.push((end, frame.bitmap));
        }
        (!frames.is_empty()).then_some(frames)
    });
    let Some(frames) = frames else { return Ok(Ref::NULL) };
    let peer = Peer::new(env, Film { frames, now: parking_lot::Mutex::default() });
    env.new_object("android/graphics/Movie", "(J)V", (peer.raw(),))
}

fn film(env: &Env, this: Ref) -> Result<Peer<Film>, Thrown> {
    let raw = env.field::<i64>(this, "mNativeMovie")?;
    Peer::from_raw(env, raw).ok_or_else(|| env.throw_state("the movie was freed"))
}

fn register_films(reg: &mut Registry) {
    const MOVIE: &str = "android/graphics/Movie";
    reg.class(MOVIE)
        .method(
            "decodeByteArray",
            "([BII)Landroid/graphics/Movie;",
            |env: &Env, from: Ref, start: i32, count: i32| {
                let bytes = env.array_range::<i8>(from, start, count)?.to_vec();
                new_film(env, bytemuck::cast_slice(&bytes))
            },
        )
        .method("nativeDecodeAsset", "(J)Landroid/graphics/Movie;", |env: &Env, asset: i64| {
            let bytes = read_asset(env, asset)?;
            new_film(env, &bytes)
        })
        .method(
            "nativeDecodeStream",
            "(Ljava/io/InputStream;)Landroid/graphics/Movie;",
            |env: &Env, from: Ref| {
                let bytes = read_all(env, from, Ref::NULL)?;
                new_film(env, &bytes)
            },
        )
        .method("nativeDestructor", "(J)V", |env: &Env, raw: i64| _ = env.free_peer(raw))
        .method("width", "()I", |env: &Env, this: Ref| film(env, this).map(|f| f.frames[0].1.width() as i32))
        .method("height", "()I", |env: &Env, this: Ref| {
            film(env, this).map(|f| f.frames[0].1.height() as i32)
        })
        .method("isOpaque", "()Z", |_: &Env, _: Ref| false)
        .method("duration", "()I", |env: &Env, this: Ref| film(env, this).map(|f| f.duration()))
        .method("setTime", "(I)Z", |env: &Env, this: Ref, ms: i32| film(env, this).map(|f| f.set_time(ms)))
        .method(
            "nDraw",
            "(JFFJ)V",
            |env: &Env, this: Ref, canvas: Peer<CanvasPeer>, x: f32, y: f32, p: super::paint::PaintRef| {
                let film = film(env, this)?;
                let bitmap = {
                    let mut now = film.now.lock();
                    now.drawn = Some(now.frame);
                    film.frames[now.frame].1.clone()
                };
                canvas.draw_picture(bitmap, x, y, p);
                Ok::<(), Thrown>(())
            },
        );
}

pub(super) fn register(reg: &mut Registry) {
    register_decoder(reg);
    register_moving(reg);
    register_films(reg);
}
