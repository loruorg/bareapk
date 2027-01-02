//! `IDisplayManager`: the screen of the device, and the displays that the app makes for itself.

mod extra;
pub(crate) mod phone;

use std::sync::Arc;

use bareapk_shell::ScreenState;
use bareapk_vm::{Env, Ref, Thrown, Vm};

use super::Context;
use super::activity::sleep;
use super::given::Audience;
use super::provider::settings;
use crate::device::State;
use crate::device::screen::{place_of, rates};
use crate::java;
use crate::session::Session;
use extra::extras;
pub(crate) use extra::{show, state_of};

pub(crate) const DEFAULT_DISPLAY: i32 = 0;
/// `DisplayManagerGlobal.EVENT_DISPLAY_*`.
const EVENT_ADDED: i32 = 1;
const EVENT_CHANGED: i32 = 2;
const EVENT_REMOVED: i32 = 3;
const EVENT_BRIGHTNESS: i32 = 4;
const TYPE_INTERNAL: i32 = 1;
const STATE_OFF: i32 = 1;
const STATE_ON: i32 = 2;
/// `FLAG_SUPPORTS_PROTECTED_BUFFERS`, `FLAG_SECURE`, `FLAG_TRUSTED`.
const FLAGS: i32 = 1 | 2 | 1 << 7;
/// `config_minimumBrightnessCurveLux` and `config_minimumBrightnessCurveNits`: how bright a screen must be at least, so that a person
/// can still read it in that light.
const LIGHT: [f32; 3] = [0.0, 2000.0, 4000.0];
const LEAST_BRIGHTNESS: [f32; 3] = [0.0, 50.0, 90.0];
/// Numbers of `ColorSpace.Named`.
const SRGB: i32 = 0;
const DISPLAY_P3: i32 = 7;

struct Displays(Arc<Session>);

/// `DisplayInfo` of the screen as it is held now.
pub(crate) fn info(env: &Env, session: &Session) -> Result<Ref, Thrown> {
    let kind = Kind {
        id: DEFAULT_DISPLAY,
        kind: TYPE_INTERNAL,
        flags: FLAGS,
        is_on: !sleep::is_asleep(env.vm()),
        name: "Built-in Screen",
        unique: "local:0",
    };
    describe(env, &session.device.state(), &kind)
}

/// What tells one display from another.
struct Kind<'a> {
    id: i32,
    /// `Display.TYPE_*` and `Display.FLAG_*`.
    kind: i32,
    flags: i32,
    is_on: bool,
    name: &'a str,
    unique: &'a str,
}

fn describe(env: &Env, state: &State, about: &Kind) -> Result<Ref, Thrown> {
    let (width, height) = state.size();
    let (short, long) = (width.min(height), width.max(height));
    let out = env.new_object("android/view/DisplayInfo", "()V", ())?;
    let int = |name: &str, value: i32| env.set_field(out, name, value);
    let float = |name: &str, value: f32| env.set_field(out, name, value);
    int("displayId", about.id)?;
    int("type", about.kind)?;
    int("flags", about.flags)?;
    let shown = if about.is_on { STATE_ON } else { STATE_OFF };
    int("state", shown)?;
    java::set_known(env, out, "committedState", shown)?;
    java::set_text(env, out, "name", Some(about.name))?;
    java::set_text(env, out, "uniqueId", Some(about.unique))?;
    let (left, top, right, bottom) = state.app_frame();
    for (name, value) in [
        ("appWidth", right - left),
        ("logicalWidth", width),
        ("appHeight", bottom - top),
        ("logicalHeight", height),
    ] {
        int(name, value)?;
    }
    for name in ["smallestNominalAppWidth", "smallestNominalAppHeight"] {
        int(name, short)?;
    }
    for name in ["largestNominalAppWidth", "largestNominalAppHeight"] {
        int(name, long)?;
    }
    int("logicalDensityDpi", state.display.density as i32)?;
    int("rotation", state.rotation())?;
    phone::describe(env, state, out)?;
    float("brightnessMinimum", 0.0)?;
    float("brightnessMaximum", 1.0)?;
    float("brightnessDefault", 0.5)?;
    Ok(out)
}

/// The screen as tools see it.
pub(crate) fn screen_state(vm: &Arc<Vm>, session: &Session) -> ScreenState {
    let state = session.device.state();
    let rates = rates(&state.phone.screen, state.display.refresh_rate);
    ScreenState {
        upright: (state.display.width as i32, state.display.height as i32),
        size: state.size(),
        free: state.app_frame(),
        rotation: state.rotation(),
        density: state.display.density,
        dots: phone::dots(&state),
        rate: place_of(state.display.refresh_rate, &rates),
        rates,
        hole: state.phone.screen.hole(),
        hole_insets: state.hole_insets(),
        corner_radius: phone::corner_radius(&state),
        hdr: phone::hdr(&state),
        is_wide_color: phone::is_wide(&state),
        brightness: brightness(vm),
        is_on: !sleep::is_asleep(vm),
    }
}

/// The brightness that a person has set, from 0 to 1. The setting counts from 1 to 255.
fn brightness(vm: &Arc<Vm>) -> f32 {
    let set = settings::of(vm).and_then(|s| s.get("system", "screen_brightness"));
    let set = set.and_then(|text| text.parse::<f32>().ok()).unwrap_or(128.0);
    ((set - 1.0) / 254.0).clamp(0.0, 1.0)
}

impl Displays {
    fn info(&self, env: &Env, id: i32) -> Result<Ref, Thrown> {
        if id == DEFAULT_DISPLAY { info(env, &self.0) } else { extras(env.vm()).info(env, &self.0, id) }
    }

    fn ids(&self, env: &Env) -> Result<Ref, Thrown> {
        let mut all = vec![DEFAULT_DISPLAY];
        all.extend(extras(env.vm()).ids());
        env.new_array_from(&all)
    }

    fn size(&self, env: &Env) -> Result<Ref, Thrown> {
        let display = self.0.device.state().display;
        env.new_object("android/graphics/Point", "(II)V", (display.width as i32, display.height as i32))
    }
}

/// `IDisplayManagerCallback` objects.
#[derive(Default)]
struct Listeners(Audience);

fn listen(env: &Env, callback: Ref) -> Result<(), Thrown> {
    env.vm().extension::<Listeners>().0.add(env, callback, ())
}

/// Tells the app that the screen has another size, rotation or rate.
pub(crate) fn changed(env: &Env) -> Result<(), Thrown> {
    // Binder takes it to the listeners in Java. Machine code is on a list of the process that it runs in.
    let all = crate::session::of(env.vm()).map(|session| session.processes.runtimes()).unwrap_or_default();
    for vm in &all {
        crate::code::rate_changed(vm);
    }
    tell(env, DEFAULT_DISPLAY, EVENT_CHANGED)
}

/// Tells the app that the screen is brighter or darker. It reads the value from the settings.
pub(crate) fn brightness_changed(env: &Env) -> Result<(), Thrown> {
    tell(env, DEFAULT_DISPLAY, EVENT_BRIGHTNESS)
}

fn tell(env: &Env, display: i32, event: i32) -> Result<(), Thrown> {
    let listeners = &env.vm().extension::<Listeners>().0;
    listeners.tell(env, |callback| env.call(callback, "onDisplayEvent", "(II)V", (display, event)))
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let value = Displays(context.session.clone());
    context
        .service(value)
        .method("getDisplayInfo", Displays::info)
        .method("getDisplayIds", Displays::ids)
        .method("createVirtualDisplay", |d: &Displays, env: &Env, config: Ref, callback: Ref| {
            extras(env.vm()).create(env, &d.0, config, callback)
        })
        .method("releaseVirtualDisplay", |_: &Displays, env: &Env, callback: Ref| {
            extras(env.vm()).release(env, callback)
        })
        .method("resizeVirtualDisplay", |_: &Displays, env: &Env, callback: Ref, w: i32, h: i32, dpi: i32| {
            extras(env.vm()).resize(env, callback, (w, h, dpi))
        })
        .method("setVirtualDisplaySurface", |_: &Displays, env: &Env, callback: Ref, surface: Ref| {
            extras(env.vm()).set_surface(env, callback, surface)
        })
        .method("setVirtualDisplayState", |_: &Displays, env: &Env, callback: Ref, on: bool| {
            extras(env.vm()).set_on(env, callback, on)
        })
        .method("getStableDisplaySize", Displays::size)
        .method("getPreferredWideGamutColorSpaceId", |d: &Displays, _: &Env| {
            if phone::is_wide(&d.0.device.state()) { DISPLAY_P3 } else { SRGB }
        })
        .method("getBrightness", |_: &Displays, env: &Env| brightness(env.vm()))
        .method("getBrightnessInfo", |_: &Displays, env: &Env| {
            // Nothing keeps the screen from its full brightness, and it has no mode for the sun.
            let (now, no_mode, no_reason, sun) = (brightness(env.vm()), 0, 0, f32::INFINITY);
            let class = "android/hardware/display/BrightnessInfo";
            env.new_object(class, "(FFFIFI)V", (now, 0.0f32, 1.0f32, no_mode, sun, no_reason))
        })
        .method("getMinimumBrightnessCurve", |_: &Displays, env: &Env| {
            let (light, least) = (env.new_array_from(&LIGHT)?, env.new_array_from(&LEAST_BRIGHTNESS)?);
            env.new_object("android/hardware/display/Curve", "([F[F)V", (light, least))
        })
        .method("isUidPresentOnDisplay", |_: &Displays, _: &Env| true)
        .method("isMinimalPostProcessingRequested", |_: &Displays, _: &Env| false)
        .method("registerCallback", |_: &Displays, env: &Env, callback: Ref| listen(env, callback))
        .method("registerCallbackWithEventMask", |_: &Displays, env: &Env, callback: Ref| {
            listen(env, callback)
        })
        // There is no wireless screen.
        .method("getWifiDisplayStatus", |_: &Displays, env: &Env| {
            env.new_object("android/hardware/display/WifiDisplayStatus", "()V", ())
        })
        .method("getOverlaySupport", |_: &Displays, _: &Env| Ref::NULL)
        .build(env)
}
