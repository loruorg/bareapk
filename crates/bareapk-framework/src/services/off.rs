//! Hardware that the phone has by the option `device.features`, and that this computer does not have. Its services are there and say
//! what those of a phone say whose owner has switched it off, so an app goes on without it.

use bareapk_vm::{Env, Ref, Thrown, Value};

use super::{Context, object, publish};
use crate::callback::binder;
use crate::java;

/// The feature that brings a service. None for a service that needs none.
pub(super) fn feature_of(name: &str) -> Option<&'static str> {
    Some(match name {
        "consumer_ir" => "android.hardware.consumerir",
        "nfc" => "android.hardware.nfc",
        "virtualdevice" => "android.software.companion_device_setup",
        "wifiaware" => "android.hardware.wifi.aware",
        "wifip2p" => "android.hardware.wifi.direct",
        "wifirtt" => "android.hardware.wifi.rtt",
        _ => return None,
    })
}

fn no(_: &(), _: &Env) {}
fn never(_: &(), _: &Env) -> bool {
    false
}
fn nothing(_: &(), _: &Env) -> Ref {
    Ref::NULL
}

/// An interface that answers each question with no.
fn silent(env: &Env, name: &str, interface: &str) -> Result<Ref, Thrown> {
    let class = format!("com/android/internal/service/{name}");
    let made = object(env, &class, interface, ()).otherwise(java::empty).build(env)?;
    publish(env, made, interface)
}

/// `NfcAdapter` is there and not enabled.
pub(super) fn nfc(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    /// `NfcAdapter.STATE_OFF`.
    const OFF: i32 = 1;
    context
        .service(())
        .method("getState", |_: &(), _: &Env| OFF)
        .method("getNfcTagInterface", |_: &(), env: &Env| silent(env, "nfc_tag", "android/nfc/INfcTag"))
        .method("getNfcCardEmulationInterface", |_: &(), env: &Env| {
            silent(env, "nfc_cards", "android/nfc/INfcCardEmulation")
        })
        .method("getNfcFCardEmulationInterface", |_: &(), env: &Env| {
            silent(env, "nfc_f_cards", "android/nfc/INfcFCardEmulation")
        })
        .method("enable", never)
        .method("disable", never)
        .method("ignore", never)
        .method("isNfcSecureEnabled", never)
        .method("deviceSupportsNfcSecure", never)
        .method("isControllerAlwaysOnSupported", never)
        .method("isTagIntentAppPreferenceSupported", never)
        .method("getNfcAntennaInfo", nothing)
        .method("setForegroundDispatch", no)
        .method("setAppCallback", no)
        .method("setReaderMode", no)
        .build(env)
}

/// A light that nobody sees. A phone does not know either if something has heard it.
pub(super) fn infrared(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    /// The lowest and the highest frequency in Hz.
    const RANGE: [i32; 2] = [30_000, 60_000];
    context
        .service(())
        .method("hasIrEmitter", |_: &(), _: &Env| true)
        .method("getCarrierFrequencies", |_: &(), env: &Env| env.new_array_from(&RANGE))
        .method("transmit", no)
        .build(env)
}

pub(super) fn wifi_aware(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    /// `NanStatusType.INTERNAL_FAILURE`.
    const FAILED: i32 = 1;
    context
        .service(())
        .method("isUsageEnabled", never)
        .method("isDeviceAttached", never)
        .method("getCharacteristics", nothing)
        .method("getAvailableAwareResources", nothing)
        .method("connect", |_: &(), env: &Env, _binder: Ref, _package: Ref, _feature: Ref, callback: Ref| {
            env.call::<()>(callback, "onConnectFail", "(I)V", (FAILED,))
        })
        .build(env)
}

pub(super) fn wifi_ranging(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    /// `RangingResultCallback.STATUS_CODE_FAIL_RTT_NOT_AVAILABLE`.
    const NOT_AVAILABLE: i32 = 2;
    context
        .service(())
        .method("isAvailable", never)
        .method("getRttCharacteristics", |_: &(), env: &Env| env.new_object("android/os/Bundle", "()V", ()))
        .method(
            "startRanging",
            |_: &(),
             env: &Env,
             _binder: Ref,
             _package: Ref,
             _feature: Ref,
             _source: Ref,
             _request: Ref,
             callback: Ref| {
                env.call::<()>(callback, "onRangingFailure", "(I)V", (NOT_AVAILABLE,))
            },
        )
        .method("cancelRanging", no)
        .build(env)
}

/// The screens of other devices on which apps of the phone could run. There are none.
pub(super) fn virtual_devices(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    fn zero(_: &(), _: &Env) -> i32 {
        0
    }
    context
        .service(())
        .method("getVirtualDevices", |_: &(), env: &Env| env.new_object("java/util/ArrayList", "()V", ()))
        .method("isValidVirtualDeviceId", never)
        // The phone itself, which has the usual rules for all.
        .method("getDeviceIdForDisplayId", zero)
        .method("getDevicePolicy", zero)
        .method("getAudioPlaybackSessionId", zero)
        .method("getAudioRecordingSessionId", zero)
        .method("playSoundEffect", no)
        .build(env)
}

/// `WifiP2pManager`. It sends messages to the service and waits for the answer to each one.
pub(super) fn wifi_direct(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    context
        .service(())
        .method("getMessenger", |_: &(), env: &Env| messenger(env))
        .method("getP2pStateMachineMessenger", |_: &(), env: &Env| messenger(env))
        .method("getSupportedFeatures", |_: &(), _: &Env| 0i64)
        .method("close", no)
        .build(env)
}

fn messenger(env: &Env) -> Result<Ref, Thrown> {
    let target = binder(env, "android/os/IMessenger", |env, call| {
        if &*call.method().name() == "send" {
            answer(env, call.get(env, 0)?)?;
        }
        Ok(Value::Void)
    })?;
    env.new_object("android/os/Messenger", "(Landroid/os/IBinder;)V", (target,))
}

/// What a message of `WifiP2pManager` gets back while Wi-Fi Direct is off.
#[derive(Debug, PartialEq, Eq)]
enum Reply {
    /// The number of the answer, and a number in it.
    Number(i32, i32),
    /// The number of the answer, and the class of an empty object in it. None for null.
    Object(i32, Option<&'static str>),
}

/// The reply to a message by its number, without `Protocol.BASE_WIFI_P2P_MANAGER`.
fn reply(number: i32) -> Option<Reply> {
    /// `WifiP2pManager.BUSY`, which a phone answers as long as it is off.
    const BUSY: i32 = 2;
    /// `WIFI_P2P_STATE_DISABLED`, `WIFI_P2P_DISCOVERY_STOPPED` and `WIFI_P2P_LISTEN_STOPPED`.
    const OFF: i32 = 1;
    Some(match number {
        19 => Reply::Object(20, Some("android/net/wifi/p2p/WifiP2pDeviceList")),
        21 => Reply::Object(22, Some("android/net/wifi/p2p/WifiP2pInfo")),
        57 => Reply::Object(58, Some("android/net/wifi/p2p/WifiP2pGroupList")),
        // The group, the peer of now, the network and the device itself.
        23 | 85 | 94 | 97 => Reply::Object(number + 1, None),
        90 | 92 => Reply::Number(number + 1, OFF),
        116 => Reply::Number(118, OFF),
        // Orders have a number, then one for a failure and one for success.
        1..=16 if number % 3 == 1 => Reply::Number(number + 1, BUSY),
        28..=46 if number % 3 == 1 => Reply::Number(number + 1, BUSY),
        51 | 54 | 59 | 62 | 65 | 68 | 71 | 82 | 87 | 99 | 107 | 110 | 113 => Reply::Number(number + 1, BUSY),
        _ => return None,
    })
}

fn answer(env: &Env, message: Ref) -> Result<(), Thrown> {
    const BASE: i32 = 0x2_2000;
    let to: Ref = env.field(message, "replyTo")?;
    let number: i32 = env.field(message, "what")?;
    let Some(reply) = reply(number - BASE).filter(|_| !to.is_null()) else { return Ok(()) };
    let out: Ref = env.call_static("android/os/Message", "obtain", "()Landroid/os/Message;", ())?;
    // By this number the manager finds the listener.
    env.set_field(out, "arg2", env.field::<i32>(message, "arg2")?)?;
    match reply {
        Reply::Number(what, value) => {
            env.set_field(out, "what", BASE + what)?;
            env.set_field(out, "arg1", value)?;
        }
        Reply::Object(what, class) => {
            env.set_field(out, "what", BASE + what)?;
            if let Some(class) = class {
                env.set_field(out, "obj", env.new_object(class, "()V", ())?)?;
            }
        }
    }
    env.call(to, "send", "(Landroid/os/Message;)V", (out,))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_message_of_wifi_direct_has_its_answer() {
        // DISCOVER_PEERS, CONNECT, DISCOVER_SERVICES and SET_VENDOR_ELEMENTS fail, each with its own number.
        for number in [1, 7, 46, 113] {
            assert_eq!(reply(number), Some(Reply::Number(number + 1, 2)));
        }
        assert_eq!(reply(19), Some(Reply::Object(20, Some("android/net/wifi/p2p/WifiP2pDeviceList"))));
        assert_eq!(reply(90), Some(Reply::Number(91, 1)));
        // An answer gets none.
        assert_eq!((reply(2), reply(20), reply(29)), (None, None, None));
    }
}
