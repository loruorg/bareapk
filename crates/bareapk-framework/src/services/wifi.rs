//! `IWifiManager`: the network of the host looks like a wireless one, because apps know that kind best.

use bareapk_vm::{Env, Ref, Thrown};

use super::Context;
use super::network::{addresses, is_online};

/// `WifiManager.WIFI_STATE_ENABLED`.
const ENABLED: i32 = 3;
/// `WifiManager.WIFI_AP_STATE_DISABLED`.
const HOTSPOT_OFF: i32 = 11;
/// `WifiManager.addNetwork` says no with this number.
const NO_NETWORK: i32 = -1;
/// `WifiManager.LocalOnlyHotspotCallback.ERROR_GENERIC`.
const HOTSPOT_ERROR: i32 = 2;
const MBPS: i32 = 100;

fn address(env: &Env) -> Option<std::net::Ipv4Addr> {
    addresses(env.vm().os()).into_iter().find_map(|(ip, _)| match ip {
        std::net::IpAddr::V4(ip) => Some(ip),
        std::net::IpAddr::V6(_) => None,
    })
}

/// `WifiInfo` of the connection.
pub(super) fn info(env: &Env) -> Result<Ref, Thrown> {
    let out = env.new_object("android/net/wifi/WifiInfo", "()V", ())?;
    let set = |name: &str, value: i32| env.call::<()>(out, name, "(I)V", (value,));
    let is_online = is_online(env.vm().os());
    let state = if is_online { "COMPLETED" } else { "DISCONNECTED" };
    let state: Ref = env.static_field("android/net/wifi/SupplicantState", state)?;
    env.call::<()>(out, "setSupplicantState", "(Landroid/net/wifi/SupplicantState;)V", (state,))?;
    if !is_online {
        return Ok(out);
    }
    set("setNetworkId", 0)?;
    set("setRssi", -50)?;
    set("setLinkSpeed", MBPS)?;
    set("setRxLinkSpeedMbps", MBPS)?;
    set("setTxLinkSpeedMbps", MBPS)?;
    set("setFrequency", 5180)?;
    // What an app sees that may not know where the device is.
    env.call::<()>(out, "setBSSID", "(Ljava/lang/String;)V", (env.new_string("02:00:00:00:00:00")?,))?;
    if let Some(ip) = address(env) {
        let ip = env.new_inet_address(ip.into(), 0)?;
        env.call::<()>(out, "setInetAddress", "(Ljava/net/InetAddress;)V", (ip,))?;
    }
    Ok(out)
}

fn lease(_: &(), env: &Env) -> Result<Ref, Thrown> {
    let out = env.new_object("android/net/DhcpInfo", "()V", ())?;
    if let Some(ip) = address(env) {
        env.set_field(out, "ipAddress", i32::from_le_bytes(ip.octets()))?;
    }
    Ok(out)
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    fn quiet(_: &(), _: &Env) {}
    let none = |_: &(), env: &Env| env.new_object("java/util/ArrayList", "()V", ());
    context
        .service(())
        .method("getConnectionInfo", |_: &(), env: &Env| info(env))
        .method("getDhcpInfo", lease)
        .method("getWifiEnabledState", |_: &(), _: &Env| ENABLED)
        .method("getWifiApEnabledState", |_: &(), _: &Env| HOTSPOT_OFF)
        .method("getVerboseLoggingLevel", |_: &(), _: &Env| 0)
        // An app cannot switch the network of the host. `setWifiEnabled` says so with false, as since Android 10.
        .method("setWifiEnabled", |_: &(), _: &Env| false)
        // `ScanResult.WIFI_STANDARD_LEGACY`, `WIFI_STANDARD_11N` and `WIFI_STANDARD_11AC`.
        .method("isWifiStandardSupported", |_: &(), _: &Env, standard: i32| [1, 4, 5].contains(&standard))
        .method("is24GHzBandSupported", |_: &(), _: &Env| true)
        .method("is5GHzBandSupported", |_: &(), _: &Env| true)
        .method("is6GHzBandSupported", |_: &(), _: &Env| false)
        .method("getSupportedFeatures", |_: &(), _: &Env| 0i64)
        .method("getScanResults", none)
        .method("isScanThrottleEnabled", |_: &(), _: &Env| true)
        // The host has its own hotspot. The app hears of the failure at once.
        .method("startLocalOnlyHotspot", |_: &(), _: &Env| HOTSPOT_ERROR)
        .method("startScan", |_: &(), _: &Env| false)
        // An app cannot add one, as since Android 10.
        .method("addOrUpdateNetwork", |_: &(), _: &Env| NO_NETWORK)
        .method("enableNetwork", |_: &(), _: &Env| false)
        .method("disableNetwork", |_: &(), _: &Env| false)
        .method("removeNetwork", |_: &(), _: &Env| false)
        .method("disconnect", |_: &(), _: &Env| false)
        .method("reconnect", |_: &(), _: &Env| false)
        .method("reassociate", |_: &(), _: &Env| false)
        .method("calculateSignalLevel", |_: &(), _: &Env, _rssi: i32| 4)
        .method("acquireWifiLock", |_: &(), _: &Env| true)
        .method("releaseWifiLock", |_: &(), _: &Env| true)
        .method("updateWifiLockWorkSource", quiet)
        .method("acquireMulticastLock", quiet)
        .method("releaseMulticastLock", quiet)
        .method("isMulticastEnabled", |_: &(), _: &Env| true)
        .method("registerScanResultsCallback", quiet)
        .method("unregisterScanResultsCallback", quiet)
        .build(env)
}
