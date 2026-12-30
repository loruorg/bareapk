//! `SurfaceControl`, `Surface` and `BLASTBufferQueue`: where the app draws.
//!
//! A [`Layer`] is a rectangle on the screen with its last picture. A `SurfaceControl` names one, a `Surface` draws into
//! one, and a transaction changes several at a time.

use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use bareapk_gfx::bitmap::Bitmap;
use bareapk_gfx::geom::IRect;
use bareapk_gl::egl::Frame as Drawn;
use bareapk_vm::{Env, Global, NativeCode, Peer, Ref, Registry, Thrown, Vm};
use parking_lot::Mutex;

use super::super::graphics::hardware_buffer::{of_object as buffer_of, picture_of};
use super::super::os::parcel;
use super::scale::scale;
use crate::raw::{Words, nothing};
use crate::screen::{self, Content, Picture, Screen};
use crate::session::{self, Session, session};
use crate::sheet::{self, Sheet};

const FLAG_HIDDEN: i32 = 1;
const NO_WINDOW: &str = "the surface was released";

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LayerState {
    pub width: i32,
    pub height: i32,
    pub x: f32,
    pub y: f32,
    pub z: i32,
    pub alpha: f32,
    pub visible: bool,
    pub frames: u64,
    /// How much larger the picture is on the screen, for surfaces with a size of their own.
    pub scale: (f32, f32),
}

/// Where a layer is on the screen, and how it is seen there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Place {
    pub x: f32,
    pub y: f32,
    pub scale: (f32, f32),
    pub alpha: f32,
}

type Listener = Arc<dyn Fn() + Send + Sync>;

/// A rectangle on the screen.
pub(crate) struct Layer {
    id: i32,
    pub state: Mutex<LayerState>,
    parent: Mutex<Option<Arc<Layer>>>,
    /// The layer that `z` counts from, when that is not the parent.
    beside: Mutex<Option<Weak<Layer>>>,
    content: Mutex<Option<Content>>,
    /// The bitmap that `lockCanvas` gives to the app. It keeps what was drawn before.
    pub by_hand: Mutex<Option<Bitmap>>,
    /// When the last picture is on the screen, in nanoseconds of the monotonic clock.
    on_screen: Mutex<i64>,
    /// Runs after each new picture, for a `SurfaceTexture`.
    pub listener: Mutex<Option<Listener>>,
    /// Gets all pictures in the place of the screen, for an `ImageReader`.
    pub taker: Mutex<Option<Taker>>,
}

/// A picture on its way to a surface.
pub(crate) enum Frame {
    Pixels(Arc<Picture>),
    /// Just as a decoder has made it.
    Decoded(bareapk_media::codec::Picture),
}

pub(crate) type Taker = Arc<dyn Fn(Frame) + Send + Sync>;

/// The Rust side of a `SurfaceControl`.
pub(crate) struct Control(pub Arc<Layer>);

/// The Rust side of a `Surface`. Drawing code gives its pictures to [`Target::present`].
#[derive(Clone)]
pub(crate) struct Target {
    pub layer: Arc<Layer>,
    session: Arc<Session>,
    screen: Arc<Screen>,
    /// How many `nativeRelease` calls are still to come. A locked canvas counts too.
    holders: Arc<AtomicUsize>,
}

/// The Rust side of a `BLASTBufferQueue`.
#[derive(Default)]
struct Queue {
    layer: Mutex<Option<Arc<Layer>>>,
}

/// Changes a layer. True if it looks different after that.
type Change = Box<dyn FnOnce() -> bool + Send + Sync>;

/// The buffer that a layer gets with a transaction.
struct NewPicture {
    layer: Arc<Layer>,
    /// None takes the present one away.
    pixels: Option<Bitmap>,
    /// Hears when the app can draw into the buffer again.
    released: Option<Global>,
}

/// The Rust side of a `SurfaceControl.Transaction`.
#[derive(Default)]
struct Transaction {
    changes: Mutex<Vec<Change>>,
    pictures: Mutex<Vec<NewPicture>>,
    /// `TransactionCommittedListener` objects that hear when it is done.
    listeners: Mutex<Vec<Global>>,
}

#[derive(Default)]
struct Numbers(AtomicI32);

impl Layer {
    pub fn new(vm: &Vm, width: i32, height: i32) -> Arc<Self> {
        let numbers = vm.extension::<Numbers>();
        let id = numbers.0.fetch_add(1, Ordering::Relaxed) + 1;
        let layer = Arc::new(Self::alone(id, width, height));
        screen::of(vm).add_layer(&layer);
        layer
    }

    /// A layer that no screen knows.
    fn alone(id: i32, width: i32, height: i32) -> Self {
        let (x, y, z, alpha, scale) = (0.0, 0.0, 0, 1.0, (1.0, 1.0));
        let state = LayerState { width, height, x, y, z, alpha, visible: true, frames: 0, scale };
        Self {
            id,
            state: Mutex::new(state),
            parent: Mutex::default(),
            beside: Mutex::default(),
            content: Mutex::default(),
            by_hand: Mutex::default(),
            on_screen: Mutex::default(),
            listener: Mutex::default(),
            taker: Mutex::default(),
        }
    }

    /// A layer with a picture of one pixel, for tests.
    #[cfg(test)]
    pub fn sample(id: i32, z: i32, parent: Option<&Arc<Self>>, beside: Option<&Arc<Self>>) -> Arc<Self> {
        let layer = Self::alone(id, 1, 1);
        {
            let mut state = layer.state.lock();
            (state.x, state.z) = (id as f32, z);
        }
        *layer.parent.lock() = parent.cloned();
        *layer.beside.lock() = beside.map(Arc::downgrade);
        let picture = sheet::finished(Picture { width: 1, height: 1, pixels: vec![id as u8; 4] });
        *layer.content.lock() = Some(Content::Memory(picture));
        Arc::new(layer)
    }

    /// Whether `z` says how this layer lies to `other`.
    pub fn is_ordered_by(&self, other: &Arc<Self>) -> bool {
        match self.beside.lock().as_ref().and_then(Weak::upgrade) {
            Some(beside) => Arc::ptr_eq(&beside, other),
            None => self.parent.lock().as_ref().is_some_and(|p| Arc::ptr_eq(p, other)),
        }
    }

    /// Place on the screen, or None when this layer or one that it belongs to is hidden.
    pub fn place(&self) -> Option<Place> {
        let LayerState { x, y, alpha, visible, scale, .. } = *self.state.lock();
        if !visible {
            return None;
        }
        let parent = self.parent.lock().clone();
        match parent {
            Some(parent) => parent.place().map(|p| Place {
                x: p.x + x * p.scale.0,
                y: p.y + y * p.scale.1,
                scale: (p.scale.0 * scale.0, p.scale.1 * scale.1),
                alpha: p.alpha * alpha,
            }),
            None => Some(Place { x, y, scale, alpha }),
        }
    }

    /// The last picture that was drawn into the layer.
    pub fn picture(&self) -> Option<Arc<Sheet>> {
        self.content().map(|c| c.picture())
    }

    /// The same as [`picture`](Self::picture), without a copy from the graphics card.
    pub fn content(&self) -> Option<Content> {
        self.content.lock().clone()
    }

    /// Forgets the picture, as a window does when it is hidden.
    pub fn clear(&self) {
        *self.content.lock() = None;
    }
}

impl Target {
    /// Waits until a producer that draws by itself gets the next buffer. The screen takes one picture at each of its beats, and
    /// one more can wait in line. Without this a game that draws as fast as it can takes a whole core.
    pub fn wait_for_buffer(&self, now: i64) {
        let ahead = *self.layer.on_screen.lock() - now - self.interval();
        if ahead > 0 {
            std::thread::sleep(Duration::from_nanos(ahead as u64));
        }
    }

    /// Notes that a producer has drawn a picture, which comes on the screen after those before it.
    pub fn queue_buffer(&self, now: i64) {
        let mut on_screen = self.layer.on_screen.lock();
        *on_screen = now.max(*on_screen + self.interval());
    }

    /// Nanoseconds between two beats of the screen.
    fn interval(&self) -> i64 {
        const SECOND: f64 = 1e9;
        (SECOND / f64::from(self.session.device.state().display.refresh_rate.clamp(1.0, 1000.0))) as i64
    }

    /// A way to draw into a layer. `None` when the session has ended.
    pub fn new(vm: &Vm, layer: &Arc<Layer>) -> Option<Target> {
        let holders = Arc::new(AtomicUsize::new(1));
        Some(Target { layer: layer.clone(), session: session::of(vm)?, screen: screen::of(vm), holders })
    }

    /// Whoever takes the pictures of this surface in the place of the screen.
    pub fn taker(&self) -> Option<Taker> {
        self.layer.taker.lock().clone()
    }

    /// Shows a finished picture. The screen keeps it until the next one comes.
    pub fn present(&self, picture: Picture) {
        let all = IRect::new(0, 0, picture.width as i32, picture.height as i32);
        if let Some(taker) = self.taker() {
            self.count();
            return taker(Frame::Pixels(Arc::new(picture)));
        }
        self.present_part(sheet::finished(picture), all);
    }

    /// Shows a picture that `fill` writes, in the memory of the last one where that is possible.
    pub fn present_filled(&self, width: u32, height: u32, fill: impl FnOnce(&mut [u8])) {
        let last = self.layer.content().and_then(|c| c.in_memory());
        let last = last.filter(|p| (p.width, p.height) == (width, height));
        // The layer has one of the two. A renderer that keeps its sheet draws only changes into it.
        let own = last.filter(|p| Arc::strong_count(p) <= 2);
        let sheet = own.unwrap_or_else(|| Arc::new(Sheet::new(width, height)));
        sheet.fill(fill);
        self.present_part(sheet, IRect::new(0, 0, width as i32, height as i32));
    }

    fn count(&self) {
        self.layer.state.lock().frames += 1;
        if let Some(quiet) = self.screen.quiet.get() {
            quiet.frame();
        }
    }

    /// Shows a picture that differs from the one before only in one part.
    pub fn present_part(&self, picture: Arc<Sheet>, part: IRect) {
        self.count();
        if let Some(taker) = self.taker() {
            // It can keep several pictures, and the next frame is drawn into the same sheet.
            return taker(Frame::Pixels(Arc::new(picture.copy())));
        }
        match self.keep(Content::Memory(picture.clone())) {
            Some(listener) => listener(),
            None => self.screen.show_part(&self.session, &picture, part),
        }
    }

    /// Shows a picture that OpenGL has drawn. The screen scales it when it has another size than the surface.
    pub fn present_drawn(&self, frame: Drawn) {
        self.count();
        let content = Content::of_frame(frame);
        if let Some(taker) = self.taker() {
            return taker(Frame::Pixels(Arc::new(content.picture().copy())));
        }
        match self.keep(content) {
            Some(listener) => listener(),
            None => self.screen.show(&self.session),
        }
    }

    /// Gives the layer a new picture. When somebody listens, the picture is not on the screen by itself.
    fn keep(&self, content: Content) -> Option<Listener> {
        *self.layer.content.lock() = Some(content);
        self.layer.listener.lock().clone()
    }

    pub fn hold(&self) {
        self.holders.fetch_add(1, Ordering::Relaxed);
    }

    /// Shows a picture of any size on the whole surface.
    pub fn present_scaled(&self, picture: Picture) {
        let (width, height) = self.size();
        let picture = if (picture.width as i32, picture.height as i32) == (width, height) {
            picture
        } else {
            scale(&picture, width.max(1) as u32, height.max(1) as u32)
        };
        self.present(picture);
    }

    pub fn size(&self) -> (i32, i32) {
        let state = self.layer.state.lock();
        (state.width, state.height)
    }
}

/// The target behind a `Surface` object.
pub(crate) fn target_of(env: &Env, surface: Ref) -> Result<Peer<Target>, Thrown> {
    let raw = env.field::<i64>(surface, "mNativeObject")?;
    Peer::from_raw(env, raw).ok_or_else(|| env.throw_state(NO_WINDOW))
}

/// Gives a `SurfaceControl` object a layer, as the window service does for a new window.
pub(crate) fn assign(env: &Env, control: Ref, layer: &Arc<Layer>, by: &str) -> Result<(), Thrown> {
    let peer = Peer::new(env, Control(layer.clone()));
    let by = env.new_string(by)?;
    env.call(control, "assignNativeObject", "(JLjava/lang/String;)V", (peer.raw(), by))
}

pub(crate) fn new_target(env: &Env, layer: &Arc<Layer>) -> Peer<Target> {
    let holders = Arc::new(AtomicUsize::new(1));
    let target =
        Target { layer: layer.clone(), session: session(env), screen: screen::of(env.vm()), holders };
    Peer::new(env, target)
}

fn release(_: &Env, target: Peer<Target>) {
    if target.holders.fetch_sub(1, Ordering::AcqRel) == 1 {
        target.free();
    }
}

fn create(env: &Env, words: &[u32]) -> u64 {
    let mut words = Words::new(words);
    let _session = words.object();
    let _name = words.object();
    let (width, height, _format, flags) = (words.int(), words.int(), words.int(), words.int());
    let parent = words.long();
    let layer = Layer::new(env.vm(), width, height);
    layer.state.lock().visible = flags & FLAG_HIDDEN == 0;
    *layer.parent.lock() = Peer::<Control>::from_raw(env, parent).map(|p| p.0.clone());
    Peer::new(env, Control(layer)).raw() as u64
}

fn read_control(env: &Env, parcel: Ref) -> Result<i64, Thrown> {
    let raw = parcel::of_object(env, parcel)?.read_i64();
    let copy = Peer::<Control>::from_raw(env, raw).map(|c| Peer::new(env, Control(c.0.clone())).raw());
    Ok(copy.unwrap_or(0))
}

/// Parcels stay in the process, so the number of the native object is enough. The object must live until it is read.
fn write_control(env: &Env, control: Peer<Control>, parcel: Ref) -> Result<(), Thrown> {
    let kept = Peer::new(env, Control(control.0.clone()));
    parcel::of_object(env, parcel)?.write_i64(kept.raw());
    Ok(())
}

impl NewPicture {
    fn show(self, env: &Env) -> Result<(), Thrown> {
        const FENCE: &str = "android/hardware/SyncFence";
        match self.pixels {
            Some(pixels) => {
                {
                    // A control without a size of its own has that of its buffer.
                    let mut state = self.layer.state.lock();
                    if state.width <= 0 || state.height <= 0 {
                        (state.width, state.height) = (pixels.width() as i32, pixels.height() as i32);
                    }
                }
                let picture = picture_of(env, &pixels)?;
                if let Some(target) = Target::new(env.vm(), &self.layer) {
                    target.present(picture);
                }
            }
            None => {
                self.layer.clear();
                screen::of(env.vm()).show(&session(env));
            }
        }
        let Some(released) = self.released else { return Ok(()) };
        // The screen has a copy of the pixels, so the buffer is free at once.
        let fence: Ref = env.call_static(FENCE, "createEmpty", "()Landroid/hardware/SyncFence;", ())?;
        env.call(released.get(env), "accept", "(Ljava/lang/Object;)V", (fence,))
    }
}

impl Transaction {
    fn change(&self, control: &Control, change: impl FnOnce(&mut LayerState) + Send + Sync + 'static) {
        let layer = control.0.clone();
        self.changes.lock().push(Box::new(move || {
            let mut state = layer.state.lock();
            let before = state.clone();
            change(&mut state);
            *state != before
        }));
    }

    fn order(&self, control: &Control, beside: Option<Weak<Layer>>, z: i32) {
        let layer = control.0.clone();
        self.changes.lock().push(Box::new(move || {
            let old = std::mem::replace(&mut layer.state.lock().z, z);
            let before = std::mem::replace(&mut *layer.beside.lock(), beside.clone());
            let id = |beside: Option<Weak<Layer>>| beside.map(|layer| layer.as_ptr());
            old != z || id(before) != id(beside)
        }));
    }

    /// Makes all changes. True if one of them can be seen.
    fn change_all(&self) -> bool {
        let changes = std::mem::take(&mut *self.changes.lock());
        changes.into_iter().fold(false, |seen, change| change() | seen)
    }

    fn apply(&self, env: &Env) -> Result<(), Thrown> {
        let is_seen = self.change_all();
        let pictures = std::mem::take(&mut *self.pictures.lock());
        pictures.into_iter().try_for_each(|picture| picture.show(env))?;
        if is_seen && let Some(session) = session::of(env.vm()) {
            // No new picture has to follow a surface that moves, appears or goes away.
            env.blocking(|| screen::of(env.vm()).show(&session));
        }
        let listeners = std::mem::take(&mut *self.listeners.lock());
        listeners.iter().try_for_each(|l| env.call(l.get(env), "onTransactionCommitted", "()V", ()))
    }

    fn take_from(&self, other: &Self) {
        let changes = std::mem::take(&mut *other.changes.lock());
        self.changes.lock().extend(changes);
        let pictures = std::mem::take(&mut *other.pictures.lock());
        self.pictures.lock().extend(pictures);
        let listeners = std::mem::take(&mut *other.listeners.lock());
        self.listeners.lock().extend(listeners);
    }
}

fn write_transaction(env: &Env, from: Peer<Transaction>, parcel: Ref) -> Result<(), Thrown> {
    let kept = Peer::new(env, Transaction::default());
    kept.take_from(&from);
    parcel::of_object(env, parcel)?.write_i64(kept.raw());
    Ok(())
}

type T = Peer<Transaction>;
type C = Peer<Control>;

fn register_control(reg: &mut Registry) {
    const CLASS: &str = "android/view/SurfaceControl";
    reg.class(CLASS).raw(
        "nativeCreate",
        "(Landroid/view/SurfaceSession;Ljava/lang/String;IIIIJLandroid/os/Parcel;)J",
        NativeCode::raw(|env, _, words| Ok(create(env, words))),
    );
    reg.class(CLASS)
        .method("nativeGetNativeSurfaceControlFinalizer", "()J", |env: &Env| Peer::<Control>::finalizer(env))
        .method("nativeCopyFromSurfaceControl", "(J)J", |env: &Env, c: C| {
            Peer::new(env, Control(c.0.clone()))
        })
        .method("nativeMirrorSurface", "(J)J", |env: &Env, c: C| Peer::new(env, Control(c.0.clone())))
        .method("nativeReadFromParcel", "(Landroid/os/Parcel;)J", read_control)
        .method("nativeWriteToParcel", "(JLandroid/os/Parcel;)V", write_control)
        .method("nativeDisconnect", "(J)V", |_: &Env, _: C| {})
        .method("nativeGetHandle", "(J)J", |_: &Env, c: C| Arc::as_ptr(&c.0) as i64)
        .method("nativeGetLayerId", "(J)I", |_: &Env, c: C| c.0.id)
        .method("nativeGetTransformHint", "(J)I", |_: &Env, _: C| 0)
        .method("nativeUpdateDefaultBufferSize", "(JII)V", |_: &Env, c: C, width: i32, height: i32| {
            let mut state = c.0.state.lock();
            (state.width, state.height) = (width, height);
        })
        .method("nativeCreateTransaction", "()J", |env: &Env| Peer::new(env, Transaction::default()))
        .method("nativeGetNativeTransactionFinalizer", "()J", |env: &Env| Peer::<Transaction>::finalizer(env))
        .method("nativeApplyTransaction", "(JZ)V", |env: &Env, t: T, _: bool| t.apply(env))
        .method("nativeClearTransaction", "(J)V", |_: &Env, t: T| {
            t.changes.lock().clear();
            t.pictures.lock().clear();
            t.listeners.lock().clear();
        })
        .method("nativeMergeTransaction", "(JJ)V", |_: &Env, t: T, other: T| t.take_from(&other))
        .method("nativeWriteTransactionToParcel", "(JLandroid/os/Parcel;)V", write_transaction)
        .method("nativeReadTransactionFromParcel", "(Landroid/os/Parcel;)J", |env: &Env, parcel: Ref| {
            Ok::<i64, Thrown>(parcel::of_object(env, parcel)?.read_i64())
        })
        .method(
            "nativeAddTransactionCommittedListener",
            "(JLandroid/view/SurfaceControl$TransactionCommittedListener;)V",
            |env: &Env, t: T, listener: Ref| t.listeners.lock().push(env.global(listener)),
        )
        .method("nativeGetTransactionId", "(J)J", |_: &Env, t: T| t.raw())
        .method("nativeSetLayer", "(JJI)V", |_: &Env, t: T, c: C, z: i32| t.order(&c, None, z))
        .method("nativeSetRelativeLayer", "(JJJI)V", |_: &Env, t: T, c: C, beside: C, z: i32| {
            t.order(&c, Some(Arc::downgrade(&beside.0)), z);
        })
        .method("nativeSetPosition", "(JJFF)V", |_: &Env, t: T, c: C, x: f32, y: f32| {
            t.change(&c, move |s| (s.x, s.y) = (x, y));
        })
        .method("nativeSetScale", "(JJFF)V", |_: &Env, t: T, c: C, x: f32, y: f32| {
            t.change(&c, move |s| s.scale = (x, y));
        })
        // The screen turns nothing, so only the numbers for the size count.
        .method("nativeSetMatrix", "(JJFFFF)V", |_: &Env, t: T, c: C, x: f32, _: f32, _: f32, y: f32| {
            t.change(&c, move |s| s.scale = (x, y));
        })
        .method("nativeSetAlpha", "(JJF)V", |_: &Env, t: T, c: C, alpha: f32| {
            t.change(&c, move |s| s.alpha = alpha);
        })
        .method("nativeSetFlags", "(JJII)V", |_: &Env, t: T, c: C, flags: i32, mask: i32| {
            t.change(&c, move |s| {
                if mask & FLAG_HIDDEN != 0 {
                    s.visible = flags & FLAG_HIDDEN == 0;
                }
            });
        })
        .method(
            "nativeSetWindowCrop",
            "(JJIIII)V",
            |_: &Env, t: T, c: C, l: i32, top: i32, r: i32, b: i32| {
                t.change(&c, move |s| {
                    if r > l && b > top {
                        (s.width, s.height) = (r - l, b - top);
                    }
                });
            },
        )
        .method("nativeReparent", "(JJJ)V", |_: &Env, t: T, c: C, parent: Option<C>| {
            let (layer, parent) = (c.0.clone(), parent.map(|p| p.0.clone()));
            t.changes.lock().push(Box::new(move || {
                let id = |parent: Option<Arc<Layer>>| parent.map(|layer| Arc::as_ptr(&layer));
                id(std::mem::replace(&mut *layer.parent.lock(), parent.clone())) != id(parent)
            }));
        })
        .method(
            "nativeSetBuffer",
            "(JJLandroid/hardware/HardwareBuffer;JLjava/util/function/Consumer;)V",
            |env: &Env, t: T, c: C, buffer: Ref, _fence: i64, released: Ref| {
                let pixels = buffer.non_null().map(|b| buffer_of(env, b)).transpose()?;
                let released = released.non_null().map(|r| env.global(r));
                let pixels = pixels.map(|b| b.bitmap.clone());
                t.pictures.lock().push(NewPicture { layer: c.0.clone(), pixels, released });
                Ok::<(), Thrown>(())
            },
        )
        .method("nativeUnsetBuffer", "(JJ)V", |_: &Env, t: T, c: C| {
            t.pictures.lock().push(NewPicture { layer: c.0.clone(), pixels: None, released: None });
        });
    // Effects of a compositor that the screen of a session does not have, and tools for tests of the platform.
    nothing(
        reg,
        CLASS,
        &[
            ("nativeSetGeometry", "(JJLandroid/graphics/Rect;Landroid/graphics/Rect;J)V"),
            ("nativeSetCornerRadius", "(JJF)V"),
            ("nativeSetBackgroundBlurRadius", "(JJI)V"),
            ("nativeSetBlurRegions", "(JJ[[FI)V"),
            ("nativeSetShadowRadius", "(JJF)V"),
            ("nativeSetStretchEffect", "(JJFFFFFFFFFF)V"),
            ("nativeSetTransparentRegionHint", "(JJLandroid/graphics/Region;)V"),
            ("nativeSetTrustedOverlay", "(JJZ)V"),
            ("nativeSetMetadata", "(JJILandroid/os/Parcel;)V"),
            ("nativeSetFrameRate", "(JJFII)V"),
            ("nativeSetDefaultFrameRateCompatibility", "(JJI)V"),
            ("nativeSetFrameRateSelectionPriority", "(JJI)V"),
            ("nativeSetFrameTimelineVsync", "(JJ)V"),
            ("nativeSetInputWindowInfo", "(JJLandroid/view/InputWindowHandle;)V"),
            ("nativeSetFocusedWindow", "(JLandroid/os/IBinder;Ljava/lang/String;I)V"),
            ("nativeSetColor", "(JJ[F)V"),
            ("nativeSetColorSpaceAgnostic", "(JJZ)V"),
            ("nativeSetDataSpace", "(JJI)V"),
            ("nativeSetDimmingEnabled", "(JJZ)V"),
            ("nativeSetDropInputMode", "(JJI)V"),
            ("nativeSetExtendedRangeBrightness", "(JJFF)V"),
            ("nativeSetCachingHint", "(JJI)V"),
            ("nativeSetBufferTransform", "(JJI)V"),
            ("nativeSetDamageRegion", "(JJLandroid/graphics/Region;)V"),
            ("nativeSetDestinationFrame", "(JJIIII)V"),
            ("nativeSetFixedTransformHint", "(JJI)V"),
            ("nativeSetLayerStack", "(JJI)V"),
            ("nativeSetAnimationTransaction", "(J)V"),
            ("nativeSetEarlyWakeupStart", "(J)V"),
            ("nativeSetEarlyWakeupEnd", "(J)V"),
            ("nativeRemoveCurrentInputFocus", "(JI)V"),
            ("nativeAddJankDataListener", "(JJ)V"),
            ("nativeRemoveJankDataListener", "(J)V"),
            ("nativeSurfaceFlushJankData", "(J)V"),
            ("nativeSetTransformHint", "(JI)V"),
            ("nativeSanitize", "(JII)V"),
            ("nativeSetColorTransform", "(JJ[F[F)V"),
            ("nativeAddWindowInfosReportedListener", "(JLjava/lang/Runnable;)V"),
            ("nativeGetOverlaySupport", "()Landroid/hardware/OverlayProperties;"),
            ("nativeGetGPUContextPriority", "()I"),
            ("nativeGetProtectedContentSupport", "()Z"),
        ],
    );
}

pub(super) fn register(reg: &mut Registry) {
    type S = Peer<Target>;
    register_control(reg);
    reg.class("android/view/SurfaceSession")
        .method("nativeCreate", "()J", |env: &Env| Peer::new(env, ()))
        .method("nativeDestroy", "(J)V", |_: &Env, session: Peer<()>| session.free());
    reg.class("android/view/Surface")
        .method("nativeCreateFromSurfaceControl", "(J)J", |env: &Env, c: C| new_target(env, &c.0))
        .method("nativeGetFromSurfaceControl", "(JJ)J", |env: &Env, old: i64, c: C| {
            let same = Peer::<Target>::from_raw(env, old).is_some_and(|t| Arc::ptr_eq(&t.layer, &c.0));
            if same { old } else { new_target(env, &c.0).raw() }
        })
        .method("nativeGetFromBlastBufferQueue", "(JJ)J", |env: &Env, old: i64, queue: Peer<Queue>| {
            let layer = queue.layer.lock().clone();
            let Some(layer) = layer else { return 0 };
            let same = Peer::<Target>::from_raw(env, old).is_some_and(|t| Arc::ptr_eq(&t.layer, &layer));
            if same { old } else { new_target(env, &layer).raw() }
        })
        .method("nativeRelease", "(J)V", release)
        // The object lives until `nativeRelease`, which follows at once.
        .method("nativeDestroy", "(J)V", |_: &Env, _: S| {})
        .method("nativeIsValid", "(J)Z", |_: &Env, _: S| true)
        .method("nativeIsConsumerRunningBehind", "(J)Z", |_: &Env, _: S| false)
        .method("nativeGetWidth", "(J)I", |_: &Env, target: S| target.size().0)
        .method("nativeGetHeight", "(J)I", |_: &Env, target: S| target.size().1)
        .method("nativeGetNextFrameNumber", "(J)J", |_: &Env, target: S| {
            target.layer.state.lock().frames as i64 + 1
        })
        .method("nativeAllocateBuffers", "(J)V", |_: &Env, _: S| {})
        .method("nativeSetScalingMode", "(JI)I", |_: &Env, _: S, _: i32| 0)
        .method("nativeForceScopedDisconnect", "(J)I", |_: &Env, _: S| 0)
        .method("nativeSetSharedBufferModeEnabled", "(JZ)I", |_: &Env, _: S, _: bool| 0)
        .method("nativeSetAutoRefreshEnabled", "(JZ)I", |_: &Env, _: S, _: bool| 0)
        .method("nativeSetFrameRate", "(JFII)I", |_: &Env, _: S, _: f32, _: i32, _: i32| 0)
        .method("nativeReadFromParcel", "(JLandroid/os/Parcel;)J", |env: &Env, _: i64, parcel: Ref| {
            let raw = parcel::of_object(env, parcel)?.read_i64();
            let copy = Peer::<Target>::from_raw(env, raw).map_or(0, |t| new_target(env, &t.layer).raw());
            Ok::<i64, Thrown>(copy)
        })
        .method("nativeWriteToParcel", "(JLandroid/os/Parcel;)V", |env: &Env, target: S, parcel: Ref| {
            let kept = new_target(env, &target.layer);
            parcel::of_object(env, parcel)?.write_i64(kept.raw());
            Ok::<(), Thrown>(())
        });
    register_queue(reg);
}

fn register_queue(reg: &mut Registry) {
    type Q = Peer<Queue>;
    const CLASS: &str = "android/graphics/BLASTBufferQueue";
    reg.class(CLASS)
        .method("nativeCreate", "(Ljava/lang/String;Z)J", |env: &Env, _: Option<String>, _: bool| {
            Peer::new(env, Queue::default())
        })
        .method("nativeDestroy", "(J)V", |_: &Env, queue: Q| queue.free())
        .method(
            "nativeUpdate",
            "(JJJJI)V",
            |_: &Env, queue: Q, control: C, width: i64, height: i64, _: i32| {
                {
                    let mut state = control.0.state.lock();
                    (state.width, state.height) = (width as i32, height as i32);
                }
                *queue.layer.lock() = Some(control.0.clone());
            },
        )
        .method("nativeGetSurface", "(JZ)Landroid/view/Surface;", |env: &Env, queue: Q, _: bool| {
            let layer = queue.layer.lock().clone();
            let layer = layer.ok_or_else(|| env.throw_state(NO_WINDOW))?;
            let raw = new_target(env, &layer).raw();
            env.new_object("android/view/Surface", "(J)V", (raw,))
        })
        .method("nativeGetLastAcquiredFrameNum", "(J)J", |_: &Env, queue: Q| {
            queue.layer.lock().as_ref().map_or(0, |l| l.state.lock().frames as i64)
        })
        .method("nativeIsSameSurfaceControl", "(JJ)Z", |_: &Env, queue: Q, control: C| {
            queue.layer.lock().as_ref().is_some_and(|l| Arc::ptr_eq(l, &control.0))
        })
        // A picture is shown at once, so a transaction never has to wait for one.
        .method(
            "nativeSyncNextTransaction",
            "(JLjava/util/function/Consumer;Z)Z",
            |_: &Env, _: Q, _: Ref, _: bool| false,
        )
        .method("nativeMergeWithNextTransaction", "(JJJ)V", |env: &Env, _: Q, t: T, _: i64| t.apply(env))
        .method(
            "nativeGatherPendingTransactions",
            "(JJ)Landroid/view/SurfaceControl$Transaction;",
            |env: &Env, _: Q, _: i64| env.new_object("android/view/SurfaceControl$Transaction", "()V", ()),
        );
    nothing(
        reg,
        CLASS,
        &[
            ("nativeStopContinuousSyncTransaction", "(J)V"),
            ("nativeClearSyncTransaction", "(J)V"),
            ("nativeApplyPendingTransactions", "(JJ)V"),
            (
                "nativeSetTransactionHangCallback",
                "(JLandroid/graphics/BLASTBufferQueue$TransactionHangCallback;)V",
            ),
        ],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_transaction_knows_what_can_be_seen() {
        let control = Control(Layer::sample(1, 0, None, None));
        let other = Layer::sample(2, 0, None, None);
        let transaction = Transaction::default();
        transaction.change(&control, |s| s.visible = true);
        transaction.order(&control, None, 0);
        assert!(!transaction.change_all(), "all of it was so before");
        transaction.change(&control, |s| s.visible = false);
        transaction.change(&control, |s| s.alpha = 1.0);
        assert!(transaction.change_all());
        assert!(control.0.place().is_none());
        transaction.order(&control, Some(Arc::downgrade(&other)), 0);
        assert!(transaction.change_all());
        assert!(!transaction.change_all(), "each change is made once");
    }
}
