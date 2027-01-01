//! `android.window.ScreenCapture`: pictures of the whole screen for tools and tests. An app has no permission for them.

use std::sync::{Arc, Weak};

use bareapk_gfx::bitmap::{Bitmap, ImageInfo};
use bareapk_vm::{Env, Global, Peer, Ref, Registry, Thrown, Vm};

use crate::natives::graphics::hardware_buffer::BufferPeer;
use crate::natives::os::parcel;
use crate::screen;
use crate::session::{Session, session};

const CLASS: &str = "android/window/ScreenCapture";
const PERMISSION_DENIED: i32 = -1;

/// A part of the screen, with red, green, blue and alpha for each pixel.
pub(crate) struct Shot {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// The screen, or the part of it in a `Rect`. Windows that want no pictures are black, and before the app has drawn all is.
pub(crate) fn shot(env: &Env, session: &Session, part: Ref) -> Result<Shot, Thrown> {
    let picture = env.blocking(|| screen::of(env.vm()).picture(session, true));
    let picture = picture.map_or_else(|| screen::dark(session), |shot| shot.picture);
    let (width, height) = (picture.width as i32, picture.height as i32);
    let side = |name: &str, all: i32| {
        if part.is_null() { Ok(all) } else { env.field::<i32>(part, name) }
    };
    let (left, top) = (side("left", 0)?.clamp(0, width), side("top", 0)?.clamp(0, height));
    let (right, bottom) =
        (side("right", width)?.clamp(left, width), side("bottom", height)?.clamp(top, height));
    if left == right || top == bottom {
        return Err(env.throw_argument("the crop is outside of the screen"));
    }
    let rows =
        picture.pixels.chunks_exact(width as usize * 4).skip(top as usize).take((bottom - top) as usize);
    let pixels = rows.flat_map(|row| &row[left as usize * 4..right as usize * 4]).copied().collect();
    Ok(Shot { width: (right - left) as u32, height: (bottom - top) as u32, pixels })
}

/// Who gets a picture. It can have come from another process, whose runtime has the object.
struct Listener {
    vm: Weak<Vm>,
    /// `Consumer<ScreenshotHardwareBuffer>`
    consumer: Global,
}

struct ListenerPeer(Arc<Listener>);

impl Listener {
    /// Gives the picture on a thread of its own, as the system does, in the runtime of the listener.
    fn give(self: Arc<Self>, picture: Bitmap) -> std::io::Result<()> {
        let work = move || {
            let Some(vm) = self.vm.upgrade() else { return };
            let Ok(env) = vm.attach("ScreenCapture", true) else { return };
            let result = self.accept(&env, picture);
            env.ignore(result);
        };
        std::thread::Builder::new().name("ScreenCapture".into()).spawn(work).map(drop)
    }

    fn accept(&self, env: &Env, picture: Bitmap) -> Result<(), Thrown> {
        /// `HardwareBuffer.USAGE_CPU_READ_OFTEN` and `USAGE_GPU_SAMPLED_IMAGE`.
        const USAGE: i64 = 0x3 | 0x100;
        /// The place of `ColorSpace.Named.SRGB`.
        const SRGB: i32 = 0;
        let buffer = Peer::new(env, BufferPeer::of(picture, USAGE));
        let buffer = env.new_object("android/hardware/HardwareBuffer", "(J)V", (buffer.raw(),))?;
        let class = "android/window/ScreenCapture$ScreenshotHardwareBuffer";
        let types =
            "(Landroid/hardware/HardwareBuffer;IZZ)Landroid/window/ScreenCapture$ScreenshotHardwareBuffer;";
        let made: Ref = env.call_static(class, "createFromNative", types, (buffer, SRGB, false, false))?;
        env.call(self.consumer.get(env), "accept", "(Ljava/lang/Object;)V", (made,))
    }
}

/// Takes the picture that `CaptureArgs` want and gives it to a `ScreenCaptureListener`.
pub(crate) fn capture(env: &Env, arguments: Ref, listener: Ref) -> Result<(), Thrown> {
    capture_for(env, arguments, env.field::<i64>(listener, "mNativeObject")?)
}

fn capture_for(env: &Env, arguments: Ref, listener: i64) -> Result<(), Thrown> {
    let Some(listener) = Peer::<ListenerPeer>::from_raw(env, listener) else {
        return Err(env.throw_null("the listener"));
    };
    let part = if arguments.is_null() { Ref::NULL } else { env.field(arguments, "mSourceCrop")? };
    if !arguments.is_null() {
        let scale = |name: &str| env.field::<f32>(arguments, name);
        if (scale("mFrameScaleX")?, scale("mFrameScaleY")?) != (1.0, 1.0) {
            env.vm().note_missing("ScreenCapture with another size");
        }
    }
    let Shot { width, height, pixels } = shot(env, &session(env), part)?;
    let picture = env.blocking(|| Bitmap::from_bytes(ImageInfo::rgba(width, height), &pixels));
    let picture =
        picture.ok_or_else(|| env.throw("java/lang/OutOfMemoryError", "a picture of the screen"))?;
    listener.0.clone().give(picture).map_err(|e| env.throw_state(&format!("no thread for a picture: {e}")))
}

fn capture_display(env: &Env, arguments: Ref, listener: i64) -> Result<i32, Thrown> {
    // Only the system and the shell of a phone have it.
    if !session(env).may("android.permission.READ_FRAME_BUFFER") {
        return Ok(PERMISSION_DENIED);
    }
    capture_for(env, arguments, listener).map(|()| 0)
}

pub(super) fn register(reg: &mut Registry) {
    let peer = |env: &Env, listener: Arc<Listener>| Peer::new(env, ListenerPeer(listener)).raw();
    reg.class(CLASS)
        .method("getNativeListenerFinalizer", "()J", |env: &Env| Peer::<ListenerPeer>::finalizer(env))
        .method(
            "nativeCreateScreenCaptureListener",
            "(Ljava/util/function/Consumer;)J",
            move |env: &Env, consumer: Ref| {
                peer(env, Arc::new(Listener { vm: Arc::downgrade(env.vm()), consumer: env.global(consumer) }))
            },
        )
        .method(
            "nativeWriteListenerToParcel",
            "(JLandroid/os/Parcel;)V",
            |env: &Env, listener: Peer<ListenerPeer>, to: Ref| -> Result<(), Thrown> {
                parcel::of_object(env, to)?.write_host(listener.0.clone());
                Ok(())
            },
        )
        .method(
            "nativeReadListenerFromParcel",
            "(Landroid/os/Parcel;)J",
            move |env: &Env, from: Ref| -> Result<i64, Thrown> {
                let listener = parcel::of_object(env, from)?.read_host::<Listener>();
                Ok(listener.map_or(0, |listener| peer(env, listener)))
            },
        )
        .method(
            "nativeCaptureDisplay",
            "(Landroid/window/ScreenCapture$DisplayCaptureArgs;J)I",
            capture_display,
        );
}
