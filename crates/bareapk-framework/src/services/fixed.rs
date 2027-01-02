//! Services whose answers never change on this device, because it has nothing behind them.

use bareapk_os::abi::CLOCK_BOOTTIME;
use bareapk_vm::{Env, Ref, Service, Thrown};

use crate::java;
use crate::phone::features;
use crate::session::session;

fn no(_: &(), _: &Env) {}
fn nothing(_: &(), _: &Env) -> Ref {
    Ref::NULL
}
fn never(_: &(), _: &Env) -> bool {
    false
}

/// `StatusBarManager.TILE_ADD_REQUEST_RESULT_TILE_ALREADY_ADDED`.
const TILE_ALREADY_ADDED: i32 = 1;

/// Tells an `IResultReceiver`, for which the app waits, that there is nothing.
fn no_result(_: &(), env: &Env, to: Ref) -> Result<(), Thrown> {
    env.call(to, "send", "(ILandroid/os/Bundle;)V", (0, Ref::NULL))
}

/// `UsageStatsManager.STANDBY_BUCKET_ACTIVE`: a person uses the app.
const ACTIVE_BUCKET: i32 = 10;
const NO_WALLPAPER: i32 = -1;

/// The size that a wallpaper would need to fill the screen in each orientation.
fn long_side(env: &Env) -> i32 {
    let (width, height) = session(env).device.state().size();
    width.max(height)
}

/// `PersistableBundle` with the values of the platform for a carrier that says nothing.
fn usual_carrier(env: &Env) -> Result<Ref, Thrown> {
    let class = "android/telephony/CarrierConfigManager";
    env.call_static(class, "getDefaultConfig", "()Landroid/os/PersistableBundle;", ())
}

/// A `PersistableBundle` with only these keys of another one.
fn some_of(env: &Env, all: Ref, keys: Ref) -> Result<Ref, Thrown> {
    let out = env.new_object("android/os/PersistableBundle", "()V", ())?;
    for key in java::strings(env, keys)? {
        let key = env.new_string(&key)?;
        let value: Ref = env.call(all, "get", "(Ljava/lang/String;)Ljava/lang/Object;", (key,))?;
        if !value.is_null() {
            env.call::<()>(out, "putObject", "(Ljava/lang/String;Ljava/lang/Object;)V", (key, value))?;
        }
    }
    Ok(out)
}

/// `SpeechRecognizer.ERROR_CLIENT`.
const NO_RECOGNIZER: i32 = 5;
/// `GameManager.GAME_MODE_STANDARD`.
const STANDARD_GAME: i32 = 1;

/// Nothing here knows what a text means. A view waits for the answer after each long press, so it gets this one at once.
fn no_idea(_: &(), env: &Env, _session: Ref, _request: Ref, callback: Ref) -> Result<(), Thrown> {
    if callback.is_null() { Ok(()) } else { env.call(callback, "onFailure", "()V", ()) }
}

/// `FingerprintManager.FINGERPRINT_ERROR_HW_NOT_PRESENT` and `FINGERPRINT_ERROR_NO_FINGERPRINTS`.
const NO_HARDWARE: i32 = 12;
const NO_FINGER: i32 = 11;

/// If the phone has a sensor for fingers. Nobody has shown it one.
fn has_sensor(env: &Env) -> bool {
    features::names(&session(env).device.phone(), features::FINGERPRINT)
}

/// The time that the network has told the phone, or null without a network. Its clock is right by that.
fn network_time(env: &Env) -> Result<Ref, Thrown> {
    let os = env.vm().os();
    if !super::network::is_online(os) {
        return Ok(Ref::NULL);
    }
    let since_start = os.clock_gettime(CLOCK_BOOTTIME).unwrap_or_default() / 1_000_000;
    env.new_object("android/app/time/UnixEpochTime", "(JJ)V", (since_start, os.wall_millis()))
}

/// What can be folded and how it is now. A phone that cannot has one state, whose number is 0.
fn device_state(env: &Env) -> Result<Ref, Thrown> {
    let all = env.new_array::<i32>(1)?;
    env.new_object("android/hardware/devicestate/DeviceStateInfo", "([III)V", (all, 0, 0))
}

/// Gives a service its fixed answers. All its other calls are counted as missing.
pub(super) fn fill(name: &str, service: Service<()>) -> Service<()> {
    match name {
        "voiceinteraction" => service.method("notifyActivityEventChanged", no),
        "device_state" => service.method("getDeviceStateInfo", |_: &(), env: &Env| device_state(env)).method(
            "registerCallback",
            |_: &(), env: &Env, callback: Ref| {
                let types = "(Landroid/hardware/devicestate/DeviceStateInfo;)V";
                env.call::<()>(callback, "onDeviceStateInfoChanged", types, (device_state(env)?,))
            },
        ),
        "time_detector" => service.method("latestNetworkTime", |_: &(), env: &Env| network_time(env)),
        "network_management" => service.method("setUidCleartextNetworkPolicy", no),
        "textclassification" => service
            .method("onSuggestSelection", no_idea)
            .method("onClassifyText", no_idea)
            .method("onGenerateLinks", no_idea)
            .method("onDetectLanguage", no_idea)
            .method("onSuggestConversationActions", no_idea)
            .method("onSelectionEvent", no)
            .method("onTextClassifierEvent", no)
            .method("onCreateTextClassificationSession", no)
            .method("onDestroyTextClassificationSession", no),
        "content_capture" => service
            .method("registerContentCaptureOptionsCallback", no)
            .method("getServiceComponentName", no_result)
            .method("getServiceSettingsActivity", no_result)
            .method("isContentCaptureFeatureEnabled", no_result),
        "game" => service
            .method("isAngleEnabled", never)
            .method("notifyGraphicsEnvironmentSetup", no)
            .method("getGameMode", |_: &(), _: &Env| STANDARD_GAME)
            .method("setGameState", no),
        "textservices" => service
            .method("getCurrentSpellChecker", nothing)
            .method("getCurrentSpellCheckerSubtype", nothing)
            .method("getEnabledSpellCheckers", |_: &(), env: &Env| {
                java::array(env, "android/view/textservice/SpellCheckerInfo", [(); 0], |()| Ok(Ref::NULL))
            })
            .method("isSpellCheckerEnabled", never),
        // A device without a card has the usual values.
        "carrier_config" => service
            .method("getConfigForSubIdWithFeature", |_: &(), env: &Env| usual_carrier(env))
            .method(
                "getConfigSubsetForSubIdWithFeature",
                |_: &(), env: &Env, _card: i32, _package: Ref, _feature: Ref, keys: Ref| {
                    some_of(env, usual_carrier(env)?, keys)
                },
            )
            .method("getDefaultCarrierServicePackageName", |_: &(), _: &Env| ""),
        "usagestats" => service
            .method("getAppStandbyBucket", |_: &(), _: &Env| ACTIVE_BUCKET)
            .method("isAppInactive", never)
            .method("isAppStandbyEnabled", never)
            // What an app without the right to see the use of others gets. The platform makes empty lists of it.
            .method("queryUsageStats", nothing)
            .method("queryConfigurationStats", nothing)
            .method("queryEventStats", nothing)
            .method("queryEvents", nothing)
            .method("queryEventsForPackage", nothing),
        // This device cannot vibrate.
        "vibrator_manager" => service
            .method("getVibratorIds", |_: &(), env: &Env| env.new_array::<i32>(0))
            .method("getVibratorInfo", nothing)
            .method("vibrate", no)
            .method("cancelVibrate", no),
        // Nothing here understands speech. An app that did not ask before hears it now.
        "speech_recognition" => service.method(
            "createSession",
            |_: &(), env: &Env, _name: Ref, _client: Ref, _on_device: bool, callback: Ref| {
                env.call::<()>(callback, "onError", "(I)V", (NO_RECOGNIZER,))
            },
        ),
        "restrictions" => service
            .method("getApplicationRestrictions", |_: &(), env: &Env| {
                env.new_object("android/os/Bundle", "()V", ())
            })
            .method("hasRestrictionsProvider", never),
        "usb" => service
            .method("getDeviceList", no)
            .method("getCurrentAccessory", nothing)
            .method("getPorts", |_: &(), env: &Env| env.new_object("java/util/ArrayList", "()V", ())),
        "fingerprint" => service
            .method("authenticate", |_: &(), env: &Env, _token: Ref, _operation: i64, receiver: Ref| {
                let error = if has_sensor(env) { NO_FINGER } else { NO_HARDWARE };
                env.call::<()>(receiver, "onError", "(II)V", (error, 0))?;
                Ok::<_, Thrown>(0i64)
            })
            .method("isHardwareDetected", |_: &(), env: &Env| has_sensor(env))
            .method("isHardwareDetectedDeprecated", |_: &(), env: &Env| has_sensor(env))
            .method("hasEnrolledFingerprints", never)
            .method("hasEnrolledFingerprintsDeprecated", never),
        "wallpaper" => service
            .method("isWallpaperSupported", never)
            .method("getWidthHint", |_: &(), env: &Env| long_side(env))
            .method("getHeightHint", |_: &(), env: &Env| long_side(env))
            .method("getWallpaperIdForUser", |_: &(), _: &Env| NO_WALLPAPER)
            .method("setDimensionHints", no)
            .method("setDisplayPadding", no)
            .method("isSetWallpaperAllowed", never)
            .method("getWallpaperInfo", nothing)
            .method("getWallpaperInfoWithFlags", nothing)
            .method("getWallpaperColors", nothing)
            .method("registerWallpaperColorsCallback", no)
            .method("unregisterWallpaperColorsCallback", no),
        // The data of an app is a folder that its user can copy.
        "backup" => service
            .method("dataChanged", no)
            .method("dataChangedForUser", no)
            .method("isBackupEnabled", never)
            .method("isBackupEnabledForUser", never)
            .method("isBackupServiceActive", never),
        // An app is alone here, so there is nothing to route. The screen that asks a person says so.
        "vpn_management" => service
            .method("prepareVpn", never)
            .method("establishVpn", nothing)
            .method("getAlwaysOnVpnPackage", nothing)
            .method("isAlwaysOnVpnPackageSupported", never)
            .method("isCallerCurrentAlwaysOnVpnApp", never)
            .method("isCallerCurrentAlwaysOnVpnLockdownApp", never)
            .method("isVpnLockdownEnabled", never),
        "trust" => service
            .method("isDeviceLocked", never)
            .method("isDeviceSecure", |_: &(), env: &Env| super::lock::lock(env).is_set()),
        "midi" => service
            .method("getDevices", |_: &(), env: &Env| {
                env.new_object_array(env.find_class("android/media/midi/MidiDeviceInfo")?, 0)
            })
            .method("registerListener", no)
            .method("unregisterListener", no),
        "country_detector" => service.method("addCountryListener", no).method("removeCountryListener", no),
        "statusbar" => service
            .method("requestTileServiceListeningState", |_: &(), env: &Env, name: Ref| {
                super::tiles::tiles(env).listen_again(env, name)
            })
            // The settings show the tiles of an app from the start.
            .method(
                "requestAddTile",
                |_: &(), env: &Env, _name: Ref, _label: Ref, _icon: Ref, _user: i32, callback: Ref| {
                    env.call::<()>(callback, "onTileRequest", "(I)V", (TILE_ALREADY_ADDED,))
                },
            )
            // There is no panel that covers the app.
            .method("togglePanel", no)
            .method("collapsePanels", no),
        // Numbers of sessions whose statistics nobody reads.
        "media_metrics" => service
            .method("getPlaybackSessionId", |_: &(), _: &Env| "playback")
            .method("getRecordingSessionId", |_: &(), _: &Env| "recording")
            .method("getTranscodingSessionId", |_: &(), _: &Env| "transcoding")
            .method("getEditingSessionId", |_: &(), _: &Env| "editing")
            .method("getBundleSessionId", |_: &(), _: &Env| "bundle")
            .method("releaseSessionId", no)
            .method("reportBundleMetrics", no)
            .method("reportNetworkEvent", no)
            .method("reportPlaybackErrorEvent", no)
            .method("reportPlaybackMetrics", no)
            .method("reportPlaybackStateEvent", no)
            .method("reportTrackChangeEvent", no),
        _ => service,
    }
}

/// Names of services that a device without the hardware for them does not have.
pub(super) const ABSENT: [&str; 2] = ["persistent_data_block", "uwb"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phone_that_cannot_fold_has_one_state() {
        let Some(env) = crate::tests::runtime() else { return };
        let states = || -> Result<(Vec<i32>, i32), Thrown> {
            let service = crate::services::find(&env, "device_state")?;
            let types = "()Landroid/hardware/devicestate/DeviceStateInfo;";
            let info: Ref = env.call(service, "getDeviceStateInfo", types, ())?;
            let all = env.read_array::<i32>(env.field::<Ref>(info, "supportedStates")?)?.to_vec();
            Ok((all, env.field::<i32>(info, "currentState")?))
        };
        let states = states().unwrap_or_else(|thrown| panic!("{}", env.describe(env.catch(thrown))));
        assert_eq!(states, (vec![0], 0));
    }
}
