//! `android.media.ImageReader`.

use std::sync::Arc;

use bareapk_gfx::bitmap::{Bitmap, ImageInfo};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};

use super::events::Listener;
use super::format::buffer_over;
use super::images::{Image, Images, Without};
use crate::natives::graphics::hardware_buffer::BufferPeer;
use crate::natives::view::surface::new_target;
use crate::raw::nothing;

const CLASS: &str = "android/media/ImageReader";
const CONTEXT: &str = "mNativeContext";
const IMAGE: &str = "android/media/ImageReader$SurfaceImage";
pub(super) const BUFFER: &str = "mNativeBuffer";

/// Answers of `nativeImageSetup`.
const SUCCESS: i32 = 0;
const NO_BUFFERS: i32 = 1;
const MAX_IMAGES: i32 = 2;

type Reader = Arc<Images>;

fn reader(env: &Env, this: Ref) -> Result<Reader, Thrown> {
    let raw = env.field::<i64>(this, CONTEXT)?;
    let closed = || env.throw_state("ImageReader is not initialized or was already closed");
    Peer::<Reader>::from_raw(env, raw).map(|r| (*r).clone()).ok_or_else(closed)
}

#[allow(clippy::too_many_arguments)] // Java code gives them all.
fn set_up(
    env: &Env,
    this: Ref,
    weak: Ref,
    width: i32,
    height: i32,
    most: i32,
    _usage: i64,
    format: i32,
    _space: i32,
) -> Result<(), Thrown> {
    let images = Images::new(env.vm(), width, height, format, most.max(1) as usize);
    let images = images.ok_or_else(|| env.throw_state("the session has ended"))?;
    let listener = Listener::new(env, CLASS, weak);
    images.set_listener(Some(Box::new(move || listener.tell_plainly())));
    env.set_field(this, CONTEXT, Peer::new(env, images).raw())
}

fn close(env: &Env, this: Ref) -> Result<(), Thrown> {
    let raw = env.field::<i64>(this, CONTEXT)?;
    if let Some(r) = Peer::<Reader>::from_raw(env, raw) {
        env.set_field(this, CONTEXT, 0i64)?;
        r.close();
        r.free();
    }
    Ok(())
}

/// Gives an `Image` object the next picture.
fn next(env: &Env, this: Ref, object: Ref) -> Result<i32, Thrown> {
    match reader(env, this)?.take() {
        Ok(image) => {
            env.set_field(object, "mTimestamp", image.time)?;
            env.set_field(object, BUFFER, Peer::new(env, image).raw())?;
            Ok(SUCCESS)
        }
        Err(Without::Pictures) => Ok(NO_BUFFERS),
        Err(Without::Room) => Ok(MAX_IMAGES),
    }
}

pub(super) fn picture(env: &Env, object: Ref) -> Result<Peer<Arc<Image>>, Thrown> {
    let raw = env.field::<i64>(object, BUFFER)?;
    Peer::from_raw(env, raw).ok_or_else(|| env.throw_state("Image is not initialized"))
}

/// Takes the picture away from an `Image` object.
fn give_back(env: &Env, this: Ref, object: Ref) -> Result<(), Thrown> {
    let raw = env.field::<i64>(object, BUFFER)?;
    if let Some(image) = Peer::<Arc<Image>>::from_raw(env, raw) {
        env.set_field(object, BUFFER, 0i64)?;
        // A closed reader has no pictures to count.
        let raw = env.field::<i64>(this, CONTEXT)?;
        if let Some(r) = Peer::<Reader>::from_raw(env, raw) {
            r.give_back(&image);
        }
        image.free();
    }
    Ok(())
}

/// The parts of a picture as objects of the class `SurfacePlane` inside of the class of the image.
pub(super) fn planes(env: &Env, object: Ref, count: i32, class: &str) -> Result<Ref, Thrown> {
    let image = picture(env, object)?;
    let text = format!("(L{class};IILjava/nio/ByteBuffer;)V");
    let class = &format!("{class}$SurfacePlane");
    let out = env.ref_vec();
    for p in env.blocking(|| image.planes()).into_iter().take(count.max(0) as usize) {
        let buffer = buffer_over(env, p.address, p.size)?;
        out.push(env.new_object(class, &text, (object, p.row as i32, p.pixel as i32, buffer))?);
    }
    out.to_array(env.find_class(class)?)
}

fn hardware_buffer(env: &Env, object: Ref) -> Result<Ref, Thrown> {
    // `USAGE_CPU_READ_OFTEN` and `USAGE_GPU_SAMPLED_IMAGE`.
    const USAGE: i64 = 0x103;
    let image = picture(env, object)?;
    let pixels = env.blocking(|| image.pixels());
    let info = ImageInfo::rgba(pixels.width, pixels.height);
    let bitmap = Bitmap::from_bytes(info, &pixels.pixels);
    let bitmap = bitmap.ok_or_else(|| env.throw_state("there is no memory for the picture"))?;
    let (width, height) = (pixels.width as i32, pixels.height as i32);
    let buffer = BufferPeer { bitmap, format: 1, width, height, layers: 1, usage: USAGE };
    env.new_object("android/hardware/HardwareBuffer", "(J)V", (Peer::new(env, buffer).raw(),))
}

/// `ImageFormat.JPEG`, and the two formats that the platform has for bytes without a form.
const JPEG: i32 = 0x100;
const BLOB: i32 = 0x21;
/// `DataSpace` of pictures with brightness and color in their full range.
const JFIF: i32 = 0x08c2_0000;

/// Numbers of formats that apps know, and those of the platform. Most are the same.
fn register_formats(reg: &mut Registry) {
    const YUV: i32 = 0x23;
    reg.class("android/media/PublicFormatUtils")
        .method(
            "nativeGetHalFormat",
            "(I)I",
            |_: &Env, format: i32| if format == JPEG { BLOB } else { format },
        )
        .method(
            "nativeGetHalDataspace",
            "(I)I",
            |_: &Env, format: i32| {
                if matches!(format, JPEG | YUV) { JFIF } else { 0 }
            },
        )
        .method(
            "nativeGetPublicFormat",
            "(II)I",
            |_: &Env, format: i32, _space: i32| {
                if format == BLOB { JPEG } else { format }
            },
        );
}

pub(super) fn register(reg: &mut Registry) {
    register_formats(reg);
    reg.class(CLASS)
        .method("nativeInit", "(Ljava/lang/Object;IIIJII)V", set_up)
        .method("nativeClose", "()V", close)
        .method("nativeGetSurface", "()Landroid/view/Surface;", |env: &Env, this: Ref| {
            let target = new_target(env, &reader(env, this)?.target.layer);
            env.new_object("android/view/Surface", "(J)V", (target.raw(),))
        })
        .method("nativeImageSetup", "(Landroid/media/Image;)I", next)
        .method("nativeReleaseImage", "(Landroid/media/Image;)V", give_back)
        .method(
            "nativeDetachImage",
            "(Landroid/media/Image;Z)I",
            |env: &Env, this: Ref, object: Ref, _: bool| {
                // The picture stays with its object.
                let image = picture(env, object)?;
                reader(env, this)?.give_back(&image);
                Ok::<_, Thrown>(0)
            },
        );
    reg.class(IMAGE)
        .method(
            "nativeCreatePlanes",
            "(IIJ)[Landroid/media/ImageReader$SurfaceImage$SurfacePlane;",
            |env: &Env, this: Ref, count: i32, _format: i32, _usage: i64| planes(env, this, count, IMAGE),
        )
        .method("nativeGetWidth", "()I", |env: &Env, this: Ref| {
            Ok::<_, Thrown>(picture(env, this)?.size().0 as i32)
        })
        .method("nativeGetHeight", "()I", |env: &Env, this: Ref| {
            Ok::<_, Thrown>(picture(env, this)?.size().1 as i32)
        })
        .method("nativeGetFormat", "(I)I", |env: &Env, this: Ref, _format: i32| {
            // Both kinds of formats have the same numbers for all that a reader can have here.
            Ok::<_, Thrown>(picture(env, this)?.format)
        })
        .method("nativeGetFenceFd", "()I", |_: &Env, _: Ref| -1)
        .method("nativeGetHardwareBuffer", "()Landroid/hardware/HardwareBuffer;", hardware_buffer);
    // Pictures that nobody waits for use no memory.
    nothing(reg, CLASS, &[("nativeClassInit", "()V"), ("nativeDiscardFreeBuffers", "()V")]);
}
