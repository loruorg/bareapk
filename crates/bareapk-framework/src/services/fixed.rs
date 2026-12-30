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
fn slice(_: &(), env: &Env) -> Result<Ref, Thrown> {
    java::empty_slice(env)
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
        "content_capture" => service.method("registerContentCaptureOptionsCallback", no),
        "game" => service.method("isAngleEnabled", never).method("notifyGraphicsEnvironmentSetup", no),
        "textservices" => {
            service.method("getCurrentSpellCheckerSubtype", nothing).method("isSpellCheckerEnabled", never)
        }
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
            .method("isUserDataEnabled", never)
            .method("isDataEnabled", never),
        "telephony.registry" => {
            service.method("listenWithEventList", no).method("addOnSubscriptionsChangedListener", no)
        }
        // No app is stopped here to save power.
        "deviceidle" => service.method("isPowerSaveWhitelistApp", |_: &(), _: &Env| true),
        // This device cannot vibrate.
        "vibrator_manager" => service
            .method("getVibratorIds", |_: &(), env: &Env| env.new_array::<i32>(0))
            .method("cancelVibrate", no),
        // No other app shows widgets.
        "appwidget" => service
            .method("getAppWidgetIds", |_: &(), env: &Env| env.new_array::<i32>(0))
            .method("getAppWidgetIdsForHost", |_: &(), env: &Env| env.new_array::<i32>(0))
            .method("getInstalledProvidersForProfile", slice)
            .method("notifyProviderInheritance", no)
            .method("notifyAppWidgetViewDataChanged", no)
            .method("updateAppWidgetIds", no)
            .method("updateAppWidgetProvider", no)
            .method("partiallyUpdateAppWidgetIds", no)
            .method("isRequestPinAppWidgetSupported", never),
        // A home screen would show them. The limits are those of a phone.
        "shortcut" => service
            .method("setDynamicShortcuts", |_: &(), _: &Env| true)
            .method("addDynamicShortcuts", |_: &(), _: &Env| true)
            .method("updateShortcuts", |_: &(), _: &Env| true)
            .method("pushDynamicShortcut", no)
            .method("removeDynamicShortcuts", no)
            .method("removeAllDynamicShortcuts", no)
            .method("removeLongLivedShortcuts", no)
            .method("disableShortcuts", no)
            .method("enableShortcuts", no)
            .method("reportShortcutUsed", no)
            .method("getShortcuts", slice)
            .method("getMaxShortcutCountPerActivity", |_: &(), _: &Env| 15)
            .method("getRemainingCallCount", |_: &(), _: &Env| 10)
            .method("getIconMaxDimensions", |_: &(), _: &Env| 192)
            .method("isRequestPinItemSupported", never),
        "restrictions" => service
            .method("getApplicationRestrictions", |_: &(), env: &Env| {
                env.new_object("android/os/Bundle", "()V", ())
            })
            .method("hasRestrictionsProvider", never),
        "role" => service.method("isRoleAvailable", never).method("isRoleHeld", never),
        "usb" => service
            .method("getDeviceList", no)
            .method("getCurrentAccessory", nothing)
            .method("getPorts", |_: &(), env: &Env| env.new_object("java/util/ArrayList", "()V", ())),
        "auth" => service
            .method("canAuthenticate", |_: &(), _: &Env| NO_HARDWARE)
            .method("hasEnrolledBiometrics", never)
            .method("getAuthenticatorIds", |_: &(), env: &Env| env.new_array::<i64>(0)),
        "fingerprint" => service
            .method("isHardwareDetected", never)
            .method("isHardwareDetectedDeprecated", never)
            .method("hasEnrolledFingerprints", never)
            .method("hasEnrolledFingerprintsDeprecated", never),
        "device_policy" => service
            .method("isAdminActive", never)
            .method("getActiveAdmins", nothing)
            .method("isDeviceProvisioned", |_: &(), _: &Env| true)
            .method("getDeviceOwnerComponent", nothing)
            .method("getProfileOwnerAsUser", nothing)
            .method("getCameraDisabled", never)
            .method("getStorageEncryptionStatus", |_: &(), _: &Env| 5),
        "wallpaper" => service
            .method("isWallpaperSupported", never)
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
        "midi" => service.method("getDevices", |_: &(), env: &Env| {
            env.new_object_array(env.find_class("android/media/midi/MidiDeviceInfo")?, 0)
        }),
        "country_detector" => service.method("addCountryListener", no).method("removeCountryListener", no),
        "statusbar" => service.method("requestTileServiceListeningState", no),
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
        "media_router" => service
            .method("registerClientAsUser", no)
            .method("unregisterClient", no)
            .method("registerClientGroupId", no)
            .method("getState", nothing)
            .method("setDiscoveryRequest", no)
            .method("setSelectedRoute", no)
            .method("getSystemRoutes", |_: &(), env: &Env| env.new_object("java/util/ArrayList", "()V", ())),
        "servicediscovery" => {
            service.method("connect", |_: &(), env: &Env, listener: Ref| discovery(env, listener))
        }
        _ => service,
    }
}

/// `INsdServiceConnector` that can start nothing and says so to each request.
fn discovery(env: &Env, listener: Ref) -> Result<Ref, Thrown> {
    const CONNECTOR: &str = "android/net/connectivity/android/net/nsd/INsdServiceConnector";
    /// `NsdManager.FAILURE_INTERNAL_ERROR`.
    const FAILED: i32 = 0;
    let listener = env.global(listener);
    crate::callback::callback(env, CONNECTOR, move |env, call| {
        let to = listener.get(env);
        let tell = |name: &str| env.call::<()>(to, name, "(II)V", (call.get::<i32>(env, 0)?, FAILED));
        match &*call.method().name() {
            "discoverServices" => tell("onDiscoverServicesFailed")?,
            "registerService" => tell("onRegisterServiceFailed")?,
            "resolveService" => tell("onResolveServiceFailed")?,
            "registerServiceInfoCallback" => tell("onServiceInfoCallbackRegistrationFailed")?,
            "stopDiscovery" => tell("onStopDiscoveryFailed")?,
            "stopResolution" => tell("onStopResolutionFailed")?,
            "unregisterService" => tell("onUnregisterServiceFailed")?,
            "asBinder" => return Ok(bareapk_vm::Value::Ref(Ref::NULL)),
            _ => {}
        }
        Ok(bareapk_vm::Value::Void)
    })
}

/// Names of services that a device without the hardware for them does not have.
pub(super) const ABSENT: [&str; 6] =
    ["bluetooth_manager", "nfc", "consumer_ir", "persistent_data_block", "uwb", "wifip2p"];
