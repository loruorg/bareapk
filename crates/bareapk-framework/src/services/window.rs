//! `IWindowManager` and `IWindowSession`: the windows of the app, their places and their focus.

mod apart;
mod drag;
mod focus;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bareapk_control::Event;
use bareapk_vm::{Env, Global, Ref, Service, Thrown, Value, Vm};
use parking_lot::Mutex;

use super::activity::sleep;
use super::display::DEFAULT_DISPLAY;
use super::{Context, accessibility, alarm, effects};
use crate::bars::Look;
use crate::callback::callback;
use crate::device::{Frame, State, new_rect};
use crate::java;
use crate::natives::view::input::{self, Channel};
use crate::natives::view::surface::{self, Layer};
use crate::natives::view::window_infos;
use crate::screen::{self, Shown};
use crate::session::Session;
use crate::timeline::Part;
use drag::Drag;
pub(crate) use drag::Step;
use focus::Front;
pub(crate) use focus::Touched;

const SESSION: &str = "android/view/IWindowSession";
/// Results of `addToDisplay`: `ADD_FLAG_IN_TOUCH_MODE` and `ADD_FLAG_APP_VISIBLE`.
const IN_TOUCH_MODE: i32 = 0x1;
const APP_VISIBLE: i32 = 0x2;
/// `RELAYOUT_RES_FIRST_TIME` and `RELAYOUT_RES_SURFACE_CHANGED`.
const FIRST_TIME: i32 = 0x1;
const SURFACE_CHANGED: i32 = 0x2;

const VISIBLE: i32 = 0;
/// `WindowManager.LayoutParams.FLAG_*`.
const FLAG_DIM_BEHIND: i32 = 0x2;
const FLAG_NOT_FOCUSABLE: i32 = 0x8;
const FLAG_NOT_TOUCHABLE: i32 = 0x10;
const FLAG_NOT_TOUCH_MODAL: i32 = 0x20;
const FLAG_KEEP_SCREEN_ON: i32 = 0x80;
const FLAG_SECURE: i32 = 0x2000;
const FLAG_TURN_SCREEN_ON: i32 = 0x20_0000;
const FLAG_WATCH_OUTSIDE_TOUCH: i32 = 0x4_0000;
/// `TYPE_BASE_APPLICATION`: the window of an activity itself.
const BASE: i32 = 1;
/// `FIRST_SUB_WINDOW` and `FIRST_SYSTEM_WINDOW`.
const FIRST_PANEL: i32 = 1000;
const FIRST_SYSTEM: i32 = 2000;
/// `WindowInsets.Type`.
const STATUS_BARS: i32 = 1;
const NAVIGATION_BARS: i32 = 2;
/// `WindowInsetsController.APPEARANCE_LIGHT_*`: the app has a light background there.
const LIGHT_STATUS_BARS: i32 = 1 << 3;
const LIGHT_NAVIGATION_BARS: i32 = 1 << 4;
const WINDOWING_FULLSCREEN: i32 = 1;

/// Values of `PixelFormat` without transparency: `OPAQUE`, `RGBX_8888`, `RGB_888` and `RGB_565`.
const OPAQUE: [i32; 4] = [-1, 2, 3, 4];

struct Window {
    /// `IWindow`.
    object: Global,
    /// The number of the display that it is on.
    display: i32,
    /// What the window belongs to: its activity, or for a panel the `IWindow` below it.
    token: Global,
    /// `WindowManager.LayoutParams` as the app gave them last.
    params: Arc<Global>,
    /// `Configuration` that the window was told last.
    config: Arc<Global>,
    layer: Arc<Layer>,
    channel: Option<Arc<Channel>>,
    /// `WindowManager.LayoutParams.type`.
    kind: i32,
    style: Style,
    /// On the screen.
    frame: Frame,
    /// The size of its views, which counts when its parameters say none.
    measured: (i32, i32),
    visible: bool,
    focused: bool,
    /// Token of the activity that it belongs to.
    owner: Arc<Global>,
    /// That activity is in front.
    in_front: bool,
    requested_types: i32,
    has_surface: bool,
    /// The app has drawn its first picture on the surface.
    is_drawn: bool,
    /// `IWindowId`, once the app has asked for it.
    id: Option<Arc<Global>>,
}

impl Window {
    fn set_style(&mut self, style: Style) {
        self.style = style;
        self.layer.state.lock().is_secure = style.flags & FLAG_SECURE != 0;
    }
}

/// What the parameters of a window say about its look.
#[derive(Clone, Copy, Debug, Default)]
struct Style {
    flags: i32,
    dim: f32,
    /// `WindowInsetsController.APPEARANCE_*`.
    appearance: i32,
}

impl Style {
    fn read(env: &Env, params: Ref) -> Result<Self, Thrown> {
        let insets: Ref = env.field(params, "insetsFlags")?;
        Ok(Self {
            flags: env.field(params, "flags")?,
            dim: env.field(params, "dimAmount")?,
            appearance: env.field(insets, "appearance")?,
        })
    }

    fn dims(&self) -> bool {
        self.flags & FLAG_DIM_BEHIND != 0 && self.dim > 0.0
    }
}

/// A window that a person sees.
pub(crate) struct Seen {
    /// `IWindow`.
    pub window: Ref,
    /// `WindowManager.LayoutParams`.
    pub params: Ref,
    /// Left, top, right and bottom on the screen.
    pub frame: Frame,
    pub focused: bool,
}

#[derive(Default)]
struct Slot(std::sync::OnceLock<Arc<Windows>>);

pub(crate) struct Windows {
    session: Arc<Session>,
    /// The windows on the screen, the lowest first.
    list: Mutex<Vec<Window>>,
    /// Those on displays of the app, which get no keys and no touches of the screen.
    apart: Mutex<Vec<Window>>,
    /// Tokens of activities that are being made again. Their windows hear of changes of the device after that.
    held: Mutex<Vec<Arc<Global>>>,
    /// The last pictures of such activities, whose windows are gone, with their tokens. They stay on the screen until the
    /// new windows have drawn.
    last: Mutex<Vec<(Arc<Global>, Arc<Layer>)>>,
    /// The activity whose windows get the keys.
    front: Mutex<Front>,
    /// Nothing of the app is in front any more.
    left: AtomicBool,
    /// The user works with another window of the host.
    away: AtomicBool,
    /// A visible window wants the screen to stay on.
    awake: AtomicBool,
    /// The user works with keys. Views show which one of them has the focus then.
    by_keys: AtomicBool,
    /// The window that has the mouse alone. It is the one with the focus.
    captor: Mutex<Option<Arc<Channel>>>,
    /// Something that a finger carries from one view to another.
    drag: Mutex<Option<Drag>>,
    /// A finger is on the screen.
    touching: AtomicBool,
}

pub(crate) fn windows(env: &Env) -> Arc<Windows> {
    let slot = env.vm().extension::<Slot>();
    let make = || {
        Arc::new(Windows {
            session: crate::session::session(env),
            list: Mutex::default(),
            apart: Mutex::default(),
            held: Mutex::default(),
            last: Mutex::default(),
            front: Mutex::default(),
            left: AtomicBool::new(false),
            away: AtomicBool::new(false),
            awake: AtomicBool::new(false),
            by_keys: AtomicBool::new(false),
            captor: Mutex::default(),
            drag: Mutex::default(),
            touching: AtomicBool::new(false),
        })
    };
    slot.0.get_or_init(make).clone()
}

/// The windows, once the window service exists.
pub(crate) fn windows_of(vm: &Vm) -> Option<Arc<Windows>> {
    vm.extension::<Slot>().0.get().cloned()
}

/// The bars of the system and the size of the screen, as `InsetsState` has them. A window sees the bars that it asks for.
fn fill_insets(env: &Env, state: &State, types: i32, out: Ref) -> Result<(), Thrown> {
    let (width, height) = state.size();
    let frame = new_rect(env, 0, 0, width, height)?;
    env.call::<()>(out, "setDisplayFrame", "(Landroid/graphics/Rect;)V", (frame,))?;
    let bars = [(STATUS_BARS, state.status_bar()), (NAVIGATION_BARS, state.navigation_bar())];
    for (index, (kind, place)) in bars.into_iter().enumerate() {
        let Some((left, top, right, bottom)) = place else { continue };
        let source = env.new_object("android/view/InsetsSource", "(II)V", (index as i32 + 1, kind))?;
        let rect = new_rect(env, left, top, right, bottom)?;
        let text = "(Landroid/graphics/Rect;)Landroid/view/InsetsSource;";
        env.call::<Ref>(source, "setFrame", text, (rect,))?;
        env.call::<Ref>(source, "setVisible", "(Z)Landroid/view/InsetsSource;", (types & kind != 0,))?;
        env.call::<()>(out, "addSource", "(Landroid/view/InsetsSource;)V", (source,))?;
    }
    Ok(())
}

/// Where a new window goes in the list, whose first entry is the lowest. Each window there has its kind and whether it
/// belongs to the same activity as the new one.
fn place_in_list(list: &[(i32, bool)], kind: i32) -> usize {
    let last = list.iter().rposition(|(_, own)| *own);
    match kind {
        FIRST_SYSTEM.. => list.len(),
        // A panel is directly above its window and the panels that came before it.
        FIRST_PANEL.. => last.map_or(list.len(), |n| n + 1),
        // The window of an activity is below its dialogs, also when they came first.
        BASE => match list.iter().position(|(_, own)| *own) {
            Some(first) => first,
            None => below_system(list),
        },
        _ => last.map_or_else(|| below_system(list), |n| n + 1),
    }
}

fn below_system(list: &[(i32, bool)]) -> usize {
    list.iter().position(|(kind, _)| *kind >= FIRST_SYSTEM).unwrap_or(list.len())
}

/// The corner of the pixels of a window, and their size.
type Pixels = ((f32, f32), (i32, i32));

/// A window with a shadow has more pixels on each side, which it names in its parameters.
fn pixels_of(env: &Env, (left, top, right, bottom): Frame, params: Ref) -> Result<Pixels, Thrown> {
    let room: Ref = env.field(params, "surfaceInsets")?;
    let side = |name: &str| env.field::<i32>(room, name);
    let (left, top) = (left - side("left")?, top - side("top")?);
    let size = (right + side("right")? - left, bottom + side("bottom")? - top);
    Ok(((left as f32, top as f32), size))
}

/// Gives a layer the place of its window. True when the size is another one.
fn place(env: &Env, layer: &Layer, frame: Frame, params: Ref) -> Result<bool, Thrown> {
    let (corner, size) = pixels_of(env, frame, params)?;
    let mut state = layer.state.lock();
    (state.x, state.y) = corner;
    let changed = (state.width, state.height) != size;
    (state.width, state.height) = size;
    Ok(changed)
}

impl Windows {
    /// The place of an `IWindow` above the lowest one. None for a window that is not on the screen.
    pub fn place_of(&self, env: &Env, window: Ref) -> Option<usize> {
        self.list.lock().iter().position(|w| w.object.get(env) == window)
    }

    #[allow(clippy::too_many_arguments)] // The interface has them.
    fn add(
        &self,
        env: &Env,
        window: Ref,
        params: Ref,
        _visibility: i32,
        display: i32,
        _user: i32,
        requested_types: i32,
        channel: Ref,
        insets: Ref,
        _controls: Ref,
        attached: Ref,
        scale: Ref,
    ) -> Result<i32, Thrown> {
        self.session.timeline.end(Part::Activity);
        let state = self.state_on(env, display);
        fill_insets(env, &state, requested_types, insets)?;
        let way = if channel.is_null() {
            None
        } else {
            let title: Ref = env.call(params, "getTitle", "()Ljava/lang/CharSequence;", ())?;
            let way = Channel::new(env, java::string(env, title)?.unwrap_or_default())?;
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
        let token: Ref = env.field(params, "token")?;
        let mut new = Window {
            object: env.global(window),
            display,
            token: env.global(token),
            params: Arc::new(env.global(params)),
            config: Arc::new(env.global(self.session.device.configuration_of(env, &state)?)),
            layer: Layer::new(env.vm(), width, height),
            channel: way,
            kind: env.field(params, "type")?,
            style: Style::read(env, params)?,
            frame: (0, 0, width, height),
            measured: (width, height),
            visible: false,
            focused: false,
            owner: Arc::new(env.global(token)),
            in_front: false,
            requested_types,
            has_surface: false,
            is_drawn: false,
            id: None,
        };
        let mut list = if display == DEFAULT_DISPLAY { self.list.lock() } else { self.apart.lock() };
        if let Some(parent) = list.iter().find(|w| w.object.get(env) == token) {
            new.owner = parent.owner.clone();
        }
        new.in_front = self.front.lock().is_owner(env, new.owner.get(env));
        let belongs = |w: &Window| w.object.get(env) == token || w.token.get(env) == token;
        let known: Vec<(i32, bool)> = list.iter().map(|w| (w.kind, belongs(w))).collect();
        let at = place_in_list(&known, new.kind);
        list.insert(at, new);
        Ok(APP_VISIBLE | if self.is_touched() { IN_TOUCH_MODE } else { 0 })
    }

    /// None for a window that was removed. What the app still wanted for it changes nothing, as on a phone: a picture can
    /// become ready after the end of its window.
    fn with<R>(&self, env: &Env, window: Ref, run: impl FnOnce(&mut Window) -> R) -> Option<R> {
        // Each call brings the same object, because both sides are in one process.
        for all in [&self.list, &self.apart] {
            if let Some(found) = all.lock().iter_mut().find(|w| w.object.get(env) == window) {
                return Some(run(found));
            }
        }
        None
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
        self.session.timeline.end(Part::Measure);
        let style = params.non_null().map(|p| Style::read(env, p)).transpose()?;
        let visible = visibility == VISIBLE;
        let known = self.with(env, window, |w| {
            w.set_style(style.unwrap_or(w.style));
            if !params.is_null() {
                w.params = Arc::new(env.global(params));
            }
            w.visible = visible;
            if visible {
                w.measured = (width, height);
            }
            let first = visible && !w.has_surface;
            w.has_surface = visible;
            w.is_drawn &= visible && !first;
            // Without parameters, those from before still hold.
            (w.layer.clone(), first, w.requested_types, w.params.clone(), w.display)
        });
        let Some((layer, first, types, params, display)) = known else { return Ok(0) };
        let state = self.state_on(env, display);
        fill_insets(env, &state, types, insets)?;
        if !config.is_null() {
            // A window that goes keeps what it was told last. Its activity hears of changes when it comes back.
            let known = if visible { None } else { self.with(env, window, |w| w.config.clone()) };
            let current = match known {
                Some(known) => known.get(env),
                None => self.report_config(env, window)?,
            };
            let text = "(Landroid/content/res/Configuration;Landroid/content/res/Configuration;)V";
            env.call::<()>(config, "setConfiguration", text, (current, current))?;
        }
        if visible && self.with(env, window, |w| w.style.flags & FLAG_TURN_SCREEN_ON != 0) == Some(true) {
            sleep::wake(env, false)?;
        }
        let mut result = 0;
        let params = params.get(env);
        let frame = compute_frames(env, &state, params, insets, (width, height), types, frames)?;
        self.with(env, window, |w| w.frame = frame);
        if place(env, &layer, frame, params)? {
            result |= SURFACE_CHANGED;
        }
        if visible {
            if first {
                result |= FIRST_TIME | SURFACE_CHANGED;
                env.blocking(|| env.vm().let_new_threads_run());
            }
            surface::assign(env, control, &layer, "WindowManager.relayout")?;
        } else {
            layer.clear();
            if !control.is_null() {
                env.call::<()>(control, "release", "()V", ())?;
            }
        }
        self.changed(env);
        Ok(result)
    }

    /// A window shows or hides the bars of the system. A call that comes before the window is added changes nothing: the
    /// window brings its wish when it is added.
    fn show_bars(&self, env: &Env, window: Ref, types: i32) -> Result<(), Thrown> {
        let changed = self.with(env, window, |w| {
            let old = std::mem::replace(&mut w.requested_types, types);
            (old != types).then(|| w.token.get(env))
        });
        let Some(Some(token)) = changed else { return Ok(()) };
        self.activity_changed(env, token)
    }

    fn is_held(&self, env: &Env, token: Ref) -> bool {
        self.held.lock().iter().any(|held| held.get(env) == token)
    }

    /// The configuration that a window is told now: the present one, unless its activity is being made again.
    fn report_config(&self, env: &Env, window: Ref) -> Result<Ref, Thrown> {
        if let Some((token, known)) = self.with(env, window, |w| (w.token.get(env), w.config.clone()))
            && self.is_held(env, token)
        {
            return Ok(known.get(env));
        }
        let display = self.with(env, window, |w| w.display).unwrap_or(DEFAULT_DISPLAY);
        let config = self.session.device.configuration_of(env, &self.state_on(env, display))?;
        let kept = Arc::new(env.global(config));
        self.with(env, window, |w| w.config = kept);
        Ok(config)
    }

    /// An activity is about to be made again. Its old window goes before that, and its picture stays for the time between.
    pub fn hold(&self, env: &Env, token: Ref) {
        self.held.lock().push(Arc::new(env.global(token)));
    }

    /// An activity was made again. Its windows hear what they missed.
    pub fn release(&self, env: &Env, token: Ref) -> Result<(), Thrown> {
        self.held.lock().retain(|held| held.get(env) != token);
        self.activity_changed(env, token)
    }

    /// The device has another size, language or theme. Windows of activities that nobody sees, which are named by their
    /// tokens, hear it when they come back.
    pub fn device_changed(&self, env: &Env, hidden: &[Arc<Global>]) -> Result<(), Thrown> {
        self.tell_change(env, |w| hidden.iter().all(|h| h.get(env) != w.token.get(env)))
    }

    /// If an activity has a picture on the screen.
    pub fn shows(&self, env: &Env, token: Ref) -> bool {
        self.list.lock().iter().any(|w| w.owner.get(env) == token && w.visible && w.is_drawn)
    }

    /// Tells the windows of one activity what they missed.
    pub fn activity_changed(&self, env: &Env, token: Ref) -> Result<(), Thrown> {
        self.tell_change(env, |w| w.token.get(env) == token)
    }

    /// Gives windows their new place, and lets them draw again.
    fn tell_change(&self, env: &Env, which: impl Fn(&Window) -> bool) -> Result<(), Thrown> {
        let all: Vec<_> = {
            let (list, apart) = (self.list.lock(), self.apart.lock());
            let copy = |w: &Window| {
                let object = Arc::new(env.global(w.object.get(env)));
                let state = self.state_on(env, w.display);
                let how = (w.requested_types, w.measured, state);
                (object, w.token.get(env), w.params.clone(), w.layer.clone(), how)
            };
            list.iter().chain(apart.iter()).filter(|w| which(w)).map(copy).collect()
        };
        for (window, token, params, layer, (types, measured, state)) in all {
            if self.is_held(env, token) {
                continue;
            }
            let window = window.get(env);
            let insets = env.new_object("android/view/InsetsState", "()V", ())?;
            fill_insets(env, &state, types, insets)?;
            let frames = env.new_object("android/window/ClientWindowFrames", "()V", ())?;
            let frame = compute_frames(env, &state, params.get(env), insets, measured, types, frames)?;
            place(env, &layer, frame, params.get(env))?;
            self.with(env, window, |w| w.frame = frame);
            let config = self.report_config(env, window)?;
            let text = "(Landroid/content/res/Configuration;Landroid/content/res/Configuration;)V";
            let merged = env.new_object("android/util/MergedConfiguration", text, (config, config))?;
            let text = "(Landroid/window/ClientWindowFrames;ZLandroid/util/MergedConfiguration;\
                        Landroid/view/InsetsState;ZZIIZ)V";
            let arguments = (frames, true, merged, insets, true, false, 0, -1, false);
            env.call::<()>(window, "resized", text, arguments)?;
        }
        Ok(())
    }

    /// The window has another look or another place, but not another size and place at once. It has computed its place by itself,
    /// and does not wait for this.
    fn relayout_later(
        &self,
        env: &Env,
        window: Ref,
        params: Ref,
        measured: (i32, i32),
        visibility: i32,
    ) -> Result<(), Thrown> {
        let style = params.non_null().map(|p| Style::read(env, p)).transpose()?;
        let visible = visibility == VISIBLE;
        let known = self.with(env, window, |w| {
            w.set_style(style.unwrap_or(w.style));
            if !params.is_null() {
                w.params = Arc::new(env.global(params));
            }
            w.visible = visible;
            if visible {
                w.measured = measured;
            }
            (w.layer.clone(), w.requested_types, w.params.clone())
        });
        let mut has_moved = false;
        if let Some((layer, types, params)) = known.filter(|_| visible) {
            let (state, params) = (self.session.device.state(), params.get(env));
            let insets = env.new_object("android/view/InsetsState", "()V", ())?;
            fill_insets(env, &state, types, insets)?;
            let frames = env.new_object("android/window/ClientWindowFrames", "()V", ())?;
            let frame = compute_frames(env, &state, params, insets, measured, types, frames)?;
            self.with(env, window, |w| w.frame = frame);
            let (corner, _) = pixels_of(env, frame, params)?;
            screen::of(env.vm()).together(|| {
                let mut state = layer.state.lock();
                has_moved = (state.x, state.y) != corner;
                (state.x, state.y) = corner;
            });
        }
        self.changed(env);
        if has_moved {
            screen::of(env.vm()).show(&self.session);
        }
        Ok(())
    }

    /// The screen and the focus follow each change of the list.
    fn changed(&self, env: &Env) {
        self.update_focus();
        let show = |w: &Window| Shown {
            layer: w.layer.clone(),
            dim: if w.style.dims() { w.style.dim } else { 0.0 },
        };
        let shadow = self.drag.lock().as_ref().and_then(Drag::shown);
        let (shown, awake) = {
            let list = self.list.lock();
            let visible = || list.iter().filter(|w| w.visible);
            let last = self.last.lock();
            let last = last.iter().map(|(_, layer)| Shown { layer: layer.clone(), dim: 0.0 });
            let shown = last.chain(visible().map(show)).chain(shadow).collect();
            (shown, visible().any(|w| w.style.flags & FLAG_KEEP_SCREEN_ON != 0))
        };
        let screen = screen::of(env.vm());
        screen.bars.set_look(self.look());
        screen.set_windows(&self.session, shown);
        screen.bars.start_clock(env);
        if self.awake.swap(awake, Ordering::Relaxed) != awake {
            self.session.host.event(Event::KeepAwake { on: awake });
        }
        if let Some(services) = accessibility::of(env.vm()) {
            // The window is on the screen, whatever a service makes of it.
            env.ignore(services.windows_changed(env));
        }
        window_infos::changed(env);
        self.show_apart(env);
    }

    /// The app has drawn a window for the first time, or after a change.
    fn finish_drawing(&self, env: &Env, window: Ref, transaction: Ref) -> Result<(), Thrown> {
        let known = self.with(env, window, |w| {
            let is_first = !std::mem::replace(&mut w.is_drawn, w.has_surface);
            (is_first, (w.kind == BASE).then(|| w.token.get(env)))
        });
        let Some((is_first, activity)) = known else { return Ok(()) };
        // Changes that the window wanted to come together with its picture.
        if !transaction.is_null() {
            env.call::<()>(transaction, "apply", "()V", ())?;
        }
        if is_first {
            if let Some(services) = accessibility::of(env.vm()) {
                env.ignore(services.windows_changed(env));
            }
            window_infos::changed(env);
        }
        let Some(token) = activity else { return Ok(()) };
        self.forget_last(env, Some(token));
        let stack = super::activity::stack(env);
        if is_first {
            stack.entered(env, token)?;
        }
        stack.drawn(env, token)
    }

    /// The windows that a person sees, the highest first. One without transparent parts that fills the screen hides all
    /// below it. The views of a window without a picture could not say yet what is in it.
    pub fn seen(&self, env: &Env) -> Result<Vec<Seen>, Thrown> {
        let (width, height) = self.session.device.state().size();
        let mut out = Vec::new();
        for w in self.list.lock().iter().rev().filter(|w| w.visible && w.is_drawn) {
            let params = w.params.get(env);
            out.push(Seen { window: w.object.get(env), params, frame: w.frame, focused: w.focused });
            let (left, top, right, bottom) = w.frame;
            let fills = left <= 0 && top <= 0 && right >= width && bottom >= height;
            if fills && OPAQUE.contains(&env.field::<i32>(params, "format")?) {
                break;
            }
        }
        Ok(out)
    }

    /// What the bars of the system look like: the window with the focus says which are there, and the one that fills the
    /// screen says what is behind them.
    fn look(&self) -> Look {
        let (width, height) = self.session.device.state().size();
        let list = self.list.lock();
        let mut look = Look::default();
        let seen = |w: &&Window| w.visible && w.kind < FIRST_SYSTEM;
        // Between two activities no window has it.
        let from_top = || list.iter().rev().filter(seen);
        let wants = |w: &&Window| w.style.flags & FLAG_NOT_FOCUSABLE == 0;
        if let Some(w) = from_top().find(|w| w.focused).or_else(|| from_top().find(wants)) {
            look.shows_status = w.requested_types & STATUS_BARS != 0;
            look.shows_navigation = w.requested_types & NAVIGATION_BARS != 0;
        }
        let fills =
            |w: &Window| w.kind < FIRST_PANEL && w.frame.0 <= 0 && w.frame.2 >= width && w.frame.3 >= height;
        for w in list.iter().rev().filter(seen) {
            if fills(w) {
                look.dark_status = w.style.appearance & LIGHT_STATUS_BARS != 0;
                look.dark_navigation = w.style.appearance & LIGHT_NAVIGATION_BARS != 0;
                break;
            }
            if w.style.dims() {
                break;
            }
        }
        look
    }

    fn remove(self: &Arc<Self>, env: &Env, window: Ref) {
        /// So long a picture stays when the activity draws nothing more.
        const FROZEN_MS: i64 = 2000;
        let gone = [&self.list, &self.apart].into_iter().find_map(|all| {
            let mut all = all.lock();
            let at = all.iter().position(|w| w.object.get(env) == window)?;
            Some(all.remove(at))
        });
        let last =
            gone.filter(|w| w.kind == BASE && w.visible && w.is_drawn && self.is_held(env, w.token.get(env)));
        if let Some(w) = last {
            self.last.lock().push((w.owner, w.layer));
            let own = self.clone();
            alarm::after(env, FROZEN_MS, move |env| {
                own.forget_last(env, None);
                Ok(())
            });
        }
        self.changed(env);
    }

    /// Takes the last picture of an activity from the screen, or of all.
    fn forget_last(&self, env: &Env, token: Option<Ref>) {
        let is_less = {
            let mut last = self.last.lock();
            let before = last.len();
            last.retain(|(of, _)| token.is_some_and(|token| of.get(env) != token));
            last.len() < before
        };
        if is_less {
            self.changed(env);
        }
    }

    /// `IWindowId`, by which the app tells windows apart.
    fn id_of(self: &Arc<Self>, env: &Env, window: Ref) -> Result<Ref, Thrown> {
        match self.with(env, window, |w| w.id.clone()) {
            Some(Some(known)) => return Ok(known.get(env)),
            Some(None) => {}
            None => return Ok(Ref::NULL),
        }
        let token = env.global(env.new_object("android/os/Binder", "()V", ())?);
        let (own, about) = (self.clone(), env.global(window));
        let id = callback(env, "android/view/IWindowId", move |env, call| {
            let is_focused =
                || own.list.lock().iter().any(|w| w.focused && w.object.get(env) == about.get(env));
            Ok(match &*call.method().name() {
                "isFocused" => Value::Boolean(is_focused()),
                "asBinder" => Value::Ref(token.get(env)),
                other => {
                    env.vm().note_missing(&format!("IWindowId.{other}"));
                    Value::Void
                }
            })
        })?;
        let kept = Arc::new(env.global(id));
        self.with(env, window, |w| w.id = Some(kept));
        Ok(id)
    }

    /// If a person can see a window, which is an `IWindow`: a window without transparent parts that fills the screen hides
    /// all below it.
    pub fn is_seen(&self, env: &Env, window: Ref) -> Result<bool, Thrown> {
        let (width, height) = self.session.device.state().size();
        let list = self.list.lock();
        let mut found = false;
        for w in list.iter().filter(|w| w.visible) {
            let (left, top, right, bottom) = w.frame;
            let fills = left <= 0 && top <= 0 && right >= width && bottom >= height;
            if fills && OPAQUE.contains(&env.field::<i32>(w.params.get(env), "format")?) {
                found = false;
            }
            found |= w.object.get(env) == window;
        }
        Ok(found)
    }
}

/// Lets `WindowLayout` of the platform compute where a window goes.
fn compute_frames(
    env: &Env,
    state: &State,
    params: Ref,
    insets: Ref,
    size: (i32, i32),
    types: i32,
    frames: Ref,
) -> Result<Frame, Thrown> {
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
    Ok((edge("left")?, edge("top")?, edge("right")?, edge("bottom")?))
}

fn make_session(env: &Env, windows: &Arc<Windows>) -> Result<Ref, Thrown> {
    type W = Arc<Windows>;
    let service =
        Service::new("com/android/internal/service/window_session", "android/os/Binder", &[SESSION], windows.clone())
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
            .method(
                "relayoutAsync",
                |w: &W, env: &Env, window: Ref, params: Ref, width: i32, height: i32, visibility: i32| {
                    w.relayout_later(env, window, params, (width, height), visibility)
                },
            )
            .method("remove", |w: &W, env: &Env, window: Ref| w.remove(env, window))
            .method("finishDrawing", |w: &W, env: &Env, window: Ref, transaction: Ref| {
                w.finish_drawing(env, window, transaction)
            })
            .method("updateRequestedVisibleTypes", |w: &W, env: &Env, window: Ref, types: i32| {
                w.show_bars(env, window, types)
            })
            .method(
                "performDrag",
                |w: &W,
                 env: &Env,
                 window: Ref,
                 flags: i32,
                 shadow: Ref,
                 _source: i32,
                 x: f32,
                 y: f32,
                 grip_x: f32,
                 grip_y: f32,
                 data: Ref| {
                    w.begin_drag(env, window, flags, shadow, (x, y), (grip_x, grip_y), data)
                },
            )
            .method("dropForAccessibility", |w: &W, env: &Env, _window: Ref, x: i32, y: i32| {
                let is_dragging = w.is_dragging();
                w.drag_by(env.vm(), Step::Up, (x as f32, y as f32));
                is_dragging
            })
            .method("reportDropResult", |w: &W, env: &Env, _window: Ref, taken: bool| {
                w.end_drag(env, None, taken)
            })
            .method("cancelDragAndDrop", |w: &W, env: &Env, token: Ref, _at_once: bool| {
                w.end_drag(env, Some(token), false)
            })
            .method("dragRecipientEntered", |_: &W, _: &Env, _: Ref| {})
            .method("dragRecipientExited", |_: &W, _: &Env, _: Ref| {})
            .method("getWindowId", |w: &W, env: &Env, window: Ref| w.id_of(env, window))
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
    /// The app has switched the lock screen off.
    unlocked: AtomicBool,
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

    fn size(&self, env: &Env, display: i32, out: Ref) -> Result<(), Thrown> {
        let display = self.windows.state_on(env, display).display;
        env.call(out, "set", "(II)V", (display.width as i32, display.height as i32))
    }

    fn insets(&self, env: &Env, display: i32, _token: Ref, out: Ref) -> Result<bool, Thrown> {
        fill_insets(env, &self.windows.state_on(env, display), STATUS_BARS | NAVIGATION_BARS, out)?;
        // The bars of the system do not always take room from windows.
        Ok(false)
    }

    fn configuration(&self, env: &Env, display: i32) -> Result<Ref, Thrown> {
        self.windows.session.device.configuration_of(env, &self.windows.state_on(env, display))
    }

    /// The device has no lock screen, so this only changes the answer of [`Self::exit_keyguard`].
    fn set_keyguard(&self, off: bool) {
        self.unlocked.store(off, Ordering::Relaxed);
    }

    /// Only an app that has switched the lock screen off may leave it for good.
    fn exit_keyguard(&self, env: &Env, callback: Ref) -> Result<(), Thrown> {
        let was_off = self.unlocked.swap(false, Ordering::Relaxed);
        if callback.is_null() {
            Ok(())
        } else {
            env.call(callback, "onKeyguardExitResult", "(Z)V", (was_off,))
        }
    }
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type M = Manager;
    let value = M { windows: windows(env), session: Mutex::default(), unlocked: AtomicBool::new(false) };
    let density = |m: &M, env: &Env, display: i32| m.windows.state_on(env, display).display.density as i32;
    context
        .service(value)
        .method("openSession", M::open)
        .method("getInitialDisplaySize", M::size)
        .method("getBaseDisplaySize", M::size)
        .method("getInitialDisplayDensity", density)
        .method("getBaseDisplayDensity", density)
        .method("getWindowInsets", M::insets)
        .method("getCurrentAnimatorScale", |_: &M, env: &Env| effects::speed(env, 2))
        .method("getAnimationScale", |_: &M, env: &Env, kind: i32| effects::speed(env, kind))
        .method("getAnimationScales", |_: &M, env: &Env| effects::speeds(env))
        .method("setAnimationScale", |_: &M, env: &Env, kind: i32, factor: f32| {
            effects::set_speed(env, kind, factor)
        })
        .method("setAnimationScales", |_: &M, env: &Env, factors: Ref| {
            let factors = env.read_array::<f32>(factors)?;
            (0..).zip(factors).try_for_each(|(kind, factor)| effects::set_speed(env, kind, factor))
        })
        .method("getDefaultDisplayRotation", |m: &M, _: &Env| m.state().rotation())
        .method("watchRotation", |m: &M, _: &Env| m.state().rotation())
        .method("getImeDisplayId", |_: &M, _: &Env| 0)
        // A window stays on its display, so its context has the configuration that it had.
        .method("attachWindowContextToWindowToken", |_: &M, _: &Env| {})
        .method("detachWindowContextFromWindowContainer", |_: &M, _: &Env| {})
        .method("closeSystemDialogs", |_: &M, _: &Env| {})
        .method("removeRotationWatcher", |_: &M, _: &Env| {})
        .method("registerProposedRotationListener", |m: &M, _: &Env| m.state().rotation())
        .method(
            "attachWindowContextToDisplayArea",
            |m: &M, env: &Env, _token: Ref, _kind: i32, display: i32| m.configuration(env, display),
        )
        .method("attachToDisplayContent", |m: &M, env: &Env, _token: Ref, display: i32| {
            m.configuration(env, display)
        })
        // Windows of other programs are not behind these, so there is nothing to blur.
        .method("registerCrossWindowBlurEnabledListener", |_: &M, _: &Env| false)
        .method("unregisterCrossWindowBlurEnabledListener", |_: &M, _: &Env| {})
        .method("useBLAST", |_: &M, _: &Env| true)
        .method("hasNavigationBar", |_: &M, _: &Env| true)
        .method("isKeyguardLocked", |_: &M, _: &Env| false)
        .method("isKeyguardSecure", |_: &M, env: &Env| super::lock::lock(env).is_set())
        .method("disableKeyguard", |m: &M, _: &Env| m.set_keyguard(true))
        .method("reenableKeyguard", |m: &M, _: &Env| m.set_keyguard(false))
        .method("exitKeyguardSecurely", M::exit_keyguard)
        // It never locks, so there is nothing to tell.
        .method("addKeyguardLockedStateListener", |_: &M, _: &Env| {})
        .method("removeKeyguardLockedStateListener", |_: &M, _: &Env| {})
        .method("isInTouchMode", |m: &M, _: &Env| m.windows.is_touched())
        .method("setInTouchMode", |m: &M, _: &Env, on: bool| m.windows.set_touched(on))
        .method("setInTouchModeOnAllDisplays", |m: &M, _: &Env, on: bool| m.windows.set_touched(on))
        // Windows do not move in, and input knows each change of their list at once.
        .method("syncInputTransactions", |_: &M, _: &Env| {})
        .method("isSafeModeEnabled", |_: &M, _: &Env| false)
        .method("isRotationFrozen", |_: &M, _: &Env| false)
        .method("getDockedStackSide", |_: &M, _: &Env| -1)
        .method("getWindowingMode", |_: &M, _: &Env| WINDOWING_FULLSCREEN)
        .build(env)
}

#[cfg(test)]
mod tests {
    use super::place_in_list;

    #[test]
    fn windows_have_an_order() {
        const DIALOG: i32 = 2;
        const PANEL: i32 = 1000;
        const TOAST: i32 = 2005;
        // Another activity with a dialog, then a dialog of this one that came before its activity, then a toast.
        let list = [(1, false), (DIALOG, false), (DIALOG, true), (TOAST, false)];
        assert_eq!(
            [place_in_list(&list, 1), place_in_list(&list, DIALOG), place_in_list(&list, PANEL)],
            [2, 3, 3]
        );
        let others = [(1, false), (TOAST, false)];
        assert_eq!(
            [place_in_list(&others, 1), place_in_list(&others, TOAST), place_in_list(&[], 1)],
            [1, 2, 0]
        );
    }
}
