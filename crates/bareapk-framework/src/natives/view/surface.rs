//! `SurfaceControl`, `Surface` and `BLASTBufferQueue`: where the app draws.
//!
//! A [`Layer`] is a rectangle on the screen with its last picture. A `SurfaceControl` names one, a `Surface` draws into
//! one, and a [transaction](super::transaction) changes several at a time.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicI32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use bareapk_gfx::bitmap::Bitmap;
use bareapk_gfx::geom::IRect;
use bareapk_os::Os;
use bareapk_vm::{Env, NativeCode, Peer, Ref, Registry, Thrown, Vm};
use parking_lot::Mutex;

use super::super::os::parcel;
use super::beat::Line;
use super::clock;
use super::scale::{Rows, scale};
use super::transaction::{
    Changes, Done, Transaction, Waiting, apply_waiting, gather, merge_with_picture, move_waiting,
};
use crate::raw::{Words, nothing};
use crate::screen::{self, Content, Frame as Drawn, Picture, Screen};
use crate::session::{self, Session, session};
use crate::sheet::{self, Sheet};

pub(super) const FLAG_HIDDEN: i32 = 1;
pub(super) const FLAG_SECURE: i32 = 0x80;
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
    /// The app wants no pictures of it.
    pub is_secure: bool,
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
    /// The time of the picture in nanoseconds: what its producer says, or when it came.
    time: Mutex<i64>,
    /// The pictures with their times that somebody takes one after the other. None when the newest one is enough.
    queued: Mutex<Option<VecDeque<(Content, i64)>>>,
    /// Counts the pictures that the layer had.
    changes: AtomicU64,
    /// The bitmap that `lockCanvas` gives to the app. It keeps what was drawn before.
    pub by_hand: Mutex<Option<Bitmap>>,
    /// The pictures of a producer that draws by itself.
    line: Mutex<Line>,
    /// Runs after each new picture, for a `SurfaceTexture`.
    pub listener: Mutex<Option<Listener>>,
    /// Gets all pictures in the place of the screen, for an `ImageReader`.
    pub taker: Mutex<Option<Taker>>,
    /// The number of the format that the reader of the pictures wants. The screen takes `RGBA_8888`.
    pub format: AtomicI32,
    /// What a camera writes into the file of the picture that comes next.
    pub note: Mutex<Option<crate::camera::exif::Note>>,
    pub waiting: Mutex<Waiting>,
}

/// A picture on its way to a surface, with the time that the app gave it in nanoseconds.
pub(crate) enum Frame {
    Pixels(Arc<Picture>, Option<i64>),
    /// Just as a decoder has made it.
    Decoded(bareapk_media::codec::Picture, Option<i64>),
}

impl Frame {
    /// In nanoseconds, if it was given one.
    pub fn time(&self) -> Option<i64> {
        match self {
            Frame::Pixels(_, time) | Frame::Decoded(_, time) => *time,
        }
    }
}

pub(crate) type Taker = Arc<dyn Fn(Frame) + Send + Sync>;

/// The Rust side of a `SurfaceControl`.
pub(crate) struct Control(pub Arc<Layer>);

/// The layer behind a `SurfaceControl`.
pub(crate) fn layer_of(env: &Env, control: Ref) -> Result<Arc<Layer>, Thrown> {
    let raw = env.field::<i64>(control, "mNativeObject")?;
    let control = Peer::<Control>::from_raw(env, raw);
    let text = "Invalid SurfaceControl, mNativeObject is null. Have you called release() already?";
    control.map(|c| c.0.clone()).ok_or_else(|| env.throw_state(text))
}

/// The number of the layer behind a `SurfaceControl`, which is the same in all processes. None for one without a layer.
pub(crate) fn number_of(env: &Env, control: Ref) -> Result<Option<i32>, Thrown> {
    let raw = env.field::<i64>(control, "mNativeObject")?;
    Ok(Peer::<Control>::from_raw(env, raw).map(|control| control.0.id))
}

/// The Rust side of a `Surface`. Drawing code gives its pictures to [`Target::present`].
#[derive(Clone)]
pub(crate) struct Target {
    pub layer: Arc<Layer>,
    session: Arc<Session>,
    pub(crate) screen: Arc<Screen>,
    /// How many `nativeRelease` calls are still to come. A locked canvas counts too.
    holders: Arc<AtomicUsize>,
    /// What its producer says about the time of the next pictures, in nanoseconds.
    time: Option<i64>,
    /// How many of its pictures can wait for somebody who takes them one after the other.
    waiting: usize,
}

/// The pictures of somebody who draws that can wait. More would only be late.
const DRAWN: usize = 2;

/// The Rust side of a `BLASTBufferQueue`.
#[derive(Default)]
struct Queue {
    layer: Mutex<Option<Arc<Layer>>>,
}

impl Layer {
    pub fn new(vm: &Vm, width: i32, height: i32) -> Arc<Self> {
        let screen = screen::of(vm);
        let layer = Arc::new(Self::alone(screen.next_number(), width, height));
        screen.add_layer(&layer);
        layer
    }

    /// A layer that no screen knows.
    fn alone(id: i32, width: i32, height: i32) -> Self {
        let (x, y, z, alpha, scale) = (0.0, 0.0, 0, 1.0, (1.0, 1.0));
        let (visible, is_secure, frames) = (true, false, 0);
        let state = LayerState { width, height, x, y, z, alpha, visible, frames, scale, is_secure };
        Self {
            id,
            state: Mutex::new(state),
            parent: Mutex::default(),
            beside: Mutex::default(),
            content: Mutex::default(),
            time: Mutex::default(),
            queued: Mutex::default(),
            changes: AtomicU64::new(0),
            by_hand: Mutex::default(),
            line: Mutex::default(),
            listener: Mutex::default(),
            taker: Mutex::default(),
            format: AtomicI32::new(1),
            note: Mutex::default(),
            waiting: Mutex::default(),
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

    pub fn number(&self) -> i32 {
        self.id
    }

    /// If the app wants no pictures of this layer or of one that it belongs to.
    pub fn is_secure(&self) -> bool {
        let parent = self.parent.lock().clone();
        self.state.lock().is_secure || parent.is_some_and(|parent| parent.is_secure())
    }

    /// The last picture that was drawn into the layer.
    pub fn picture(&self) -> Option<Arc<Sheet>> {
        self.content().map(|c| c.picture())
    }

    /// The same as [`picture`](Self::picture), without a copy from the graphics card.
    pub fn content(&self) -> Option<Content> {
        self.content.lock().clone()
    }

    /// Gives the layer a new picture.
    pub fn keep(&self, content: Content) {
        *self.content.lock() = Some(content);
        self.changes.fetch_add(1, Ordering::Release);
    }

    /// The same for a picture with a time in nanoseconds. At most `waiting` pictures wait for whoever takes each of them.
    fn keep_from(&self, content: Content, time: i64, waiting: usize) {
        if let Some(queued) = self.queued.lock().as_mut() {
            while queued.len() >= waiting {
                queued.pop_front();
            }
            queued.push_back((content.clone(), time));
        }
        let mut own = self.content.lock();
        (*own, *self.time.lock()) = (Some(content), time);
        self.changes.fetch_add(1, Ordering::Release);
    }

    /// Whether somebody takes each picture from now on, and not only the newest one.
    pub fn set_queue(&self, on: bool) {
        *self.queued.lock() = on.then(VecDeque::new);
    }

    /// The oldest picture that waits, with its time.
    pub fn next_queued(&self) -> Option<(Content, i64)> {
        self.queued.lock().as_mut()?.pop_front()
    }

    /// The last picture with its time.
    pub fn dated(&self) -> Option<(Content, i64)> {
        let own = self.content.lock();
        own.clone().map(|content| (content, *self.time.lock()))
    }

    /// Tells this picture of this layer from all others.
    pub fn mark(&self) -> (i32, u64) {
        (self.id, self.changes.load(Ordering::Acquire))
    }

    /// Says how the layer lies to another one, or to its parent. False when that is not new.
    pub fn order(&self, beside: Option<Weak<Layer>>, z: i32) -> bool {
        let id = |beside: &Option<Weak<Layer>>| beside.as_ref().map(Weak::as_ptr);
        let old = std::mem::replace(&mut self.state.lock().z, z);
        let mut own = self.beside.lock();
        let is_new = old != z || id(&own) != id(&beside);
        *own = beside;
        is_new
    }

    /// False when the layer belongs to this one already.
    pub fn set_parent(&self, parent: Option<Arc<Layer>>) -> bool {
        let mut own = self.parent.lock();
        let is_new = own.as_ref().map(Arc::as_ptr) != parent.as_ref().map(Arc::as_ptr);
        let old = std::mem::replace(&mut *own, parent);
        // The last holder of a layer gives up its parent, too.
        drop((own, old));
        is_new
    }

    /// Forgets the picture, as a window does when it is hidden.
    pub fn clear(&self) {
        *self.content.lock() = None;
        if let Some(queued) = self.queued.lock().as_mut() {
            queued.clear();
        }
    }
}

impl Target {
    /// Shows a picture of a producer that draws by itself, after the one before it. `waits` is false for a producer that wants to
    /// see each picture at once.
    pub fn in_line(&self, os: &Os, waits: bool, show: impl FnOnce()) {
        let now = os.monotonic_nanos();
        if waits && !self.is_off_screen() {
            let left = self.layer.line.lock().before(clock::grid(&self.session, now), now);
            sleep(left);
        }
        show();
        self.queue_buffer(os);
    }

    /// Notes that the host has a new picture of a producer that draws by itself.
    pub fn queue_buffer(&self, os: &Os) {
        let now = os.monotonic_nanos();
        let grid = clock::grid(&self.session, now);
        self.layer.line.lock().add(grid, now, self.interval());
    }

    /// Waits until a producer that draws by itself gets the next buffer.
    pub fn wait_for_buffer(&self, os: &Os) {
        let left = self.layer.line.lock().after(os.monotonic_nanos());
        sleep(left);
    }

    /// Nanoseconds between two beats of a screen that does not say them.
    pub(crate) fn interval(&self) -> i64 {
        const SECOND: f64 = 1e9;
        (SECOND / f64::from(self.session.device.rate().clamp(1.0, 1000.0))) as i64
    }

    /// A way to draw into a layer. `None` when the session has ended.
    pub fn new(vm: &Vm, layer: &Arc<Layer>) -> Option<Target> {
        let holders = Arc::new(AtomicUsize::new(1));
        let (layer, session, screen) = (layer.clone(), session::of(vm)?, screen::of(vm));
        Some(Target { layer, session, screen, holders, time: None, waiting: DRAWN })
    }

    /// The same surface for a picture with a time in nanoseconds.
    pub fn at(&self, time: Option<i64>) -> Target {
        Target { time, ..self.clone() }
    }

    /// The same surface for a decoder. It can be some pictures ahead of whoever takes them.
    pub fn for_film(self) -> Target {
        /// More than the outputs of a codec.
        const DECODED: usize = 16;
        Target { waiting: DECODED, ..self }
    }

    /// Whoever takes the pictures of this surface in the place of the screen.
    pub fn taker(&self) -> Option<Taker> {
        self.layer.taker.lock().clone()
    }

    /// Whether somebody else than the screen gets the pictures.
    pub fn is_off_screen(&self) -> bool {
        self.layer.taker.lock().is_some() || self.layer.listener.lock().is_some()
    }

    /// Whether a person sees the app in a window, and at least half of that is this surface.
    pub fn fills_window(&self) -> bool {
        if !self.session.options.window || self.is_off_screen() {
            return false;
        }
        let area = |(width, height): (i32, i32)| i64::from(width.max(0)) * i64::from(height.max(0));
        2 * area(self.size()) >= area(self.session.device.state().size())
    }

    /// Shows a finished picture. The screen keeps it until the next one comes.
    pub fn present(&self, picture: Picture) {
        let all = IRect::new(0, 0, picture.width as i32, picture.height as i32);
        if let Some(taker) = self.taker() {
            self.count();
            return taker(Frame::Pixels(Arc::new(picture), self.time));
        }
        self.present_part(sheet::finished(picture), all);
    }

    /// The same for a picture that somebody else has too.
    pub fn present_shared(&self, picture: Arc<Picture>) {
        match self.taker() {
            Some(taker) => {
                self.count();
                taker(Frame::Pixels(picture, self.time));
            }
            None => self.present_rows(picture),
        }
    }

    /// Shows a picture that `fill` writes, in the memory of the last one where that is possible.
    pub fn present_filled(&self, width: u32, height: u32, fill: impl FnOnce(&mut [u8])) {
        let sheet = self.own_sheet(width, height).unwrap_or_else(|| Arc::new(Sheet::new(width, height)));
        sheet.forget();
        sheet.fill(fill);
        self.present_part(sheet, IRect::new(0, 0, width as i32, height as i32));
    }

    /// The sheet of the last picture, when nobody else has it.
    fn own_sheet(&self, width: u32, height: u32) -> Option<Arc<Sheet>> {
        let last = self.layer.content()?.in_memory()?;
        // The layer has one of the two. A renderer that keeps its sheet draws only changes into it.
        ((last.width, last.height) == (width, height) && Arc::strong_count(&last) <= 2).then_some(last)
    }

    pub(crate) fn count(&self) {
        self.layer.state.lock().frames += 1;
        if let Some(quiet) = self.session.quiet.get() {
            quiet.frame();
        }
    }

    /// Shows a picture that differs from the one before only in one part.
    pub fn present_part(&self, picture: Arc<Sheet>, part: IRect) {
        self.count();
        if let Some(taker) = self.taker() {
            // It can keep several pictures, and the next frame is drawn into the same sheet.
            return taker(Frame::Pixels(Arc::new(picture.copy()), self.time));
        }
        self.show(Content::Memory(picture.clone()), Some((&picture, part)));
    }

    /// Shows a picture that `draw` makes in the memory of the last one. When other layers change with it, nobody sees the screen
    /// before both are done.
    pub fn present_in_place(&self, part: IRect, draw: impl FnOnce() -> Arc<Sheet>) {
        let is_alone = !self.layer.waiting.lock().needs(self.next_number());
        if is_alone || self.taker().is_some() || self.layer.listener.lock().is_some() {
            return self.present_part(draw(), part);
        }
        self.count();
        let done = self.screen.together(|| {
            let content = Content::Memory(draw());
            self.place(content)
        });
        self.screen.show(&self.session);
        if let Some((_, done)) = done {
            done.tell();
        }
    }

    /// Gives the layer its picture and does what waits for it.
    fn place(&self, content: Content) -> Option<(bool, Done)> {
        let time = self.time.unwrap_or_else(|| self.session.os.monotonic_nanos());
        self.layer.keep_from(content, time, self.waiting);
        let number = self.layer.state.lock().frames;
        self.layer.waiting.lock().take(number).map(Changes::place)
    }

    /// Shows a picture that OpenGL has drawn. The screen scales it when it has another size than the surface.
    pub fn present_drawn(&self, frame: Drawn) {
        self.count();
        let content = Content::of_frame(frame);
        if let Some(taker) = self.taker() {
            return taker(Frame::Pixels(Arc::new(content.picture().copy()), self.time));
        }
        self.show(content, None);
    }

    /// Gives the layer a new picture, together with the transactions that wait for it.
    fn show(&self, content: Content, change: Option<(&Arc<Sheet>, IRect)>) {
        let done = self.screen.together(|| self.place(content));
        let listener = self.layer.listener.lock().clone();
        match (listener, change, &done) {
            // The picture is not on the screen by itself.
            (Some(listener), ..) => listener(),
            (None, Some((picture, part)), None) => self.screen.show_part(&self.session, picture, part),
            _ => self.screen.show(&self.session),
        }
        if let Some((_, done)) = done {
            done.tell();
        }
    }

    /// The number that the next picture gets.
    pub fn next_number(&self) -> u64 {
        self.layer.state.lock().frames + 1
    }

    pub fn hold(&self) {
        self.holders.fetch_add(1, Ordering::Relaxed);
    }

    /// The size for a picture that is scaled. A texture to which nobody gave a size takes each picture as it is.
    fn size_for(&self, width: u32, height: u32) -> (i32, i32) {
        match self.size() {
            (..=1, ..=1) => (width as i32, height as i32),
            size => size,
        }
    }

    /// Shows a picture of any size on the whole surface.
    pub fn present_scaled(&self, picture: Picture) {
        if (picture.width as i32, picture.height as i32) == self.size_for(picture.width, picture.height) {
            self.present(picture);
        } else {
            self.present_rows(picture);
        }
    }

    /// The same for any kind of picture. Its colors and its size are made only when somebody looks.
    pub fn present_rows(&self, picture: impl Rows + Send + 'static) {
        let (width, height) = picture.size();
        let (width, height) = self.size_for(width, height);
        let (width, height) = (width.max(1) as u32, height.max(1) as u32);
        let sheet = self.own_sheet(width, height);
        let sheet = sheet.unwrap_or_else(|| Arc::new(Sheet::without_memory(width, height)));
        sheet.later(Box::new(move |to| scale(&picture, width, height, to)));
        self.present_part(sheet, IRect::new(0, 0, width as i32, height as i32));
    }

    pub fn size(&self) -> (i32, i32) {
        let state = self.layer.state.lock();
        (state.width, state.height)
    }
}

fn sleep(nanos: i64) {
    if nanos > 0 {
        std::thread::sleep(Duration::from_nanos(nanos as u64));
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

impl Target {
    /// A new layer inside of this one, on the same screen.
    #[cfg(feature = "code")]
    pub(super) fn child(&self) -> Self {
        let layer = Arc::new(Layer::alone(self.screen.next_number(), 0, 0));
        *layer.parent.lock() = Some(self.layer.clone());
        self.screen.add_layer(&layer);
        Self { layer, ..self.again() }
    }

    /// The same with the transactions of its screen.
    #[cfg(feature = "code")]
    pub(crate) fn apply(&self, changes: Changes) {
        changes.apply(&self.screen, &self.session);
    }

    /// Another surface for the same layer, which nobody else holds.
    fn again(&self) -> Self {
        Self { holders: Arc::new(AtomicUsize::new(1)), ..self.clone() }
    }
}

pub(crate) fn new_target(env: &Env, layer: &Arc<Layer>) -> Peer<Target> {
    let holders = Arc::new(AtomicUsize::new(1));
    let target = Target {
        layer: layer.clone(),
        session: session(env),
        screen: screen::of(env.vm()),
        holders,
        time: None,
        waiting: DRAWN,
    };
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
    {
        let mut state = layer.state.lock();
        (state.visible, state.is_secure) = (flags & FLAG_HIDDEN == 0, flags & FLAG_SECURE != 0);
    }
    *layer.parent.lock() = Peer::<Control>::from_raw(env, parent).map(|p| p.0.clone());
    Peer::new(env, Control(layer)).raw() as u64
}

fn read_control(env: &Env, parcel: Ref) -> Result<i64, Thrown> {
    let layer = parcel::of_object(env, parcel)?.read_host::<Layer>();
    Ok(layer.map_or(0, |layer| Peer::new(env, Control(layer)).raw()))
}

/// The platform has noted before this if there is a layer, and reads none then.
fn write_control(env: &Env, raw: i64, parcel: Ref) -> Result<(), Thrown> {
    if let Some(control) = Peer::<Control>::from_raw(env, raw) {
        parcel::of_object(env, parcel)?.write_host(control.0.clone());
    }
    Ok(())
}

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
        });
    // Tools for tests of the platform, and for a compositor.
    nothing(
        reg,
        CLASS,
        &[
            ("nativeRemoveJankDataListener", "(J)V"),
            ("nativeSurfaceFlushJankData", "(J)V"),
            ("nativeSetTransformHint", "(JI)V"),
            ("nativeGetOverlaySupport", "()Landroid/hardware/OverlayProperties;"),
            ("nativeGetGPUContextPriority", "()I"),
            ("nativeGetProtectedContentSupport", "()Z"),
        ],
    );
}

pub(super) fn register(reg: &mut Registry) {
    type S = Peer<Target>;
    register_control(reg);
    // No screen has overlays here, so nobody has an object of this class. It asks for its end all the same when it begins.
    reg.class("android/hardware/OverlayProperties")
        .method("nGetDestructor", "()J", |env: &Env| Peer::<()>::finalizer(env));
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
        .method("nativeGetNextFrameNumber", "(J)J", |_: &Env, target: S| target.next_number() as i64)
        .method("nativeAllocateBuffers", "(J)V", |_: &Env, _: S| {})
        .method("nativeSetScalingMode", "(JI)I", |_: &Env, _: S, _: i32| 0)
        .method("nativeForceScopedDisconnect", "(J)I", |_: &Env, _: S| 0)
        .method("nativeSetSharedBufferModeEnabled", "(JZ)I", |_: &Env, _: S, _: bool| 0)
        .method("nativeSetAutoRefreshEnabled", "(JZ)I", |_: &Env, _: S, _: bool| 0)
        .method("nativeSetFrameRate", "(JFII)I", |_: &Env, _: S, _: f32, _: i32, _: i32| 0)
        .method("nativeReadFromParcel", "(JLandroid/os/Parcel;)J", |env: &Env, _: i64, parcel: Ref| {
            // The pictures come from this process now, which must not rest meanwhile.
            let target = parcel::of_object(env, parcel)?.read_host::<Target>();
            let own = target.map(|target| Target { session: session(env), ..target.again() });
            Ok::<i64, Thrown>(own.map_or(0, |target| Peer::new(env, target).raw()))
        })
        .method("nativeWriteToParcel", "(JLandroid/os/Parcel;)V", |env: &Env, raw: i64, parcel: Ref| {
            let parcel = parcel::of_object(env, parcel)?;
            match Peer::<Target>::from_raw(env, raw) {
                Some(target) => parcel.write_host(Arc::new(target.again())),
                // The other side always reads one.
                None => parcel.write_binder(env, Ref::NULL),
            }
            Ok::<(), Thrown>(())
        });
    register_queue(reg);
}

fn register_queue(reg: &mut Registry) {
    type Q = Peer<Queue>;
    type T = Peer<Arc<Transaction>>;
    const CLASS: &str = "android/graphics/BLASTBufferQueue";
    reg.class(CLASS)
        .method("nativeCreate", "(Ljava/lang/String;Z)J", |env: &Env, _: Option<String>, _: bool| {
            Peer::new(env, Queue::default())
        })
        .method("nativeDestroy", "(J)V", |env: &Env, queue: Q| {
            let layer = queue.layer.lock().take();
            queue.free();
            if let Some(layer) = layer {
                apply_waiting(env, &layer, u64::MAX);
            }
        })
        .method(
            "nativeUpdate",
            "(JJJJI)V",
            |_: &Env, queue: Q, control: C, width: i64, height: i64, _: i32| {
                {
                    let mut state = control.0.state.lock();
                    (state.width, state.height) = (width as i32, height as i32);
                }
                let old = queue.layer.lock().replace(control.0.clone());
                if let Some(old) = old.filter(|old| !Arc::ptr_eq(old, &control.0)) {
                    move_waiting(&old, &control.0);
                }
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
        // A picture is shown at once, so nobody has to collect it for a later transaction.
        .method(
            "nativeSyncNextTransaction",
            "(JLjava/util/function/Consumer;Z)Z",
            |_: &Env, _: Q, _: Ref, _: bool| false,
        )
        .method("nativeMergeWithNextTransaction", "(JJJ)V", |env: &Env, queue: Q, t: T, number: i64| {
            let layer = queue.layer.lock().clone();
            merge_with_picture(env, layer.as_deref(), &t, number.max(0) as u64);
        })
        .method("nativeApplyPendingTransactions", "(JJ)V", |env: &Env, queue: Q, number: i64| {
            let layer = queue.layer.lock().clone();
            if let Some(layer) = layer {
                apply_waiting(env, &layer, number.max(0) as u64);
            }
        })
        .method(
            "nativeGatherPendingTransactions",
            "(JJ)Landroid/view/SurfaceControl$Transaction;",
            |env: &Env, queue: Q, number: i64| {
                let layer = queue.layer.lock().clone();
                gather(env, layer.as_deref(), number.max(0) as u64)
            },
        );
    nothing(
        reg,
        CLASS,
        &[
            ("nativeStopContinuousSyncTransaction", "(J)V"),
            ("nativeClearSyncTransaction", "(J)V"),
            (
                "nativeSetTransactionHangCallback",
                "(JLandroid/graphics/BLASTBufferQueue$TransactionHangCallback;)V",
            ),
        ],
    );
}
