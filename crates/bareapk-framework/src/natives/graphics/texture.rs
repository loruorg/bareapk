//! Surfaces that are part of a picture: `SurfaceTexture`, `TextureView`, and drawing by hand with `Surface.lockCanvas`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use bareapk_gfx::bitmap::{Bitmap, ImageInfo};
use bareapk_gfx::canvas::{Live, Paint, Painter, Surface as Drawing};
use bareapk_gfx::color::Color;
use bareapk_gfx::geom::{Matrix, Rect};
use bareapk_gfx::raster::BlendMode;
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::animator::callback;
use super::bitmap::no_memory;
use super::canvas::CanvasPeer;
use super::paint::PaintRef;
use super::peers::{MatrixPeer, matrix, read_rect, write_rect};
use crate::gl::Attached;
use crate::natives::view::surface::{Layer, Target, new_target};

/// The Rust side of a `SurfaceTexture`. Whoever draws on its surface gives the pictures to the layer.
pub(crate) struct TexturePeer {
    pub layer: Arc<Layer>,
    released: AtomicBool,
    /// When the picture came that `updateTexImage` has taken last.
    time: AtomicU64,
    /// The texture of OpenGL that shows the pictures.
    attached: Mutex<Attached>,
}

const TEXTURE: &str = "android/graphics/SurfaceTexture";
const FIELD: &str = "mSurfaceTexture";

/// The texture behind a `SurfaceTexture` object.
pub(crate) fn texture_of(env: &Env, object: Ref) -> Result<Peer<TexturePeer>, Thrown> {
    let raw = env.field::<i64>(object, FIELD)?;
    Peer::from_raw(env, raw).ok_or_else(|| env.throw_state("the SurfaceTexture was released"))
}

fn init(env: &Env, this: Ref, detached: bool, name: i32, _single: bool, weak: Ref) -> Result<(), Thrown> {
    let layer = Layer::new(env.vm(), 1, 1);
    let tell = callback(env, weak, |env, weak| {
        env.call_static(TEXTURE, "postEventFromNative", "(Ljava/lang/ref/WeakReference;)V", (weak,))
    });
    *layer.listener.lock() = Some(tell);
    let attached = Mutex::new(Attached::new((!detached).then_some(name as u32)));
    let peer = TexturePeer { layer, released: AtomicBool::new(false), time: AtomicU64::new(0), attached };
    env.set_field(this, FIELD, Peer::new(env, peer).raw())
}

fn finalize(env: &Env, this: Ref) -> Result<(), Thrown> {
    env.free_peer(env.field::<i64>(this, FIELD)?);
    env.set_field(this, FIELD, 0i64)
}

fn update(env: &Env, this: Ref) -> Result<(), Thrown> {
    let texture = texture_of(env, this)?;
    if !env.blocking(|| texture.attached.lock().update(env.vm(), &texture.layer)) {
        return Err(env.throw_state("Unable to update texture contents (see logcat for details)"));
    }
    texture.time.store(env.vm().os().monotonic_nanos() as u64, Ordering::Relaxed);
    Ok(())
}

/// The matrix for textures, whose first row is at the bottom.
fn transform(env: &Env, _this: Ref, to: Ref) -> Result<(), Thrown> {
    let mut m = [0.0f32; 16];
    (m[0], m[5], m[10], m[13], m[15]) = (1.0, -1.0, 1.0, 1.0, 1.0);
    env.array_range::<f32>(to, 0, 16)?.write(0, &m);
    Ok(())
}

/// The result of the native methods that Java turns into an exception.
const NO_CONTEXT: i32 = -1;

fn attach(env: &Env, this: Ref, name: i32) -> Result<i32, Thrown> {
    let texture = texture_of(env, this)?;
    let done = texture.attached.lock().attach(env.vm(), name as u32);
    Ok(if done { 0 } else { NO_CONTEXT })
}

fn detach(env: &Env, this: Ref) -> Result<i32, Thrown> {
    let texture = texture_of(env, this)?;
    let done = env.blocking(|| texture.attached.lock().detach(env.vm()));
    Ok(if done { 0 } else { NO_CONTEXT })
}

fn register_texture(reg: &mut Registry) {
    reg.class(TEXTURE)
        .method("nativeInit", "(ZIZLjava/lang/ref/WeakReference;)V", init)
        .method("nativeFinalize", "()V", finalize)
        .method("nativeSetDefaultBufferSize", "(II)V", |env: &Env, this: Ref, width: i32, height: i32| {
            let texture = texture_of(env, this)?;
            let mut state = texture.layer.state.lock();
            (state.width, state.height) = (width, height);
            Ok::<(), Thrown>(())
        })
        .method("nativeUpdateTexImage", "()V", update)
        .method("nativeReleaseTexImage", "()V", |env: &Env, this: Ref| {
            let texture = texture_of(env, this)?;
            env.blocking(|| texture.attached.lock().release(env.vm()));
            Ok::<(), Thrown>(())
        })
        .method("nativeAttachToGLContext", "(I)I", attach)
        .method("nativeDetachFromGLContext", "()I", detach)
        .method("nativeGetTransformMatrix", "([F)V", transform)
        .method("nativeGetTimestamp", "()J", |env: &Env, this: Ref| {
            Ok::<i64, Thrown>(texture_of(env, this)?.time.load(Ordering::Relaxed) as i64)
        })
        .method("nativeGetDataSpace", "()I", |_: &Env, _: Ref| 0)
        .method("nativeRelease", "()V", |env: &Env, this: Ref| {
            let texture = texture_of(env, this)?;
            texture.released.store(true, Ordering::Relaxed);
            texture.layer.clear();
            Ok::<(), Thrown>(())
        })
        .method("nativeIsReleased", "()Z", |env: &Env, this: Ref| {
            Ok::<bool, Thrown>(texture_of(env, this)?.released.load(Ordering::Relaxed))
        });
    reg.class("android/view/Surface").method(
        "nativeCreateFromSurfaceTexture",
        "(Landroid/graphics/SurfaceTexture;)J",
        |env: &Env, texture: Ref| {
            Ok::<Peer<Target>, Thrown>(new_target(env, &texture_of(env, texture)?.layer))
        },
    );
}

/// `TextureLayer`: a drawing call that shows the newest picture of a texture.
#[derive(Default)]
pub(super) struct TextureLayer(Mutex<LayerState>);

pub(super) struct LayerPeer(pub Arc<TextureLayer>);

#[derive(Default)]
struct LayerState {
    source: Option<Arc<Layer>>,
    width: i32,
    height: i32,
    transform: Matrix,
    paint: Paint,
    /// Number of the picture that the last frame has shown.
    seen: Option<u64>,
    changed: bool,
    bitmap: Option<(u64, Bitmap)>,
}

impl LayerState {
    /// The newest picture, and its number.
    fn picture(&mut self) -> Option<Bitmap> {
        let source = self.source.as_ref()?;
        let number = source.state.lock().frames;
        if let Some((_, bitmap)) = self.bitmap.as_ref().filter(|(n, _)| *n == number) {
            return Some(bitmap.clone());
        }
        let picture = source.picture()?;
        let bitmap = Bitmap::from_bytes(ImageInfo::rgba(picture.width, picture.height), &picture.look())?;
        self.bitmap = Some((number, bitmap.clone()));
        Some(bitmap)
    }
}

impl TextureLayer {
    pub fn detach(&self) {
        let mut own = self.0.lock();
        (own.source, own.bitmap, own.changed) = (None, None, true);
    }

    /// `TextureView.getBitmap`: the picture fills the bitmap.
    pub fn copy_into(&self, to: &Bitmap) -> bool {
        let picture = self.0.lock().picture();
        let Some(picture) = picture else { return false };
        let all = |b: &Bitmap| b.info().bounds().to_rect();
        let paint = Paint { filter_bitmap: true, anti_alias: false, ..Paint::default() };
        let paint = paint.with_blend(BlendMode::Src);
        Drawing::new(to).draw(|p| p.draw_bitmap_rect(&picture, &all(&picture), &all(to), &paint));
        true
    }
}

impl Live for TextureLayer {
    fn draw(&self, painter: &mut Painter) {
        let (picture, bounds, transform, paint) = {
            let mut own = self.0.lock();
            let bounds = Rect::new(0.0, 0.0, own.width as f32, own.height as f32);
            (own.picture(), bounds, own.transform, own.paint.clone())
        };
        let Some(picture) = picture else { return };
        let count = painter.save();
        painter.concat(&transform);
        painter.draw_bitmap_rect(&picture, &picture.info().bounds().to_rect(), &bounds, &paint);
        painter.restore_to_count(count);
    }

    fn advance(&self, _: i64, _: bool) -> bool {
        let mut own = self.0.lock();
        let now = own.source.as_ref().map(|s| s.state.lock().frames);
        let new = std::mem::take(&mut own.changed) || own.seen != now;
        own.seen = now;
        new
    }

    fn is_running(&self) -> bool {
        // A new picture makes the view ask for a frame.
        false
    }

    fn bounds(&self) -> Rect {
        let own = self.0.lock();
        own.transform.map_rect(&Rect::new(0.0, 0.0, own.width as f32, own.height as f32))
    }
}

pub(super) fn new_layer(env: &Env) -> Peer<LayerPeer> {
    Peer::new(env, LayerPeer(Arc::default()))
}

fn register_layer(reg: &mut Registry) {
    type L = Peer<LayerPeer>;
    reg.class("android/graphics/TextureLayer")
        .method("nPrepare", "(JIIZ)Z", |_: &Env, l: L, width: i32, height: i32, _opaque: bool| {
            let mut own = l.0.0.lock();
            (own.width, own.height, own.changed) = (width, height, true);
            true
        })
        .method("nSetLayerPaint", "(JJ)V", |_: &Env, l: L, paint: PaintRef| {
            let mut paint = paint.map(|p| p.paint()).unwrap_or_default();
            paint.filter_bitmap = true;
            let mut own = l.0.0.lock();
            (own.paint, own.changed) = (paint, true);
        })
        .method("nSetTransform", "(JJ)V", |_: &Env, l: L, m: Option<Peer<MatrixPeer>>| {
            let mut own = l.0.0.lock();
            (own.transform, own.changed) = (matrix(m).unwrap_or_default(), true);
        })
        .method(
            "nSetSurfaceTexture",
            "(JLandroid/graphics/SurfaceTexture;)V",
            |env: &Env, l: L, texture: Ref| {
                let source = texture.non_null().map(|t| texture_of(env, t)).transpose()?;
                let mut own = l.0.0.lock();
                own.source = source.map(|s| s.layer.clone());
                (own.bitmap, own.changed) = (None, true);
                Ok::<(), Thrown>(())
            },
        )
        .method("nUpdateSurfaceTexture", "(J)V", |_: &Env, l: L| l.0.0.lock().changed = true);
}

/// Gives a canvas the bitmap of a surface, which still has what was drawn before.
fn lock_canvas(env: &Env, target: &Peer<Target>, canvas: Ref, dirty: Ref) -> Result<i64, Thrown> {
    env.blocking(|| target.wait_for_buffer(env.vm().os().monotonic_nanos()));
    let (width, height) = target.size();
    let (width, height) = (width.max(0) as u32, height.max(0) as u32);
    let (bitmap, is_new) = {
        let mut own = target.layer.by_hand.lock();
        let fits = own.take().filter(|b| (b.width(), b.height()) == (width, height));
        let is_new = fits.is_none();
        let fits = fits.or_else(|| Bitmap::new(ImageInfo::rgba(width, height)));
        own.clone_from(&fits);
        (fits.ok_or_else(|| no_memory(env, width, height))?, is_new)
    };
    let raw = env.field::<i64>(canvas, "mNativeCanvasWrapper")?;
    let peer = Peer::<CanvasPeer>::from_raw(env, raw);
    let peer = peer.ok_or_else(|| env.throw_argument("the canvas was freed"))?;
    peer.set_bitmap(&bitmap);
    if let Some(dirty) = dirty.non_null() {
        let all = bitmap.info().bounds();
        let part = read_rect(env, dirty)?.intersect(&all);
        // Nothing can stay in a bitmap without a picture.
        let part = if part.is_empty() || is_new { all } else { part };
        write_rect(env, dirty, part)?;
        peer.clip(&part.to_rect());
    } else {
        // What was there before is undefined for the app. Transparent pixels are the safest answer.
        bitmap.erase(Color::TRANSPARENT);
    }
    env.set_field(canvas, "mDensity", 0)?;
    Ok(target.raw())
}

/// Shows what the app has drawn.
fn unlock_canvas(env: &Env, target: Peer<Target>, canvas: Ref) -> Result<(), Thrown> {
    let raw = env.field::<i64>(canvas, "mNativeCanvasWrapper")?;
    if let Some(peer) = Peer::<CanvasPeer>::from_raw(env, raw) {
        peer.leave_bitmap();
    }
    let bitmap = target.layer.by_hand.lock().clone();
    let bitmap = bitmap.ok_or_else(|| env.throw_state("the surface was not locked"))?;
    target.queue_buffer(env.vm().os().monotonic_nanos());
    // The object can be released while the thread waits.
    let target = (*target).clone();
    env.blocking(|| {
        target.present_filled(bitmap.width(), bitmap.height(), |to| {
            to.copy_from_slice(&bitmap.read().bytes()[..bitmap.byte_count()]);
        });
    });
    Ok(())
}

fn register_drawing_by_hand(reg: &mut Registry) {
    type T = Peer<Target>;
    reg.class("android/view/Surface")
        .method(
            "nativeLockCanvas",
            "(JLandroid/graphics/Canvas;Landroid/graphics/Rect;)J",
            |env: &Env, target: T, canvas: Ref, dirty: Ref| {
                let raw = lock_canvas(env, &target, canvas, dirty)?;
                // `unlockCanvasAndPost` releases the surface once more.
                target.hold();
                Ok::<i64, Thrown>(raw)
            },
        )
        .method("nativeUnlockCanvasAndPost", "(JLandroid/graphics/Canvas;)V", unlock_canvas);
    reg.class("android/view/TextureView")
        .method(
            "nCreateNativeWindow",
            "(Landroid/graphics/SurfaceTexture;)V",
            |env: &Env, this: Ref, texture: Ref| {
                let target = new_target(env, &texture_of(env, texture)?.layer);
                env.set_field(this, "mNativeWindow", target.raw())
            },
        )
        .method("nDestroyNativeWindow", "()V", |env: &Env, this: Ref| {
            env.free_peer(env.field::<i64>(this, "mNativeWindow")?);
            env.set_field(this, "mNativeWindow", 0i64)
        })
        .method(
            "nLockCanvas",
            "(JLandroid/graphics/Canvas;Landroid/graphics/Rect;)Z",
            |env: &Env, target: T, canvas: Ref, dirty: Ref| {
                lock_canvas(env, &target, canvas, dirty)?;
                Ok::<bool, Thrown>(true)
            },
        )
        .method("nUnlockCanvasAndPost", "(JLandroid/graphics/Canvas;)V", unlock_canvas);
}

pub(super) fn register(reg: &mut Registry) {
    register_texture(reg);
    register_layer(reg);
    register_drawing_by_hand(reg);
}
