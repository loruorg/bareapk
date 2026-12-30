//! Power, heat and the mode of the user interface.

use std::sync::Arc;

use bareapk_control::Theme;
use bareapk_vm::{Env, Ref, Thrown};

use super::Context;
use crate::session::Session;

/// The screen is on while a session runs, and nothing puts the device to sleep.
pub(super) fn power(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let saver = |_: &(), env: &Env| {
        let builder = env.new_object("android/os/PowerSaveState$Builder", "()V", ())?;
        env.call::<Ref>(builder, "build", "()Landroid/os/PowerSaveState;", ())
    };
    context
        .service(())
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
    context
        .service(())
        .method("getCurrentThermalStatus", |_: &(), _: &Env| 0)
        .method("registerThermalStatusListener", |_: &(), _: &Env| true)
        .method("unregisterThermalStatusListener", |_: &(), _: &Env| true)
        .method("getThermalHeadroom", |_: &(), _: &Env| f32::NAN)
        .build(env)
}

/// `UiModeManager.MODE_NIGHT_NO` and `MODE_NIGHT_YES`.
pub(super) fn ui_mode(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type S = Arc<Session>;
    let night = |s: &S, _: &Env| if s.device.state().is_dark() { 2 } else { 1 };
    // 1 and 2 are light and dark for this app. Any other number takes its wish back.
    let own = |_: &S, env: &Env, mode: i32| {
        let wish = match mode {
            1 => Some(Theme::Light),
            2 => Some(Theme::Dark),
            _ => None,
        };
        super::activity::stack(env).change_device(env, |state| state.app_theme = wish)
    };
    context
        .service(context.session.clone())
        .method("getCurrentModeType", |_: &S, _: &Env| 1)
        .method("getNightMode", night)
        .method("setApplicationNightMode", own)
        .method("getContrast", |_: &S, _: &Env| 0.0f32)
        .method("addCallback", |_: &S, _: &Env| {})
        .build(env)
}

/// `BatteryManager.BATTERY_PROPERTY_*`: capacity in percent and the state. The others are for makers of phones.
const CAPACITY: i32 = 4;
const STATUS: i32 = 6;
/// `BatteryManager.BATTERY_STATUS_*`.
const CHARGING: i64 = 2;
const DISCHARGING: i64 = 3;
const FULL: i64 = 5;

pub(super) fn battery(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type S = Arc<Session>;
    let property = |s: &S, env: &Env, id: i32, out: Ref| -> Result<i32, Thrown> {
        let state = s.device.state();
        let value = match (id, state.charging) {
            (CAPACITY, _) => state.battery_percent.into(),
            (STATUS, true) if state.battery_percent == 100 => FULL,
            (STATUS, true) => CHARGING,
            (STATUS, false) => DISCHARGING,
            // The caller gives its app the value for "not supported".
            _ => return Ok(-1),
        };
        env.call::<()>(out, "setLong", "(J)V", (value,))?;
        Ok(0)
    };
    context
        .service(context.session.clone())
        .method("getProperty", property)
        .method("scheduleUpdate", |_: &S, _: &Env| {})
        .build(env)
}
