//! Power, heat and the mode of the user interface.

use std::sync::Arc;

use bareapk_control::Theme;
use bareapk_vm::{Env, Ref, Service, Thrown};

use super::Context;
use crate::session::Session;

/// The screen is on while a session runs, and nothing puts the device to sleep.
pub(super) fn power(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let saver = |_: &(), env: &Env| {
        let builder = env.new_object("android/os/PowerSaveState$Builder", "()V", ())?;
        env.call::<Ref>(builder, "build", "()Landroid/os/PowerSaveState;", ())
    };
    Service::new(context.class, "android/os/Binder", &[context.interface], ())
        .method("isInteractive", |_: &(), _: &Env| true)
        .method("isDisplayInteractive", |_: &(), _: &Env| true)
        .method("isPowerSaveMode", |_: &(), _: &Env| false)
        .method("getPowerSaveState", saver)
        .method("isDeviceIdleMode", |_: &(), _: &Env| false)
        .method("isLightDeviceIdleMode", |_: &(), _: &Env| false)
        .method("isWakeLockLevelSupported", |_: &(), _: &Env| true)
        .method("acquireWakeLock", |_: &(), _: &Env| {})
        .method("releaseWakeLock", |_: &(), _: &Env| {})
        .method("updateWakeLockWorkSource", |_: &(), _: &Env| {})
        .method("userActivity", |_: &(), _: &Env| {})
        .build(env)
}

/// `Temperature.THROTTLING_NONE`: the host cools itself.
pub(super) fn thermal(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    Service::new(context.class, "android/os/Binder", &[context.interface], ())
        .method("getCurrentThermalStatus", |_: &(), _: &Env| 0)
        .method("registerThermalStatusListener", |_: &(), _: &Env| true)
        .method("unregisterThermalStatusListener", |_: &(), _: &Env| true)
        .method("getThermalHeadroom", |_: &(), _: &Env| f32::NAN)
        .build(env)
}

/// `UiModeManager.MODE_NIGHT_NO` and `MODE_NIGHT_YES`.
pub(super) fn ui_mode(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type S = Arc<Session>;
    let night = |s: &S, _: &Env| if s.device.state().theme == Theme::Dark { 2 } else { 1 };
    Service::new(context.class, "android/os/Binder", &[context.interface], context.session.clone())
        .method("getCurrentModeType", |_: &S, _: &Env| 1)
        .method("getNightMode", night)
        .method("getContrast", |_: &S, _: &Env| 0.0f32)
        .method("addCallback", |_: &S, _: &Env| {})
        .build(env)
}
