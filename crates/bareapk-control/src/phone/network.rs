//! Networks, the SIM card and Bluetooth.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::is_absent;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum NetworkKind {
    Wifi,
    Mobile,
    Ethernet,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum WifiStandard {
    N,
    Ac,
    Ax,
    Be,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum WifiSecurity {
    Open,
    Wpa2,
    Wpa3,
}

/// Another network.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[allow(missing_docs)]
pub struct NearbyWifi {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssid: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^([0-9A-Fa-f]{2}:){5}[0-9A-Fa-f]{2}$"))]
    pub bssid: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 2400, max = 7200))]
    pub frequency_mhz: Option<u32>,

    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = -120, max = 0))]
    pub rssi_dbm: Option<i32>,
}

/// The Wi-Fi network in use.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Wifi {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssid: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^([0-9A-Fa-f]{2}:){5}[0-9A-Fa-f]{2}$"))]
    pub bssid: Option<String>,

    /// Of the phone. Apps get `02:00:00:00:00:00`, as on a phone.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^([0-9A-Fa-f]{2}:){5}[0-9A-Fa-f]{2}$"))]
    pub mac_address: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 2400, max = 7200))]
    pub frequency_mhz: Option<u32>,

    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = -120, max = 0))]
    pub rssi_dbm: Option<i32>,

    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1))]
    pub link_mbps: Option<u64>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub standard: Option<WifiStandard>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub security: Option<WifiSecurity>,

    /// Other networks for a scan.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nearby: Option<Vec<NearbyWifi>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum MobileType {
    #[serde(rename = "2g")]
    G2,
    #[serde(rename = "3g")]
    G3,
    #[serde(rename = "lte")]
    Lte,
    #[serde(rename = "5g")]
    G5,
}

/// The tower in use.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Cell {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^\d{3}$"))]
    pub mcc: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^\d{2,3}$"))]
    pub mnc: Option<String>,

    /// TAC or LAC.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub area: Option<u64>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,

    /// PCI.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub physical_id: Option<u64>,

    /// EARFCN or NRARFCN.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<u64>,
}

/// The mobile network.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Mobile {
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<MobileType>,

    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = -140, max = -40))]
    pub signal_dbm: Option<i32>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_roaming: Option<bool>,

    /// The tower in use.
    #[serde(skip_serializing_if = "is_absent")]
    pub cell: Cell,
}

/// What the phone is connected to. The way to the internet stays with `proxy` and `offline`, and the public address comes from
/// there.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Network {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<NetworkKind>,

    /// Show a VPN.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_vpn: Option<bool>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_metered: Option<bool>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_airplane: Option<bool>,

    /// Local addresses, such as `192.168.1.23/24`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub addresses: Option<Vec<String>>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub gateway: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub dns: Option<Vec<String>>,

    #[serde(skip_serializing_if = "is_absent")]
    pub wifi: Wifi,

    #[serde(skip_serializing_if = "is_absent")]
    pub mobile: Mobile,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum SimState {
    Ready,
    Absent,
    PinRequired,
}

/// The SIM card. An app sees each value only with the permission that it needs on a phone.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Sim {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<SimState>,

    /// MCC and MNC, such as `26201`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^\d{5,6}$"))]
    pub operator: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub operator_name: Option<String>,

    /// Two small letters, such as `de`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^[a-z]{2}$"))]
    pub country: Option<String>,

    /// One for each slot. The check digit must be right.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = 2), inner(regex(pattern = r"^\d{15}$")))]
    pub imei: Option<Vec<String>>,

    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^\d{14,15}$"))]
    pub imsi: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^\d{19,20}$"))]
    pub iccid: Option<String>,

    /// Such as `+4915112345678`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0, max = 2))]
    pub slots: Option<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum PairedKind {
    Headset,
    Speaker,
    Watch,
    Car,
    Computer,
    Phone,
    Keyboard,
    Other,
}

/// A device that is paired.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Paired {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^([0-9A-Fa-f]{2}:){5}[0-9A-Fa-f]{2}$"))]
    pub address: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<PairedKind>,
}

/// Bluetooth.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Bluetooth {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_on: Option<bool>,

    /// Apps get `02:00:00:00:00:00`, as on a phone.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^([0-9A-Fa-f]{2}:){5}[0-9A-Fa-f]{2}$"))]
    pub address: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub paired: Option<Vec<Paired>>,
}
