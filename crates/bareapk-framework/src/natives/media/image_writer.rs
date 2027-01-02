//! `android.media.ImageWriter`, and what it asks a surface.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use bareapk_media::codec::Colors;
use bareapk_vm::{Env, NativeCode, Peer, Ref, Registry, Thrown};

use super::events::Listener;
use super::image_reader::{BUFFER, picture, planes};
use super::images::{Image, JPEG, PRIVATE, YUV};
use crate::natives::view::surface::{Frame, Target, target_of};
use crate::raw::{Words, nothing};

const CLASS: &str = "android/media/ImageWriter";
const IMAGE: &str = "android/media/ImageWriter$WriterSurfaceImage";
/// The answer about a surface that was released.
const BAD_VALUE: i32 = -22;
/// `Image.DEFAULT_TIMESTAMP`: the app gave no time.
const NO_TIME: i64 = i64::MIN;

struct Writer {
    target: Target,
    listener: Listener,
    format: i32,
    width: usize,
    height: usize,
}

impl Writer {
    /// Gives the surface a picture. The app hears that it can have the next one.
    fn send(&self, env: &Env, image: &Image, time: i64, space: i32) {
        let time = if time == NO_TIME { env.vm().os().monotonic_nanos() } else { time };
        env.blocking(|| {
            let frame = image.send(time, colors(space));
            match (self.target.taker(), frame) {
                (Some(taker), frame) => taker(frame),
                (None, Frame::Pixels(p, time)) => self.target.at(time).present_rows(p),
                (None, Frame::Decoded(p, time)) => self.target.at(time).present_rows(p),
            }
        });
        self.listener.tell_plainly();
    }
}

/// What a `DataSpace` says about the colors of a picture.
fn colors(space: i32) -> Colors {
    const FULL: i32 = 1;
    let matrix = match space >> 16 & 0x3f {
        1 => 1,
        2..=5 => 6,
        6 | 7 => 9,
        _ => 0,
    };
    Colors { full: space >> 27 & 7 == FULL, matrix, ..Colors::default() }
}

fn create(env: &Env, words: &[u32]) -> Result<u64, Thrown> {
    let mut words = Words::new(words);
    let (this, weak, surface) = (words.object(), words.object(), words.object());
    let (_most, width, height) = (words.int(), words.int(), words.int());
    let (as_surface, format) = (words.int() != 0, words.int());
    let target = (*target_of(env, surface)?).clone();
    let format = if as_surface { target.layer.format.load(Ordering::Relaxed) } else { format };
    let own = target.size();
    let side = |wanted: i32, own: i32| if wanted > 0 { wanted } else { own.max(1) } as usize;
    let (width, height) = (side(width, own.0), side(height, own.1));
    env.set_field(this, "mWriterFormat", format)?;
    let writer = Writer { target, listener: Listener::new(env, CLASS, weak), format, width, height };
    Ok(Peer::new(env, writer).raw() as u64)
}

fn next(env: &Env, _: Ref, writer: Peer<Writer>, object: Ref) -> Result<(), Thrown> {
    let Some(image) = Image::blank(writer.format, writer.width, writer.height) else {
        env.vm().note_missing(&format!("pictures with format {:#x} for an ImageWriter", writer.format));
        return Err(env.throw_state("dequeue buffer failed"));
    };
    env.set_field(object, BUFFER, Peer::new(env, Arc::new(image)).raw())
}

/// Takes the picture away from an `Image` object.
fn cancel(env: &Env, _: Ref, _: i64, object: Ref) -> Result<(), Thrown> {
    let raw = env.field::<i64>(object, BUFFER)?;
    if let Some(image) = Peer::<Arc<Image>>::from_raw(env, raw) {
        env.set_field(object, BUFFER, 0i64)?;
        image.free();
    }
    Ok(())
}

fn queue(env: &Env, words: &[u32]) -> Result<u64, Thrown> {
    let mut words = Words::new(words);
    let this = words.object();
    let writer = words.peer::<Writer>(env)?;
    let object = words.object();
    let (time, space) = (words.long(), words.int());
    let image = picture(env, object)?;
    writer.send(env, &image, time, space);
    cancel(env, this, 0, object)?;
    Ok(0)
}

/// A picture of an `ImageReader`.
fn attach(env: &Env, words: &[u32]) -> Result<u64, Thrown> {
    let mut words = Words::new(words);
    let _this = words.object();
    let writer = words.peer::<Writer>(env)?;
    let image = words.peer::<Arc<Image>>(env)?;
    let _format = words.int();
    let (time, space) = (words.long(), words.int());
    writer.send(env, &image, time, space);
    Ok(0)
}

/// `SurfaceUtils`, by which an `ImageWriter` learns what its surface wants.
fn register_utils(reg: &mut Registry) {
    fn known<T>(env: &Env, surface: Ref, get: impl FnOnce(&Target) -> T) -> Option<T> {
        target_of(env, surface).map(|target| get(&target)).map_err(|thrown| env.catch(thrown)).ok()
    }
    fn of(env: &Env, surface: Ref, get: impl FnOnce(&Target) -> i32) -> i32 {
        known(env, surface, get).unwrap_or(BAD_VALUE)
    }
    /// What the reader of a surface does with its pictures, as the allocator of a phone names it: programs read them often, an encoder
    /// gets them, or the graphics card and the screen do.
    fn usage(target: &Target) -> i64 {
        const READ: i64 = 0x3;
        const ENCODER: i64 = 0x1_0000;
        const SCREEN: i64 = 0x100 | 0x800;
        match target.layer.format.load(Ordering::Relaxed) {
            PRIVATE => ENCODER,
            YUV | JPEG => READ,
            _ => SCREEN,
        }
    }
    reg.class("android/hardware/camera2/utils/SurfaceUtils")
        .method("nativeDetectSurfaceType", "(Landroid/view/Surface;)I", |env: &Env, surface: Ref| {
            of(env, surface, |t| t.layer.format.load(Ordering::Relaxed))
        })
        // Two objects can stand for one surface.
        .method("nativeGetSurfaceId", "(Landroid/view/Surface;)J", |env: &Env, surface: Ref| {
            known(env, surface, |t| Arc::as_ptr(&t.layer) as i64).unwrap_or(0)
        })
        .method("nativeDetectSurfaceUsageFlags", "(Landroid/view/Surface;)J", |env: &Env, surface: Ref| {
            known(env, surface, usage).unwrap_or(0)
        })
        .method("nativeDetectSurfaceDataspace", "(Landroid/view/Surface;)I", |env: &Env, surface: Ref| {
            of(env, surface, |_| 0)
        })
        .method(
            "nativeDetectSurfaceDimens",
            "(Landroid/view/Surface;[I)I",
            |env: &Env, surface: Ref, out: Ref| {
                let out = env.elements::<i32>(out)?;
                Ok::<_, Thrown>(of(env, surface, |t| {
                    let (width, height) = t.size();
                    out.write(0, &[width, height]);
                    0
                }))
            },
        );
}

pub(super) fn register(reg: &mut Registry) {
    register_utils(reg);
    reg.class(CLASS)
        .raw(
            "nativeInit",
            "(Ljava/lang/Object;Landroid/view/Surface;IIIZIIJ)J",
            NativeCode::raw(|env, _, words| create(env, words)),
        )
        .method("nativeClose", "(J)V", |_: &Env, _: Ref, writer: Peer<Writer>| writer.free())
        .method("nativeDequeueInputImage", "(JLandroid/media/Image;)V", next)
        .method("cancelImage", "(JLandroid/media/Image;)V", cancel)
        .raw(
            "nativeQueueInputImage",
            "(JLandroid/media/Image;JIIIIIII)V",
            NativeCode::raw(|env, _, words| queue(env, words)),
        )
        .raw(
            "nativeAttachAndQueueImage",
            "(JJIJIIIIIII)I",
            NativeCode::raw(|env, _, words| attach(env, words)),
        );
    reg.class(IMAGE)
        .method(
            "nativeCreatePlanes",
            "(II)[Landroid/media/ImageWriter$WriterSurfaceImage$SurfacePlane;",
            |env: &Env, this: Ref, count: i32, _format: i32| planes(env, this, count, IMAGE),
        )
        .method("nativeGetWidth", "()I", |env: &Env, this: Ref| {
            Ok::<_, Thrown>(picture(env, this)?.size().0 as i32)
        })
        .method("nativeGetHeight", "()I", |env: &Env, this: Ref| {
            Ok::<_, Thrown>(picture(env, this)?.size().1 as i32)
        })
        .method("nativeGetFormat", "(I)I", |env: &Env, this: Ref, _space: i32| {
            Ok::<_, Thrown>(picture(env, this)?.format)
        });
    nothing(reg, CLASS, &[("nativeClassInit", "()V")]);
}
