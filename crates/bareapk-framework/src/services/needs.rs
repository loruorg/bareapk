//! The permissions that an app needs for methods of the services. A service refuses the others with the text of a phone, so a
//! missing line in a manifest shows here and not first on a phone.

use std::cell::Cell;
use std::sync::Arc;

use bareapk_vm::{Env, Service, Thrown};

use crate::session::Session;

/// An interface, with the permissions for some of its methods.
struct Needs {
    interface: &'static str,
    /// Who refuses, at the start of the text.
    who: &'static str,
    methods: &'static [(&'static str, &'static [&'static str])],
}

static TABLE: [Needs; 6] = [
    Needs {
        interface: "android/os/IPowerManager",
        who: "",
        methods: &[
            ("WAKE_LOCK", &["acquireWakeLock", "acquireWakeLockAsync", "acquireWakeLockWithUid"]),
            ("REBOOT", &["reboot", "shutdown"]),
            ("DEVICE_POWER", &["goToSleep", "nap", "wakeUp"]),
        ],
    },
    Needs {
        interface: "android/os/IVibratorManagerService",
        who: "vibrate: ",
        methods: &[("VIBRATE", &["vibrate", "cancelVibrate"])],
    },
    Needs {
        interface: "android/net/IConnectivityManager",
        who: "ConnectivityService: ",
        methods: &[(
            "ACCESS_NETWORK_STATE",
            &[
                "getActiveLinkProperties",
                "getActiveNetwork",
                "getActiveNetworkInfo",
                "getAllNetworkInfo",
                "getAllNetworks",
                "getLinkProperties",
                "getLinkPropertiesForType",
                "getNetworkCapabilities",
                "getNetworkForType",
                "getNetworkInfo",
                "getRestrictBackgroundStatusByCaller",
                "isActiveNetworkMetered",
                "listenForNetwork",
                "pendingListenForNetwork",
            ],
        )],
    },
    Needs {
        interface: "android/net/wifi/IWifiManager",
        who: "WifiService: ",
        methods: &[
            (
                "ACCESS_WIFI_STATE",
                &[
                    "getConfiguredNetworks",
                    "getConnectionInfo",
                    "getDhcpInfo",
                    "getScanResults",
                    "getWifiEnabledState",
                ],
            ),
            (
                "CHANGE_WIFI_STATE",
                &[
                    "addNetworkSuggestions",
                    "addOrUpdateNetwork",
                    "disableNetwork",
                    "disconnect",
                    "enableNetwork",
                    "reassociate",
                    "reconnect",
                    "removeNetwork",
                    "removeNetworkSuggestions",
                    "setWifiEnabled",
                    "startScan",
                ],
            ),
            ("CHANGE_WIFI_MULTICAST_STATE", &["acquireMulticastLock", "releaseMulticastLock"]),
            ("WAKE_LOCK", &["acquireWifiLock", "releaseWifiLock"]),
        ],
    },
    Needs {
        interface: "android/app/IAlarmManager",
        who: "",
        methods: &[("SET_TIME", &["setTime"]), ("SET_TIME_ZONE", &["setTimeZone"])],
    },
    Needs {
        interface: "android/app/IWallpaperManager",
        who: "",
        methods: &[("SET_WALLPAPER", &["clearWallpaper", "setWallpaper"])],
    },
];

thread_local! {
    /// A service asks another one on this thread, and the app has nothing to do with it.
    static AS_SYSTEM: Cell<bool> = const { Cell::new(false) };
}

/// Runs `work`, which calls services through Java, with the rights of the system.
pub(super) fn as_system<R>(work: impl FnOnce() -> R) -> R {
    let before = AS_SYSTEM.replace(true);
    let result = work();
    AS_SYSTEM.set(before);
    result
}

/// Lets a service look at the permissions of its callers, if some of its methods need any.
pub(super) fn guard<T: Send + Sync + 'static>(
    service: Service<T>,
    interface: &str,
    session: &Arc<Session>,
) -> Service<T> {
    let Some(needs) = TABLE.iter().find(|needs| needs.interface == interface) else { return service };
    let session = session.clone();
    service.guard(move |env, method| {
        let names = |(_, names): &&(&str, &[&str])| names.iter().any(|name| name.as_bytes() == method);
        let Some((permission, _)) = needs.methods.iter().find(names) else { return Ok(()) };
        let permission = format!("android.permission.{permission}");
        if AS_SYSTEM.get() || session.may(&permission) {
            return Ok(());
        }
        let (who, user) = (needs.who, env.vm().os().getuid());
        let text = format!("{who}Neither user {user} nor current process has {permission}.");
        Err(env.throw("java/lang/SecurityException", &text))
    })
}

/// Refuses an app that has none of these permissions.
pub(super) fn check(env: &Env, session: &Session, any: &[&str]) -> Result<(), Thrown> {
    let has = |name: &&str| session.may(&format!("android.permission.{name}"));
    if AS_SYSTEM.get() || any.iter().any(has) {
        return Ok(());
    }
    let names: Vec<String> = any.iter().map(|name| format!("android.permission.{name}")).collect();
    let text = format!(
        "{} was not granted either of these permissions: {}.",
        session.app.package(),
        names.join(", ")
    );
    Err(env.throw("java/lang/SecurityException", &text))
}
