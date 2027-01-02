//! `IWifiManager`: the Wi-Fi of the phone. Without a description, the network of the host looks like one, because apps know that
//! kind best.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use bareapk_control::phone::{NetworkKind, Wifi, WifiSecurity, WifiStandard};
use bareapk_os::abi::CLOCK_BOOTTIME;
use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::activity::broadcasts::{self, broadcasts};
use super::network::addresses;
use super::{Context, alarm};
use crate::java;
use crate::phone::{network as shown, place};
use crate::session::session;

/// `WifiManager.WIFI_STATE_DISABLED` and `WIFI_STATE_ENABLED`.
const DISABLED: i32 = 1;
const ENABLED: i32 = 3;
/// `WifiManager.WIFI_AP_STATE_DISABLED`.
const HOTSPOT_OFF: i32 = 11;
/// `WifiManager.addNetwork` says no with this number.
const NO_NETWORK: i32 = -1;
/// `WifiManager.LocalOnlyHotspotCallback.ERROR_GENERIC`.
const HOTSPOT_ERROR: i32 = 2;

fn address(env: &Env) -> Option<Ipv4Addr> {
    addresses(env.vm().os()).into_iter().find_map(|(ip, _)| match ip {
        IpAddr::V4(ip) => Some(ip),
        IpAddr::V6(_) => None,
    })
}

/// What an app gets that may not know where the phone is, and for the address of the phone itself.
const HIDDEN: &str = "02:00:00:00:00:00";

/// If the app may know where the phone is. The name of a Wi-Fi tells that.
fn may_know_place(env: &Env) -> bool {
    let session = session(env);
    session.may("android.permission.ACCESS_FINE_LOCATION") && place::is_on(&session.device)
}

/// `ScanResult.WIFI_STANDARD_*`. Without one, it follows from the band.
fn standard(wifi: &Wifi) -> i32 {
    match wifi.standard {
        Some(WifiStandard::N) => 4,
        Some(WifiStandard::Ac) => 5,
        Some(WifiStandard::Ax) => 6,
        Some(WifiStandard::Be) => 8,
        None if wifi.frequency_mhz.is_some_and(|f| f > 5000) => 5,
        None => 4,
    }
}

/// `WifiInfo` of the connection. Its name and its router are in it only when the caller has asked `with_place` and may know that.
pub(super) fn info(env: &Env, with_place: bool) -> Result<Ref, Thrown> {
    let out = env.new_object("android/net/wifi/WifiInfo", "()V", ())?;
    let set = |name: &str, value: i32| env.call::<()>(out, name, "(I)V", (value,));
    let text = |name: &str, value: &str| {
        env.call::<()>(out, name, "(Ljava/lang/String;)V", (env.new_string(value)?,))
    };
    let session = session(env);
    let is_connected = shown::now(&session.device, env.vm().os()) == NetworkKind::Wifi;
    let state = if is_connected { "COMPLETED" } else { "DISCONNECTED" };
    let state: Ref = env.static_field("android/net/wifi/SupplicantState", state)?;
    env.call::<()>(out, "setSupplicantState", "(Landroid/net/wifi/SupplicantState;)V", (state,))?;
    if !is_connected {
        return Ok(out);
    }
    let wifi = shown::wifi(&session.device);
    let speed = wifi.link_mbps.map_or(0, |speed| speed.min(1 << 20) as i32);
    set("setNetworkId", 0)?;
    set("setRssi", wifi.rssi_dbm.unwrap_or_default())?;
    set("setFrequency", wifi.frequency_mhz.map_or(0, |f| f as i32))?;
    for name in ["setLinkSpeed", "setRxLinkSpeedMbps", "setTxLinkSpeedMbps"] {
        set(name, speed)?;
    }
    if wifi.standard.is_some() {
        set("setWifiStandard", standard(&wifi))?;
    }
    if let Some(security) = wifi.security {
        // `WifiInfo.SECURITY_TYPE_*`.
        set(
            "setCurrentSecurityType",
            match security {
                WifiSecurity::Open => 0,
                WifiSecurity::Wpa2 => 2,
                WifiSecurity::Wpa3 => 4,
            },
        )?;
    }
    let may_know = with_place && may_know_place(env);
    text("setBSSID", wifi.bssid.as_deref().filter(|_| may_know).unwrap_or(HIDDEN))?;
    if let Some(name) = wifi.ssid.as_deref().filter(|_| may_know) {
        env.call::<()>(out, "setSSID", "(Landroid/net/wifi/WifiSsid;)V", (ssid(env, name)?,))?;
    }
    if let Some(ip) = address(env) {
        let ip = env.new_inet_address(ip.into(), 0)?;
        env.call::<()>(out, "setInetAddress", "(Ljava/net/InetAddress;)V", (ip,))?;
    }
    Ok(out)
}

fn ssid(env: &Env, name: &str) -> Result<Ref, Thrown> {
    let types = "(Ljava/lang/CharSequence;)Landroid/net/wifi/WifiSsid;";
    env.call_static("android/net/wifi/WifiSsid", "fromUtf8Text", types, (env.new_string(name)?,))
}

fn lease(_: &(), env: &Env) -> Result<Ref, Thrown> {
    let out = env.new_object("android/net/DhcpInfo", "()V", ())?;
    let number = |ip: Ipv4Addr| i32::from_le_bytes(ip.octets());
    let set = |name: &str, ip: Ipv4Addr| env.set_field(out, name, number(ip));
    let v4 = |ip: IpAddr| if let IpAddr::V4(ip) = ip { Some(ip) } else { None };
    let Some(ip) = address(env) else { return Ok(out) };
    set("ipAddress", ip)?;
    let session = session(env);
    if let Some(gateway) = shown::gateway(&session.device).and_then(v4) {
        set("gateway", gateway)?;
        set("serverAddress", gateway)?;
    }
    let servers = shown::name_servers(&session.device).into_iter().filter_map(v4);
    for (name, server) in ["dns1", "dns2"].into_iter().zip(servers) {
        set(name, server)?;
    }
    Ok(out)
}

/// One `ScanResult`.
fn found(
    env: &Env,
    name: &str,
    router: &str,
    frequency: u32,
    signal: i32,
    wifi: Option<&Wifi>,
) -> Result<Ref, Thrown> {
    let out = env.new_object("android/net/wifi/ScanResult", "()V", ())?;
    let text = |field: &str, value: &str| env.set_field(out, field, env.new_string(value)?);
    text("SSID", name)?;
    text("BSSID", router)?;
    // What routers say about their security, as the system writes it.
    text(
        "capabilities",
        match wifi.and_then(|wifi| wifi.security) {
            Some(WifiSecurity::Open) => "[ESS]",
            Some(WifiSecurity::Wpa3) => "[RSN-SAE-CCMP-128][ESS][MFPR][MFPC]",
            Some(WifiSecurity::Wpa2) | None => "[WPA2-PSK-CCMP-128][RSN-PSK-CCMP-128][ESS]",
        },
    )?;
    env.set_field(out, "frequency", frequency as i32)?;
    env.set_field(out, "level", signal)?;
    let is_wide = frequency > 5000;
    // `CHANNEL_WIDTH_80MHZ` and `CHANNEL_WIDTH_20MHZ`.
    env.set_field(out, "channelWidth", if is_wide { 2 } else { 0 })?;
    env.set_field(out, "centerFreq0", frequency as i32 + if is_wide { 30 } else { 0 })?;
    let since_start = env.vm().os().clock_gettime(CLOCK_BOOTTIME).unwrap_or_default();
    env.set_field(out, "timestamp", since_start / 1000)?;
    let element = env.find_class("android/net/wifi/ScanResult$InformationElement")?;
    env.set_field(out, "informationElements", env.new_object_array(element, 0)?)?;
    env.call::<()>(out, "setWifiSsid", "(Landroid/net/wifi/WifiSsid;)V", (ssid(env, name)?,))?;
    let usual = Wifi { frequency_mhz: Some(frequency), ..Wifi::default() };
    env.call::<()>(out, "setWifiStandard", "(I)V", (standard(wifi.unwrap_or(&usual)),))?;
    Ok(out)
}

/// The networks around the phone. An app that may not know the place gets none.
fn around(_: &(), env: &Env) -> Result<Ref, Thrown> {
    let session = session(env);
    let wifi = shown::wifi(&session.device);
    let mut all = Vec::new();
    if may_know_place(env) && is_switched_on(env) {
        if let (Some(name), Some(router)) = (&wifi.ssid, &wifi.bssid) {
            let (frequency, signal) =
                (wifi.frequency_mhz.unwrap_or_default(), wifi.rssi_dbm.unwrap_or_default());
            all.push(found(env, name, router, frequency, signal, Some(&wifi))?);
        }
        for other in wifi.nearby.iter().flatten() {
            let (frequency, signal) = (other.frequency_mhz.unwrap_or(2412), other.rssi_dbm.unwrap_or(-75));
            let (name, router) =
                (other.ssid.as_deref().unwrap_or_default(), other.bssid.as_deref().unwrap_or(HIDDEN));
            all.push(found(env, name, router, frequency, signal, None)?);
        }
    }
    java::list(env, all, Ok)
}

/// The networks are there at once, so the scan ends as soon as it begins.
fn scan(_: &(), env: &Env) -> Result<bool, Thrown> {
    let has_any = {
        let wifi = shown::wifi(&session(env).device);
        wifi.ssid.is_some() || wifi.nearby.is_some()
    };
    if !has_any || !is_switched_on(env) || !may_know_place(env) {
        return Ok(false);
    }
    alarm::after(env, 0, announce_scan);
    Ok(true)
}

/// Who wants to hear of the end of a scan, as `IScanResultsCallback`.
#[derive(Default)]
struct Waiting(Mutex<Vec<Arc<Global>>>);

/// Tells the apps that the networks around the phone are known.
pub(crate) fn announce_scan(env: &Env) -> Result<(), Thrown> {
    let all = env.vm().extension::<Waiting>().0.lock().clone();
    for callback in all {
        env.ignore(env.call::<()>(callback.get(env), "onScanResultsAvailable", "()V", ()));
    }
    if !broadcasts::exist(env.vm()) {
        return Ok(());
    }
    broadcasts(env).send_system(env, "android.net.wifi.SCAN_RESULTS", |intent| {
        let types = "(Ljava/lang/String;Z)Landroid/content/Intent;";
        env.call::<Ref>(intent, "putExtra", types, (env.new_string("resultsUpdated")?, true)).map(drop)
    })
}

/// In an airplane it is off, unless somebody has switched it on again.
pub(crate) fn is_switched_on(env: &Env) -> bool {
    let session = session(env);
    !shown::is_airplane(&session.device) || shown::now(&session.device, env.vm().os()) == NetworkKind::Wifi
}

/// `WifiManager.WIFI_STATE_*`.
pub(crate) fn state(env: &Env) -> i32 {
    if is_switched_on(env) { ENABLED } else { DISABLED }
}

/// How many of five bars a signal has, as the platform counts them.
fn bars(signal: i32) -> i32 {
    [-88, -77, -66, -55].iter().filter(|least| signal >= **least).count() as i32
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    fn quiet(_: &(), _: &Env) {}
    context
        .service(())
        .method("getConnectionInfo", |_: &(), env: &Env| info(env, true))
        .method("getDhcpInfo", lease)
        .method("getWifiEnabledState", |_: &(), env: &Env| state(env))
        .method("getWifiApEnabledState", |_: &(), _: &Env| HOTSPOT_OFF)
        .method("getVerboseLoggingLevel", |_: &(), _: &Env| 0)
        // An app cannot switch the network of the host. `setWifiEnabled` says so with false, as since Android 10.
        .method("setWifiEnabled", |_: &(), _: &Env| false)
        // `ScanResult.WIFI_STANDARD_LEGACY`, `WIFI_STANDARD_11N`, `WIFI_STANDARD_11AC`, and what the network has.
        .method("isWifiStandardSupported", |_: &(), env: &Env, wanted: i32| {
            let wifi = shown::wifi(&session(env).device);
            [1, 4, 5].contains(&wanted) || wanted <= standard(&wifi) && [6, 8].contains(&wanted)
        })
        .method("is24GHzBandSupported", |_: &(), _: &Env| true)
        .method("is5GHzBandSupported", |_: &(), _: &Env| true)
        .method("is6GHzBandSupported", |_: &(), env: &Env| {
            shown::wifi(&session(env).device).frequency_mhz.is_some_and(|f| f >= 5925)
        })
        .method("getSupportedFeatures", |_: &(), _: &Env| 0i64)
        .method("getScanResults", around)
        .method("isScanThrottleEnabled", |_: &(), _: &Env| true)
        // The host has its own hotspot. The app hears of the failure at once.
        .method("startLocalOnlyHotspot", |_: &(), _: &Env| HOTSPOT_ERROR)
        .method("startScan", scan)
        // An app cannot add one, as since Android 10.
        .method("addOrUpdateNetwork", |_: &(), _: &Env| NO_NETWORK)
        .method("enableNetwork", |_: &(), _: &Env| false)
        .method("disableNetwork", |_: &(), _: &Env| false)
        .method("removeNetwork", |_: &(), _: &Env| false)
        .method("disconnect", |_: &(), _: &Env| false)
        .method("reconnect", |_: &(), _: &Env| false)
        .method("reassociate", |_: &(), _: &Env| false)
        .method("calculateSignalLevel", |_: &(), _: &Env, signal: i32| bars(signal))
        .method("acquireWifiLock", |_: &(), _: &Env| true)
        .method("releaseWifiLock", |_: &(), _: &Env| true)
        .method("updateWifiLockWorkSource", quiet)
        .method("acquireMulticastLock", quiet)
        .method("releaseMulticastLock", quiet)
        .method("isMulticastEnabled", |_: &(), _: &Env| true)
        .method("registerScanResultsCallback", |_: &(), env: &Env, callback: Ref| {
            env.vm().extension::<Waiting>().0.lock().push(Arc::new(env.global(callback)));
        })
        .method("unregisterScanResultsCallback", |_: &(), env: &Env, callback: Ref| {
            env.vm().extension::<Waiting>().0.lock().retain(|c| c.get(env) != callback);
        })
        .build(env)
}
