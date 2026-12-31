//! `IDisplayManager`: the screen of the device, and the displays that the app makes for itself.

mod extra;

use std::sync::Arc;

use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::Context;
use super::activity::sleep;
use crate::device::State;
use crate::java;
use crate::session::Session;
use extra::extras;
pub(crate) use extra::{show, state_of};

pub(crate) const DEFAULT_DISPLAY: i32 = 0;
/// `DisplayManagerGlobal.EVENT_DISPLAY_*`.
const EVENT_ADDED: i32 = 1;
const EVENT_CHANGED: i32 = 2;
const EVENT_REMOVED: i32 = 3;
const TYPE_INTERNAL: i32 = 1;
const STATE_OFF: i32 = 1;
const STATE_ON: i32 = 2;
/// `FLAG_SUPPORTS_PROTECTED_BUFFERS`, `FLAG_SECURE`, `FLAG_TRUSTED`.
const FLAGS: i32 = 1 | 2 | 1 << 7;
/// `ColorSpace.Named.SRGB`.
const SRGB: i32 = 0;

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
    float("physicalXDpi", state.display.density as f32)?;
    float("physicalYDpi", state.display.density as f32)?;
    int("rotation", state.rotation())?;
    int("modeId", 1)?;
    int("defaultModeId", 1)?;
    let rate = state.display.refresh_rate;
    java::set_known(env, out, "renderFrameRate", rate)?;
    let (native_width, native_height) = (state.display.width as i32, state.display.height as i32);
    let mode = java::array(env, "android/view/Display$Mode", [()], |()| {
        env.new_object("android/view/Display$Mode", "(IIIF)V", (1, native_width, native_height, rate))
    })?;
    env.set_field(out, "supportedModes", mode)?;
    env.set_field(out, "supportedColorModes", env.new_array_from(&[0i32])?)?;
    env.set_field(out, "presentationDeadlineNanos", (1e9 / f64::from(rate)) as i64)?;
    float("brightnessMinimum", 0.0)?;
    float("brightnessMaximum", 1.0)?;
    float("brightnessDefault", 0.5)?;
    Ok(out)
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
struct Listeners(Mutex<Vec<Arc<Global>>>);

fn listen(env: &Env, callback: Ref) {
    env.vm().extension::<Listeners>().0.lock().push(Arc::new(env.global(callback)));
}

/// Tells the app that the screen has another size or rotation.
pub(crate) fn changed(env: &Env) -> Result<(), Thrown> {
    tell(env, DEFAULT_DISPLAY, EVENT_CHANGED)
}

fn tell(env: &Env, display: i32, event: i32) -> Result<(), Thrown> {
    let all = env.vm().extension::<Listeners>().0.lock().clone();
    all.iter().try_for_each(|callback| {
        env.call(callback.get(env), "onDisplayEvent", "(II)V", (display, event))
    })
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
        .method("getPreferredWideGamutColorSpaceId", |_: &Displays, _: &Env| SRGB)
        .method("getBrightness", |_: &Displays, _: &Env| 0.5f32)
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
