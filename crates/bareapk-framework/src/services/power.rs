//! Power and heat.

use std::sync::{Arc, OnceLock};

use bareapk_vm::{Env, Ref, Thrown};

use super::Context;
use super::activity::sleep;
use super::awake::Locks;
use super::enabled::Enabled;
use super::idle::is_idle;
use crate::kept;
use crate::phone::battery;
use crate::session::Session;

fn is_on(_: &Locks, env: &Env) -> bool {
    !sleep::is_asleep(env.vm())
}

/// The screen stays on until somebody turns it off.
pub(super) fn power(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let (session, own) = (context.session.clone(), context.session.clone());
    let saver = move |_: &Locks, env: &Env| {
        let builder = env.new_object("android/os/PowerSaveState$Builder", "()V", ())?;
        let is_on = battery::is_power_save(&session.device);
        for name in ["setBatterySaverEnabled", "setGlobalBatterySaverEnabled"] {
            env.call::<Ref>(builder, name, "(Z)Landroid/os/PowerSaveState$Builder;", (is_on,))?;
        }
        env.call::<Ref>(builder, "build", "()Landroid/os/PowerSaveState;", ())
    };
    context
        .service(Locks::default())
        .method("isInteractive", is_on)
        .method("isDisplayInteractive", is_on)
        .method("isPowerSaveMode", move |_: &Locks, _: &Env| battery::is_power_save(&own.device))
        // `PowerManager.POWER_SAVE_MODE_TRIGGER_PERCENTAGE`.
        .method("getPowerSaveModeTrigger", |_: &Locks, _: &Env| 0)
        .method("getBatteryDischargePrediction", |_: &Locks, _: &Env| Ref::NULL)
        .method("getPowerSaveState", saver)
        .method("isDeviceIdleMode", |_: &Locks, env: &Env| is_idle(env.vm()))
        .method("isLightDeviceIdleMode", |_: &Locks, _: &Env| false)
        .method("isWakeLockLevelSupported", |_: &Locks, _: &Env| true)
        .method("acquireWakeLock", Locks::acquire)
        .method("updateWakeLockCallback", Locks::listen)
        .method("releaseWakeLock", Locks::release)
        .method("updateWakeLockWorkSource", |_: &Locks, _: &Env| {})
        .method("userActivity", |_: &Locks, _: &Env| {})
        .build(env)
}

/// Nothing stops an app here to save power. But apps ask a person to allow them this, and they hear what the person said.
#[derive(Default)]
struct Slot(OnceLock<Enabled>);

fn unlimited<R>(env: &Env, run: impl FnOnce(&Enabled) -> R) -> R {
    let file = || crate::session::session(env).options.profile.join("unlimited.json");
    run(kept::slot(&env.vm().extension::<Slot>().0, file, Enabled::new))
}

/// If a person lets a package run in the background without limits.
pub(crate) fn is_unlimited(env: &Env, package: &str) -> bool {
    unlimited(env, |all| all.has(package))
}

pub(crate) fn set_unlimited(env: &Env, package: &str, on: bool) {
    unlimited(env, |all| all.set(package, on));
}

pub(super) fn idle(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let is_listed = |_: &(), env: &Env, package: Option<String>| {
        package.is_some_and(|package| is_unlimited(env, &package))
    };
    context
        .service(())
        .method("isPowerSaveWhitelistApp", is_listed)
        .method("isPowerSaveWhitelistExceptIdleApp", is_listed)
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

pub(super) fn battery(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type S = Arc<Session>;
    let property = |s: &S, env: &Env, id: i32, out: Ref| -> Result<i32, Thrown> {
        // The caller gives its app the value for "not supported".
        let Some(value) = battery::property(&s.device, id) else { return Ok(-1) };
        env.call::<()>(out, "setLong", "(J)V", (value,))?;
        Ok(0)
    };
    context
        .service(context.session.clone())
        .method("getProperty", property)
        .method("scheduleUpdate", |_: &S, _: &Env| {})
        .build(env)
}
