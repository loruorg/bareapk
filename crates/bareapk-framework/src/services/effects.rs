//! What some settings do at once, as test tools set them: the size of texts, the speed of animations, and how the screen is
//! turned.

use bareapk_control::Orientation;
use bareapk_vm::{Env, Ref, Thrown};

use super::activity::stack;
use super::provider::settings;
use crate::natives::os::looper;
use crate::session::{Session, session};

const TEXT: &str = "font_scale";
const FOLLOWS_HOLDER: &str = "accelerometer_rotation";
const TURNED: &str = "user_rotation";
/// The sizes that the settings of a phone offer are between these.
const SIZES: std::ops::RangeInclusive<f32> = 0.25..=5.0;

/// The settings for animations of windows, of activities and of views, in the order of `IWindowManager`.
pub(super) const SPEEDS: [&str; 3] =
    ["window_animation_scale", "transition_animation_scale", "animator_duration_scale"];

fn number(env: &Env, table: &str, name: &str) -> Option<f32> {
    settings::of(env.vm())?.get(table, name)?.trim().parse().ok().filter(|n: &f32| n.is_finite())
}

/// How long an animation of a kind takes, as a factor. 0 is none.
pub(super) fn speed(env: &Env, kind: i32) -> f32 {
    let name = usize::try_from(kind).ok().and_then(|kind| SPEEDS.get(kind));
    name.and_then(|name| number(env, "global", name)).filter(|n| *n >= 0.0).unwrap_or(1.0)
}

pub(super) fn set_speed(env: &Env, kind: i32, factor: f32) -> Result<(), Thrown> {
    let Some(name) = usize::try_from(kind).ok().and_then(|kind| SPEEDS.get(kind)) else { return Ok(()) };
    if let Some(settings) = settings::of(env.vm()) {
        settings.set("global", name, Some(&factor.to_string()));
    }
    settings::changed(env, "global", name)
}

fn text_size(env: &Env) -> f32 {
    number(env, "system", TEXT).unwrap_or(1.0).clamp(*SIZES.start(), *SIZES.end())
}

/// The way that the screen is turned when it does not follow the person who holds it.
fn turned(env: &Env) -> Option<Orientation> {
    if number(env, "system", FOLLOWS_HOLDER) != Some(0.0) {
        return None;
    }
    // `Surface.ROTATION_*`.
    match number(env, "system", TURNED)? as i32 {
        0 => Some(Orientation::Portrait),
        1 => Some(Orientation::Landscape),
        2 => Some(Orientation::ReversePortrait),
        3 => Some(Orientation::ReverseLandscape),
        _ => None,
    }
}

/// Gives a new process the device as the settings of earlier ones left it.
pub(super) fn start(env: &Env, session: &Session) {
    let (size, orientation) = (text_size(env), turned(env));
    if size != session.device.state().font_scale || orientation.is_some() {
        session.device.change(|state| {
            state.font_scale = size;
            state.orientation = orientation.unwrap_or(state.orientation);
        });
    }
}

/// A setting has another value.
pub(super) fn follow(env: &Env, table: &str, name: &str) {
    // There is one device, and the first process changes it for all.
    if matches!((table, name), ("system", TEXT | FOLLOWS_HOLDER | TURNED)) && session(env).other().is_some() {
        return;
    }
    let act: fn(&Env) -> Result<(), Thrown> = match (table, name) {
        ("system", TEXT) => |env| {
            let size = text_size(env);
            stack(env).change_device(env, |state| state.font_scale = size)
        },
        ("system", FOLLOWS_HOLDER | TURNED) => |env| {
            let Some(orientation) = turned(env) else { return Ok(()) };
            stack(env).change_device(env, |state| state.orientation = orientation)
        },
        ("secure", super::ui_mode::CONTRAST) => super::ui_mode::contrast_changed,
        ("global", "animator_duration_scale") => |env| {
            const CLASS: &str = "android/animation/ValueAnimator";
            env.call_static::<()>(CLASS, "setDurationScale", "(F)V", (speed(env, 2),))
        },
        _ => return,
    };
    if let Some(main) = looper::main(env.vm()) {
        main.post(act);
    }
}

/// `IWindowManager.getAnimationScales`.
pub(super) fn speeds(env: &Env) -> Result<Ref, Thrown> {
    env.new_array_from(&[speed(env, 0), speed(env, 1), speed(env, 2)])
}
