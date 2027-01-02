//! `ITetheringConnector`: how a phone shares its connection with others. Nobody can connect to this one, so it shares nothing.

use std::sync::Arc;

use bareapk_vm::{Env, Ref, Thrown};

use super::Context;
use super::app_ops::app_ops;
use crate::session::Session;

/// `TetheringManager.TETHER_ERROR_*`.
const NO_ERROR: i32 = 0;
const UNKNOWN_INTERFACE: i32 = 1;
const UNAVAILABLE: i32 = 2;
const INTERNAL_ERROR: i32 = 5;
const MAY_NOT_CHANGE: i32 = 14;
const MAY_NOT_ASK: i32 = 15;
/// A bit for each of `TETHERING_WIFI`, `TETHERING_USB` and `TETHERING_BLUETOOTH`.
const KINDS: i64 = 0b111;

/// The names of interfaces that a phone shares its connection with, as patterns.
const WIFI: [&str; 4] = [r"wlan\d", r"softap\d", r"ap_br_wlan\d", r"ap_br_softap\d"];
const USB: [&str; 2] = [r"usb\d", r"rndis\d"];
const BLUETOOTH: [&str; 1] = ["bt-pan"];

type S = Arc<Session>;

/// Older versions have given these addresses to those who connect: from `192.168.42.2` to `192.168.42.254`, and so on.
fn ranges() -> Vec<String> {
    (42..50).flat_map(|net| [2, 254].map(|host| format!("192.168.{net}.{host}"))).collect()
}

fn configuration(env: &Env) -> Result<Ref, Thrown> {
    let out = env.new_object("android/net/TetheringConfigurationParcel", "()V", ())?;
    let set = |name: &str, values: &[&str]| -> Result<(), Thrown> {
        env.set_field(out, name, env.new_string_array(values)?)
    };
    set("tetherableWifiRegexs", &WIFI)?;
    set("tetherableUsbRegexs", &USB)?;
    set("tetherableBluetoothRegexs", &BLUETOOTH)?;
    let ranges = ranges();
    set("legacyDhcpRanges", &ranges.iter().map(String::as_str).collect::<Vec<_>>())?;
    set("provisioningApp", &[])?;
    env.set_field(out, "provisioningAppNoUi", env.new_string("")?)?;
    Ok(out)
}

/// `TetherStatesParcel` with nothing in it.
fn states(env: &Env) -> Result<Ref, Thrown> {
    let out = env.new_object("android/net/TetherStatesParcel", "()V", ())?;
    let class = env.find_class("android/net/TetheringInterface")?;
    for name in ["availableList", "erroredIfaceList", "localOnlyList", "tetheredList"] {
        env.set_field(out, name, env.new_object_array(class, 0)?)?;
    }
    env.set_field(out, "lastErrorList", env.new_array::<i32>(0)?)?;
    Ok(out)
}

/// Tells a new listener the state. `TetheringManager` registers one of its own when it is made and waits for this answer with the thread
/// that asks it for anything. That can be the main thread, so the answer comes before the method returns.
fn listen(s: &S, env: &Env, callback: Ref) -> Result<(), Thrown> {
    if !s.may("android.permission.ACCESS_NETWORK_STATE") {
        return env.call(callback, "onCallbackStopped", "(I)V", (MAY_NOT_ASK,));
    }
    let out = env.new_object("android/net/TetheringCallbackStartedParcel", "()V", ())?;
    env.set_field(out, "supportedTypes", KINDS)?;
    env.set_field(out, "config", configuration(env)?)?;
    env.set_field(out, "states", states(env)?)?;
    env.set_field(out, "tetheredClients", env.new_object("java/util/ArrayList", "()V", ())?)?;
    env.call(callback, "onCallbackStarted", "(Landroid/net/TetheringCallbackStartedParcel;)V", (out,))
}

/// Answers with `result`, or refuses an app that may not change settings of the system.
fn answer(env: &Env, listener: Ref, result: i32) -> Result<(), Thrown> {
    let may = app_ops(env).allows(env, "android:write_settings")?;
    env.call(listener, "onResult", "(I)V", (if may { result } else { MAY_NOT_CHANGE },))
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    context
        .service(context.session.clone())
        .method("registerTetheringEventCallback", |s: &S, env: &Env, callback: Ref, _: Ref| {
            listen(s, env, callback)
        })
        .method("unregisterTetheringEventCallback", |_: &S, _: &Env| {})
        .method("isTetheringSupported", |_: &S, env: &Env, _: Ref, _: Ref, to: Ref| answer(env, to, NO_ERROR))
        .method("startTethering", |_: &S, env: &Env, _: Ref, _: Ref, _: Ref, to: Ref| {
            answer(env, to, INTERNAL_ERROR)
        })
        .method("stopTethering", |_: &S, env: &Env, _kind: i32, _: Ref, _: Ref, to: Ref| {
            answer(env, to, NO_ERROR)
        })
        .method("stopAllTethering", |_: &S, env: &Env, _: Ref, _: Ref, to: Ref| answer(env, to, NO_ERROR))
        .method("tether", |_: &S, env: &Env, _: Ref, _: Ref, _: Ref, to: Ref| {
            answer(env, to, UNKNOWN_INTERFACE)
        })
        .method("untether", |_: &S, env: &Env, _: Ref, _: Ref, _: Ref, to: Ref| {
            answer(env, to, UNKNOWN_INTERFACE)
        })
        .method("setUsbTethering", |_: &S, env: &Env, _on: bool, _: Ref, _: Ref, to: Ref| {
            answer(env, to, UNAVAILABLE)
        })
        // Only parts of the system may do these two.
        .method("setPreferTestNetworks", |_: &S, env: &Env, _on: bool, to: Ref| -> Result<(), Thrown> {
            env.call(to, "onResult", "(I)V", (MAY_NOT_CHANGE,))
        })
        .method(
            "requestLatestTetheringEntitlementResult",
            |_: &S, env: &Env, _kind: i32, receiver: Ref| -> Result<(), Thrown> {
                env.call(receiver, "send", "(ILandroid/os/Bundle;)V", (MAY_NOT_CHANGE, Ref::NULL))
            },
        )
        .build(env)
}
