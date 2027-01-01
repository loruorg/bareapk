//! What the phone is connected to. Where packets go stays with the options `proxy` and `offline`. A phone without a connection
//! has none for the app either.

use std::net::IpAddr;

use bareapk_control::Phone;
use bareapk_control::phone::{Change, Mobile, MobileType, Network, NetworkKind, Wifi, read_address};
use bareapk_os::{Connection, NetworkPolicy, Os};
use bareapk_vm::{Env, Ref, Thrown};

use super::Part;
use crate::device::Device;
use crate::services::activity::broadcasts::{self, broadcasts, put_int};
use crate::services::{network, telephony, traffic, wifi};
use crate::session::Session;

pub(super) const NETWORK: Part = Part {
    works: &["network"],
    fill: |_, session, phone| phone.network = seen(session),
    heard: |env, change| {
        network::tell_change(env)?;
        telephony::tell_change(env, change)
    },
    announce: |env, change| {
        traffic::network_changed(env, change);
        announce(env, change)
    },
    ..Part::new("network")
};

/// dBm, for a phone that nobody has described: near to its router, and in the middle of a town.
const WIFI_SIGNAL: i32 = -50;
const MOBILE_SIGNAL: i32 = -95;

/// The connection of the phone, before the options of the session have their say.
pub(crate) fn kind(phone: &Phone) -> NetworkKind {
    let is_airplane = phone.network.is_airplane.unwrap_or_default();
    match phone.network.kind {
        // Somebody can switch on the Wi-Fi in an airplane.
        Some(NetworkKind::Mobile) | None if is_airplane => NetworkKind::None,
        Some(kind) => kind,
        None => NetworkKind::Wifi,
    }
}

/// What the app is connected to now.
pub(crate) fn now(device: &Device, os: &Os) -> NetworkKind {
    if os.network_policy() == NetworkPolicy::Off { NetworkKind::None } else { kind(&device.phone()) }
}

pub(crate) fn is_vpn(device: &Device) -> bool {
    device.phone().network.is_vpn.unwrap_or_default()
}

pub(crate) fn is_metered(device: &Device) -> bool {
    let phone = device.phone();
    phone.network.is_metered.unwrap_or(kind(&phone) == NetworkKind::Mobile)
}

pub(crate) fn is_airplane(device: &Device) -> bool {
    device.phone().network.is_airplane.unwrap_or_default()
}

pub(crate) fn is_roaming(device: &Device) -> bool {
    device.phone().network.mobile.is_roaming.unwrap_or_default()
}

/// The name of an interface as phones have it.
pub(crate) fn interface(kind: NetworkKind) -> &'static str {
    match kind {
        NetworkKind::Mobile => "rmnet_data0",
        NetworkKind::Ethernet => "eth0",
        NetworkKind::Wifi | NetworkKind::None => "wlan0",
    }
}

fn read_ip(text: &str) -> Option<IpAddr> {
    text.parse().ok()
}

pub(crate) fn gateway(device: &Device) -> Option<IpAddr> {
    device.phone().network.gateway.as_deref().and_then(read_ip)
}

pub(crate) fn name_servers(device: &Device) -> Vec<IpAddr> {
    device.phone().network.dns.iter().flatten().filter_map(|text| read_ip(text)).collect()
}

/// Brings the connection to where programs look for it: their interfaces, and the way of packets.
pub(crate) fn apply(os: &Os, phone: &Phone, policy: NetworkPolicy) {
    let given = &phone.network;
    let kind = kind(phone);
    let addresses = given.addresses.as_ref();
    os.show_connection(Connection {
        name: Some(interface(kind).to_owned()),
        addresses: addresses.map(|all| all.iter().filter_map(|text| read_address(text)).collect()),
        has_tunnel: given.is_vpn.unwrap_or_default() && kind != NetworkKind::None,
    });
    os.set_network_policy(if kind == NetworkKind::None { NetworkPolicy::Off } else { policy });
}

/// The Wi-Fi with each value that an app can see.
pub(crate) fn wifi(device: &Device) -> Wifi {
    let given = device.phone().network.wifi.clone();
    Wifi {
        frequency_mhz: given.frequency_mhz.or(Some(5180)),
        rssi_dbm: given.rssi_dbm.or(Some(WIFI_SIGNAL)),
        link_mbps: given.link_mbps.or(Some(100)),
        ..given
    }
}

/// The mobile network with each value that an app can see.
pub(crate) fn mobile(device: &Device) -> Mobile {
    let given = device.phone().network.mobile.clone();
    Mobile {
        kind: given.kind.or(Some(MobileType::Lte)),
        signal_dbm: given.signal_dbm.or(Some(MOBILE_SIGNAL)),
        is_roaming: given.is_roaming.or(Some(false)),
        ..given
    }
}

fn seen(session: &Session) -> Network {
    let (device, os) = (&session.device, &session.os);
    let kind = now(device, os);
    let shown = network::addresses(os).into_iter().map(|(ip, length)| format!("{ip}/{length}"));
    let given = device.phone().network.clone();
    Network {
        kind: Some(kind),
        is_vpn: Some(is_vpn(device)),
        is_metered: Some(is_metered(device)),
        is_airplane: Some(is_airplane(device)),
        addresses: given.addresses.clone().or_else(|| Some(shown.collect())),
        wifi: if kind == NetworkKind::Wifi { wifi(device) } else { given.wifi.clone() },
        mobile: if kind == NetworkKind::Mobile { mobile(device) } else { given.mobile.clone() },
        ..given
    }
}

/// Tells all apps about the connection, and about the switch for airplanes.
fn announce(env: &Env, change: &Change) -> Result<(), Thrown> {
    if !broadcasts::exist(env.vm()) {
        return Ok(());
    }
    let all = broadcasts(env);
    let airplane = |phone: &Phone| phone.network.is_airplane.unwrap_or_default();
    let is_on = airplane(&change.phone);
    if is_on != airplane(&change.before) {
        all.send_system(env, "android.intent.action.AIRPLANE_MODE", |intent| {
            let types = "(Ljava/lang/String;Z)Landroid/content/Intent;";
            env.call::<Ref>(intent, "putExtra", types, (env.new_string("state")?, is_on)).map(drop)
        })?;
    }
    let shown = |phone: &Phone| (kind(phone), phone.network.is_vpn.unwrap_or_default());
    if shown(&change.before) != shown(&change.phone) {
        network::announce(env)?;
    }
    let signal = |phone: &Phone| phone.network.wifi.rssi_dbm.unwrap_or(WIFI_SIGNAL);
    if signal(&change.before) != signal(&change.phone) {
        let signal = signal(&change.phone);
        all.send_system(env, "android.net.wifi.RSSI_CHANGED", |intent| {
            put_int(env, intent, "newRssi", signal)
        })?;
    }
    if change.has("network.wifi.nearby") {
        wifi::announce_scan(env)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn phone(network: serde_json::Value) -> Phone {
        Phone::default().change(&json!({ "network": network })).unwrap().phone
    }

    #[test]
    fn an_airplane_has_no_mobile_network() {
        let kinds = [
            (json!({}), NetworkKind::Wifi),
            (json!({ "is_airplane": true }), NetworkKind::None),
            (json!({ "is_airplane": true, "kind": "mobile" }), NetworkKind::None),
            (json!({ "is_airplane": true, "kind": "wifi" }), NetworkKind::Wifi),
            (json!({ "kind": "mobile" }), NetworkKind::Mobile),
        ];
        for (network, expected) in kinds {
            assert_eq!(kind(&phone(network.clone())), expected, "{network}");
        }
    }
}
