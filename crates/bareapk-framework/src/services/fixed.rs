//! Services whose answers never change on this device, because it has nothing behind them.

use bareapk_vm::{Env, Ref, Service, Thrown};

use crate::java;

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
    let (width, height) = crate::session::session(env).device.state().size();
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

/// `BiometricManager.BIOMETRIC_ERROR_NO_HARDWARE`.
const NO_HARDWARE: i32 = 12;
/// `SubscriptionManager.INVALID_SUBSCRIPTION_ID` and the like: there is no SIM card.
const NO_CARD: i32 = -1;
/// `TelephonyManager.SIM_STATE_ABSENT`.
const CARD_ABSENT: i32 = 1;

/// Gives a service its fixed answers. All its other calls are counted as missing.
pub(super) fn fill(name: &str, service: Service<()>) -> Service<()> {
    match name {
        "voiceinteraction" => service.method("notifyActivityEventChanged", no),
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
        "isub" => service
            .method("getDefaultSubId", |_: &(), _: &Env| NO_CARD)
            .method("getDefaultDataSubId", |_: &(), _: &Env| NO_CARD)
            .method("getDefaultVoiceSubId", |_: &(), _: &Env| NO_CARD)
            .method("getDefaultSmsSubId", |_: &(), _: &Env| NO_CARD)
            .method("getPhoneId", |_: &(), _: &Env| NO_CARD)
            .method("getSlotIndex", |_: &(), _: &Env| NO_CARD)
            .method("getActiveDataSubscriptionId", |_: &(), _: &Env| NO_CARD)
            .method("getActiveSubInfoCount", |_: &(), _: &Env| 0)
            .method("getActiveSubInfoCountMax", |_: &(), _: &Env| 0),
        "phone" => service
            .method("getNetworkCountryIsoForPhone", |_: &(), _: &Env| "")
            .method("getSimStateForSlotIndex", |_: &(), _: &Env| CARD_ABSENT)
            // `TelephonyManager.PHONE_TYPE_NONE`, `CALL_STATE_IDLE` and `NETWORK_TYPE_UNKNOWN`.
            .method("getActivePhoneType", |_: &(), _: &Env| 0)
            .method("getActivePhoneTypeForSlot", |_: &(), _: &Env| 0)
            .method("getCallState", |_: &(), _: &Env| 0)
            .method("getDataNetworkTypeForSubscriber", |_: &(), _: &Env| 0)
            .method("getVoiceNetworkTypeForSubscriber", |_: &(), _: &Env| 0)
            .method("getNetworkTypeForSubscriber", |_: &(), _: &Env| 0)
            .method("getAllCellInfo", |_: &(), env: &Env| env.new_object("java/util/ArrayList", "()V", ()))
            .method("requestCellInfoUpdate", |_: &(), env: &Env, _subscription: i32, callback: Ref| {
                let none = env.new_object("java/util/ArrayList", "()V", ())?;
                env.call::<()>(callback, "onCellInfo", "(Ljava/util/List;)V", (none,))
            })
            .method("getServiceStateForSubscriber", nothing)
            .method("getSignalStrength", nothing)
            .method("hasIccCard", never)
            // The numbers that work without a card.
            .method("isEmergencyNumber", |_: &(), _: &Env, number: String| {
                matches!(number.as_str(), "112" | "911")
            })
            .method("isUserDataEnabled", never)
            .method("isDataEnabled", never),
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
            .method("isAppStandbyEnabled", never),
        "telephony.registry" => {
            service.method("listenWithEventList", no).method("addOnSubscriptionsChangedListener", no)
        }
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
        "auth" => service
            .method("canAuthenticate", |_: &(), _: &Env| NO_HARDWARE)
            // `BiometricAuthenticator.TYPE_NONE` stands for all kinds.
            .method(
                "authenticate",
                |_: &(), env: &Env, _token: Ref, _session: i64, _user: i32, receiver: Ref| {
                    env.call::<()>(receiver, "onError", "(III)V", (0, NO_HARDWARE, 0))?;
                    Ok::<_, Thrown>(0i64)
                },
            )
            .method("hasEnrolledBiometrics", never)
            .method("getAuthenticatorIds", |_: &(), env: &Env| env.new_array::<i64>(0)),
        "fingerprint" => service
            .method("authenticate", |_: &(), env: &Env, _token: Ref, _operation: i64, receiver: Ref| {
                env.call::<()>(receiver, "onError", "(II)V", (NO_HARDWARE, 0))?;
                Ok::<_, Thrown>(0i64)
            })
            .method("isHardwareDetected", never)
            .method("isHardwareDetectedDeprecated", never)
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
        "trust" => service.method("isDeviceLocked", never).method("isDeviceSecure", never),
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
        // There is no camera.
        "media.camera" => service
            .method("addListener", |_: &(), env: &Env| {
                env.new_object_array(env.find_class("android/hardware/CameraStatus")?, 0)
            })
            .method("removeListener", no)
            .method("getNumberOfCameras", |_: &(), _: &Env| 0)
            .method("getConcurrentCameraIds", |_: &(), env: &Env| {
                let class = "android/hardware/camera2/utils/ConcurrentCameraIdCombination";
                env.new_object_array(env.find_class(class)?, 0)
            })
            .method("getCameraVendorTagDescriptor", nothing)
            .method("getCameraVendorTagCache", nothing)
            .method("notifyDisplayConfigurationChange", no),
        _ => service,
    }
}

/// Names of services that a device without the hardware for them does not have.
pub(super) const ABSENT: [&str; 6] =
    ["bluetooth_manager", "nfc", "consumer_ir", "persistent_data_block", "uwb", "wifip2p"];
