//! `IWindowManager` and `IWindowSession`: the windows of the app, their places and their focus.

use std::sync::Arc;

use bareapk_vm::{Env, Global, Ref, Service, Thrown};
use parking_lot::Mutex;

use super::Context;
use crate::device::{State, new_rect};
use crate::natives::view::input::{self, Channel, InputEvent};
use crate::natives::view::surface::{self, Layer};
use crate::session::Session;

const SESSION: &str = "android/view/IWindowSession";
/// Results of `addToDisplay`: the app is visible and the device has a touch screen.
const ADDED: i32 = 0x1 | 0x2;
/// `RELAYOUT_RES_FIRST_TIME` and `RELAYOUT_RES_SURFACE_CHANGED`.
const FIRST_TIME: i32 = 0x1;
const SURFACE_CHANGED: i32 = 0x2;

const VISIBLE: i32 = 0;
const FLAG_NOT_FOCUSABLE: i32 = 0x8;
/// `WindowInsets.Type`.
const STATUS_BARS: i32 = 1;
const NAVIGATION_BARS: i32 = 2;
const WINDOWING_FULLSCREEN: i32 = 1;

struct Window {
    /// `IWindow`.
    object: Global,
    layer: Arc<Layer>,
    channel: Option<Arc<Channel>>,
    flags: i32,
    visible: bool,
    focused: bool,
    requested_types: i32,
    has_surface: bool,
}

#[derive(Default)]
struct Slot(std::sync::OnceLock<Arc<Windows>>);

pub(crate) struct Windows {
    session: Arc<Session>,
    /// The lowest first.
    list: Mutex<Vec<Window>>,
}

pub(crate) fn windows(env: &Env) -> Arc<Windows> {
    let slot = env.vm().extension::<Slot>();
    let make = || Arc::new(Windows { session: crate::session::session(env), list: Mutex::default() });
    slot.0.get_or_init(make).clone()
}

/// The bars of the system and the size of the screen, as `InsetsState` has them.
fn fill_insets(env: &Env, state: &State, out: Ref) -> Result<(), Thrown> {
    let (width, height) = state.size();
    let frame = new_rect(env, 0, 0, width, height)?;
    env.call::<()>(out, "setDisplayFrame", "(Landroid/graphics/Rect;)V", (frame,))?;
    let bars =
        [(STATUS_BARS, 0, state.status_bar()), (NAVIGATION_BARS, height - state.navigation_bar(), height)];
    for (index, (kind, top, bottom)) in bars.into_iter().enumerate() {
        let source = env.new_object("android/view/InsetsSource", "(II)V", (index as i32 + 1, kind))?;
        let rect = new_rect(env, 0, top, width, bottom)?;
        let text = "(Landroid/graphics/Rect;)Landroid/view/InsetsSource;";
        env.call::<Ref>(source, "setFrame", text, (rect,))?;
        env.call::<Ref>(source, "setVisible", "(Z)Landroid/view/InsetsSource;", (true,))?;
        env.call::<()>(out, "addSource", "(Landroid/view/InsetsSource;)V", (source,))?;
    }
    Ok(())
}

impl Windows {
    #[allow(clippy::too_many_arguments)] // The interface has them.
    fn add(
        &self,
        env: &Env,
        window: Ref,
        params: Ref,
        _visibility: i32,
        _display: i32,
        _user: i32,
        requested_types: i32,
        channel: Ref,
        insets: Ref,
        _controls: Ref,
        attached: Ref,
        scale: Ref,
    ) -> Result<i32, Thrown> {
        let title: Ref = env.call(params, "getTitle", "()Ljava/lang/CharSequence;", ())?;
        let title: Ref = env.call(title, "toString", "()Ljava/lang/String;", ())?;
        let title = env.string(title)?;
        let state = self.session.device.state();
        fill_insets(env, &state, insets)?;
        let way = if channel.is_null() {
            None
        } else {
            let way = Channel::new(env, title.clone())?;
            input::assign(env, channel, &way)?;
            Some(way)
        };
        if !attached.is_null() {
            // An empty rectangle: the window belongs to no other one.
            env.call::<()>(attached, "set", "(IIII)V", (0, 0, -1, -1))?;
        }
        if !scale.is_null() {
            env.elements::<f32>(scale)?.write(0, &[1.0]);
        }
        let (width, height) = state.size();
        let new = Window {
            object: env.global(window),
            layer: Layer::new(env, title, width, height),
            channel: way,
            flags: env.field(params, "flags")?,
            visible: false,
            focused: false,
            requested_types,
            has_surface: false,
        };
        self.list.lock().push(new);
        Ok(ADDED)
    }

    fn with<R>(&self, env: &Env, window: Ref, run: impl FnOnce(&mut Window) -> R) -> Result<R, Thrown> {
        // Each call brings the same object, because both sides are in one process.
        let mut list = self.list.lock();
        match list.iter_mut().find(|w| w.object.get(env) == window) {
            Some(window) => Ok(run(window)),
            None => {
                drop(list);
                Err(env.throw_argument("the window was not added, or it was removed"))
            }
        }
    }

    #[allow(clippy::too_many_arguments)] // The interface has them.
    fn relayout(
        &self,
        env: &Env,
        window: Ref,
        params: Ref,
        width: i32,
        height: i32,
        visibility: i32,
        _flags: i32,
        _sequence: i32,
        _synced: i32,
        frames: Ref,
        config: Ref,
        control: Ref,
        insets: Ref,
        _controls: Ref,
        _extra: Ref,
    ) -> Result<i32, Thrown> {
        let new_flags: Option<i32> = if params.is_null() { None } else { Some(env.field(params, "flags")?) };
        let visible = visibility == VISIBLE;
        let (layer, first, types) = self.with(env, window, |w| {
            w.flags = new_flags.unwrap_or(w.flags);
            w.visible = visible;
            let first = visible && !w.has_surface;
            w.has_surface = visible;
            (w.layer.clone(), first, w.requested_types)
        })?;
        let state = self.session.device.state();
        fill_insets(env, &state, insets)?;
        if !config.is_null() {
            let (global, overrides) =
                (self.session.device.configuration(env)?, self.session.device.configuration(env)?);
            let text = "(Landroid/content/res/Configuration;Landroid/content/res/Configuration;)V";
            env.call::<()>(config, "setConfiguration", text, (global, overrides))?;
        }
        let mut result = 0;
        if !params.is_null() {
            let size = compute_frames(env, &state, params, insets, (width, height), types, frames)?;
            let mut layer = layer.state.lock();
            if (layer.width, layer.height) != size {
                (layer.width, layer.height) = size;
                result |= SURFACE_CHANGED;
            }
        }
        if visible {
            if first {
                result |= FIRST_TIME | SURFACE_CHANGED;
            }
            surface::assign(env, control, &layer, "WindowManager.relayout")?;
        } else if !control.is_null() {
            env.call::<()>(control, "release", "()V", ())?;
        }
        self.update_focus();
        Ok(result)
    }

    /// The highest visible window that wants keys has the focus.
    fn update_focus(&self) {
        let mut list = self.list.lock();
        let wants = |w: &Window| w.visible && w.flags & FLAG_NOT_FOCUSABLE == 0;
        let top = list.iter().rposition(wants);
        for (n, window) in list.iter_mut().enumerate() {
            let focused = Some(n) == top;
            if focused != window.focused {
                window.focused = focused;
                if let Some(channel) = &window.channel {
                    channel.send(InputEvent::Focus(focused));
                }
            }
        }
    }

    fn remove(&self, env: &Env, window: Ref) {
        self.list.lock().retain(|w| w.object.get(env) != window);
        self.update_focus();
    }

    /// The channel of the window that has the focus.
    pub fn focused(&self) -> Option<Arc<Channel>> {
        self.list.lock().iter().find(|w| w.focused).and_then(|w| w.channel.clone())
    }
}

/// Lets `WindowLayout` of the platform compute where a window goes. Gives the size of the window.
fn compute_frames(
    env: &Env,
    state: &State,
    params: Ref,
    insets: Ref,
    size: (i32, i32),
    types: i32,
    frames: Ref,
) -> Result<(i32, i32), Thrown> {
    let (width, height) = state.size();
    let safe = env.new_object("android/graphics/Rect", "()V", ())?;
    env.call::<()>(insets, "getDisplayCutoutSafe", "(Landroid/graphics/Rect;)V", (safe,))?;
    let bounds = new_rect(env, 0, 0, width, height)?;
    let layout = env.new_object("android/view/WindowLayout", "()V", ())?;
    let text = "(Landroid/view/WindowManager$LayoutParams;Landroid/view/InsetsState;Landroid/graphics/Rect;\
                Landroid/graphics/Rect;IIIIFLandroid/window/ClientWindowFrames;)V";
    let arguments =
        (params, insets, safe, bounds, WINDOWING_FULLSCREEN, size.0, size.1, types, 1.0f32, frames);
    env.call::<()>(layout, "computeFrames", text, arguments)?;
    let frame: Ref = env.field(frames, "frame")?;
    let edge = |name: &str| env.field::<i32>(frame, name);
    Ok((edge("right")? - edge("left")?, edge("bottom")? - edge("top")?))
}

fn make_session(env: &Env, windows: &Arc<Windows>) -> Result<Ref, Thrown> {
    type W = Arc<Windows>;
    let service =
        Service::new("com/bareapk/service/window_session", "android/os/Binder", &[SESSION], windows.clone())
            .method(
                "addToDisplayAsUser",
                |w: &W,
                 env: &Env,
                 a: Ref,
                 b: Ref,
                 c: i32,
                 d: i32,
                 e: i32,
                 f: i32,
                 g: Ref,
                 h: Ref,
                 i: Ref,
                 j: Ref,
                 k: Ref| { w.add(env, a, b, c, d, e, f, g, h, i, j, k) },
            )
            .method(
                "relayout",
                |w: &W,
                 env: &Env,
                 a: Ref,
                 b: Ref,
                 c: i32,
                 d: i32,
                 e: i32,
                 f: i32,
                 g: i32,
                 h: i32,
                 i: Ref,
                 j: Ref,
                 k: Ref,
                 l: Ref,
                 m: Ref,
                 n: Ref| { w.relayout(env, a, b, c, d, e, f, g, h, i, j, k, l, m, n) },
            )
            .method("remove", |w: &W, env: &Env, window: Ref| w.remove(env, window))
            .method("finishDrawing", |_: &W, env: &Env, _window: Ref, transaction: Ref| {
                // Changes that the window wanted to come together with its picture.
                if transaction.is_null() { Ok(()) } else { env.call(transaction, "apply", "()V", ()) }
            })
            .method("updateRequestedVisibleTypes", |w: &W, env: &Env, window: Ref, types: i32| {
                w.with(env, window, |one| one.requested_types = types)
            })
            .method("cancelDraw", |_: &W, _: &Env, _: Ref| false)
            .method("outOfMemory", |_: &W, _: &Env, _: Ref| false)
            .method("performHapticFeedback", |_: &W, _: &Env| false)
            .method("performHapticFeedbackAsync", |_: &W, _: &Env| {})
            .method("setInsets", |_: &W, _: &Env, _: Ref| {})
            .method("onRectangleOnScreenRequested", |_: &W, _: &Env, _: Ref| {})
            .method("reportSystemGestureExclusionChanged", |_: &W, _: &Env, _: Ref| {})
            .method("reportKeepClearAreasChanged", |_: &W, _: &Env, _: Ref| {})
            .method("updatePointerIcon", |_: &W, _: &Env, _: Ref| {})
            .method("setOnBackInvokedCallbackInfo", |_: &W, _: &Env, _: Ref| {})
            .build(env)?;
    super::publish(env, service, SESSION)
}

struct Manager {
    windows: Arc<Windows>,
    session: Mutex<Option<Arc<Global>>>,
}

impl Manager {
    /// The app has one process, so one session serves every caller.
    fn open(&self, env: &Env, _callback: Ref) -> Result<Ref, Thrown> {
        let known = self.session.lock().clone();
        if let Some(known) = known {
            return Ok(known.get(env));
        }
        let session = make_session(env, &self.windows)?;
        *self.session.lock() = Some(Arc::new(env.global(session)));
        Ok(session)
    }

    fn state(&self) -> State {
        self.windows.session.device.state()
    }

    fn size(&self, env: &Env, _display: i32, out: Ref) -> Result<(), Thrown> {
        let display = self.state().display;
        env.call(out, "set", "(II)V", (display.width as i32, display.height as i32))
    }

    fn insets(&self, env: &Env, _display: i32, _token: Ref, out: Ref) -> Result<bool, Thrown> {
        fill_insets(env, &self.state(), out)?;
        // The bars of the system do not always take room from windows.
        Ok(false)
    }

    fn configuration(&self, env: &Env) -> Result<Ref, Thrown> {
        self.windows.session.device.configuration(env)
    }
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type M = Manager;
    let value = M { windows: windows(env), session: Mutex::default() };
    let density = |m: &M, _: &Env| m.state().display.density as i32;
    Service::new(context.class, "android/os/Binder", &[context.interface], value)
        .method("openSession", M::open)
        .method("getInitialDisplaySize", M::size)
        .method("getBaseDisplaySize", M::size)
        .method("getInitialDisplayDensity", density)
        .method("getBaseDisplayDensity", density)
        .method("getWindowInsets", M::insets)
        .method("getCurrentAnimatorScale", |_: &M, _: &Env| 1.0f32)
        .method("getAnimationScale", |_: &M, _: &Env| 1.0f32)
        .method("getAnimationScales", |_: &M, env: &Env| env.new_array_from(&[1.0f32, 1.0, 1.0]))
        .method("getDefaultDisplayRotation", |m: &M, _: &Env| m.state().rotation())
        .method("watchRotation", |m: &M, _: &Env| m.state().rotation())
        .method("removeRotationWatcher", |_: &M, _: &Env| {})
        .method("registerProposedRotationListener", |m: &M, _: &Env| m.state().rotation())
        .method("attachWindowContextToDisplayArea", M::configuration)
        .method("attachToDisplayContent", M::configuration)
        .method("hasNavigationBar", |_: &M, _: &Env| true)
        .method("isKeyguardLocked", |_: &M, _: &Env| false)
        .method("isKeyguardSecure", |_: &M, _: &Env| false)
        .method("isInTouchMode", |_: &M, _: &Env| true)
        .method("isSafeModeEnabled", |_: &M, _: &Env| false)
        .method("isRotationFrozen", |_: &M, _: &Env| false)
        .method("getDockedStackSide", |_: &M, _: &Env| -1)
        .method("getWindowingMode", |_: &M, _: &Env| WINDOWING_FULLSCREEN)
        .build(env)
}
