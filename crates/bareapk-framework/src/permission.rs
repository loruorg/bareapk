//! Who gives an app the permissions that it names in its manifest.

/// Those that a person must grant while the app runs.
const ASKED: [&str; 42] = [
    "ACCEPT_HANDOVER",
    "ACCESS_BACKGROUND_LOCATION",
    "ACCESS_COARSE_LOCATION",
    "ACCESS_FINE_LOCATION",
    "ACCESS_MEDIA_LOCATION",
    "ACTIVITY_RECOGNITION",
    "ADD_VOICEMAIL",
    "ANSWER_PHONE_CALLS",
    "BLUETOOTH_ADVERTISE",
    "BLUETOOTH_CONNECT",
    "BLUETOOTH_SCAN",
    "BODY_SENSORS",
    "BODY_SENSORS_BACKGROUND",
    "CALL_PHONE",
    "CAMERA",
    "GET_ACCOUNTS",
    "NEARBY_WIFI_DEVICES",
    "POST_NOTIFICATIONS",
    "PROCESS_OUTGOING_CALLS",
    "READ_CALENDAR",
    "READ_CALL_LOG",
    "READ_CELL_BROADCASTS",
    "READ_CONTACTS",
    "READ_EXTERNAL_STORAGE",
    "READ_MEDIA_AUDIO",
    "READ_MEDIA_IMAGES",
    "READ_MEDIA_VIDEO",
    "READ_MEDIA_VISUAL_USER_SELECTED",
    "READ_PHONE_NUMBERS",
    "READ_PHONE_STATE",
    "READ_SMS",
    "RECEIVE_MMS",
    "RECEIVE_SMS",
    "RECEIVE_WAP_PUSH",
    "RECORD_AUDIO",
    "SEND_SMS",
    "USE_SIP",
    "UWB_RANGING",
    "WRITE_CALENDAR",
    "WRITE_CALL_LOG",
    "WRITE_CONTACTS",
    "WRITE_EXTERNAL_STORAGE",
];

/// Those that each app gets that names them.
const COMMON: [&str; 74] = [
    "ACCESS_LOCATION_EXTRA_COMMANDS",
    "ACCESS_NETWORK_STATE",
    "ACCESS_NOTIFICATION_POLICY",
    "ACCESS_WIFI_STATE",
    "AUTHENTICATE_ACCOUNTS",
    "BLUETOOTH",
    "BLUETOOTH_ADMIN",
    "BROADCAST_STICKY",
    "CALL_COMPANION_APP",
    "CHANGE_NETWORK_STATE",
    "CHANGE_WIFI_MULTICAST_STATE",
    "CHANGE_WIFI_STATE",
    "CREDENTIAL_MANAGER_QUERY_CANDIDATE_CREDENTIALS",
    "CREDENTIAL_MANAGER_SET_ALLOWED_PROVIDERS",
    "CREDENTIAL_MANAGER_SET_ORIGIN",
    "DELIVER_COMPANION_MESSAGES",
    "DETECT_SCREEN_CAPTURE",
    "DISABLE_KEYGUARD",
    "ENFORCE_UPDATE_OWNERSHIP",
    "EXPAND_STATUS_BAR",
    "FLASHLIGHT",
    "GET_PACKAGE_SIZE",
    "GET_TASKS",
    "HIDE_OVERLAY_WINDOWS",
    "HIGH_SAMPLING_RATE_SENSORS",
    "INTERNET",
    "KILL_BACKGROUND_PROCESSES",
    "MANAGE_ACCOUNTS",
    "MANAGE_OWN_CALLS",
    "MODIFY_AUDIO_SETTINGS",
    "NFC",
    "NFC_PREFERRED_PAYMENT_INFO",
    "NFC_TRANSACTION_EVENT",
    "PERSISTENT_ACTIVITY",
    "QUERY_ALL_PACKAGES",
    "READ_BASIC_PHONE_STATE",
    "READ_INSTALL_SESSIONS",
    "READ_NEARBY_STREAMING_POLICY",
    "READ_PROFILE",
    "READ_SOCIAL_STREAM",
    "READ_SYNC_SETTINGS",
    "READ_SYNC_STATS",
    "READ_USER_DICTIONARY",
    "RECEIVE_BOOT_COMPLETED",
    "REORDER_TASKS",
    "REQUEST_COMPANION_PROFILE_GLASSES",
    "REQUEST_COMPANION_PROFILE_WATCH",
    "REQUEST_COMPANION_RUN_IN_BACKGROUND",
    "REQUEST_COMPANION_START_FOREGROUND_SERVICES_FROM_BACKGROUND",
    "REQUEST_COMPANION_USE_DATA_IN_BACKGROUND",
    "REQUEST_DELETE_PACKAGES",
    "REQUEST_IGNORE_BATTERY_OPTIMIZATIONS",
    "REQUEST_OBSERVE_COMPANION_DEVICE_PRESENCE",
    "REQUEST_PASSWORD_COMPLEXITY",
    "RESTART_PACKAGES",
    "RUN_USER_INITIATED_JOBS",
    "SET_WALLPAPER",
    "SET_WALLPAPER_HINTS",
    "SUBSCRIBED_FEEDS_READ",
    "SUBSCRIBED_FEEDS_WRITE",
    "TRANSMIT_IR",
    "UPDATE_PACKAGES_WITHOUT_USER_ACTION",
    "USE_BIOMETRIC",
    "USE_CREDENTIALS",
    "USE_EXACT_ALARM",
    "USE_FINGERPRINT",
    "USE_FULL_SCREEN_INTENT",
    "VIBRATE",
    "WAKE_LOCK",
    "WRITE_PROFILE",
    "WRITE_SMS",
    "WRITE_SOCIAL_STREAM",
    "WRITE_SYNC_SETTINGS",
    "WRITE_USER_DICTIONARY",
];

/// Those for which a phone has a switch in its settings. All of them are on.
const SWITCHED: [&str; 12] = [
    "ACCESS_NOTIFICATIONS",
    "INTERACT_ACROSS_PROFILES",
    "LOADER_USAGE_STATS",
    "MANAGE_EXTERNAL_STORAGE",
    "MANAGE_MEDIA",
    "MANAGE_ONGOING_CALLS",
    "PACKAGE_USAGE_STATS",
    "REQUEST_INSTALL_PACKAGES",
    "SCHEDULE_EXACT_ALARM",
    "SYSTEM_ALERT_WINDOW",
    "TURN_SCREEN_ON",
    "WRITE_SETTINGS",
];

/// The name without the part that all permissions of the platform have.
fn short(name: &str) -> Option<&str> {
    name.strip_prefix("android.permission.")
        .or_else(|| name.strip_prefix("com.android.voicemail.permission."))
}

/// If a person must grant it while the app runs.
pub(crate) fn is_dangerous(name: &str) -> bool {
    short(name).is_some_and(|n| ASKED.contains(&n))
}

/// If an app has a permission from its installation on. `all` also grants those that a person would be asked for. Permissions of
/// the system stay with the system, until somebody at a computer grants one with `pm grant`. Those of other apps have no owner
/// here who could refuse them.
pub(crate) fn is_given(name: &str, all: bool) -> bool {
    let Some(short) = short(name) else { return true };
    if ASKED.contains(&short) {
        return all;
    }
    short.starts_with("FOREGROUND_SERVICE") || COMMON.contains(&short) || SWITCHED.contains(&short)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_keeps_its_own() {
        let given = |name: &str| is_given(&format!("android.permission.{name}"), false);
        assert!(
            ["INTERNET", "FOREGROUND_SERVICE_LOCATION", "WRITE_SETTINGS", "VIBRATE"].into_iter().all(given)
        );
        assert!(!["CAMERA", "WRITE_SECURE_SETTINGS", "READ_LOGS", "INSTALL_PACKAGES"].into_iter().any(given));
        assert!(is_given("android.permission.CAMERA", true));
        assert!(!is_given("android.permission.READ_LOGS", true));
        assert!(is_given("com.example.permission.OWN", false));
    }
}
