//! Who made the phone, and its system.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::is_absent;

/// Who made the phone and which one it is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Identity {
    /// `Build.BRAND`, such as `google`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brand: Option<String>,

    /// `Build.MANUFACTURER`, such as `Google`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manufacturer: Option<String>,

    /// `Build.MODEL`, such as `Pixel 8`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,

    /// `Build.DEVICE`, such as `shiba`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,

    /// `Build.PRODUCT`. Without it: `device`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub product: Option<String>,

    /// `Build.BOARD`. Without it: `device`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub board: Option<String>,

    /// `Build.HARDWARE`. Without it: `device`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hardware: Option<String>,

    /// `ro.board.platform`, such as `zuma`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,

    /// `Build.SOC_MANUFACTURER`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub soc_manufacturer: Option<String>,

    /// `Build.SOC_MODEL`, such as `Tensor G3`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub soc_model: Option<String>,

    /// `Build.BOOTLOADER`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bootloader: Option<String>,

    /// `Build.getRadioVersion()`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radio: Option<String>,

    /// Serial number, for those who may read it. Others get `unknown`, as on a phone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,

    /// `Settings.Secure.ANDROID_ID`, 16 hexadecimal digits. Each app gets its own value made from this one, as on a phone.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^[0-9a-f]{16}$"))]
    pub android_id: Option<String>,

    /// The name that the person gave the phone. Settings, Bluetooth and the network use it. Without it: `model`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// System properties of each partition, such as `ro.miui.ui.version.name`. `getprop` shows all of them, and the `build.prop` of a
/// partition shows its own. Without an entry, the names of a partition (`ro.product.vendor.model`, `ro.vendor.build.fingerprint`,
/// ...) follow `identity` and `build`. An entry wins for its own partition only. A name without a partition (`ro.product.model`,
/// `ro.build.fingerprint`, ...) that `identity` or `build` makes is an error that names that field.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Properties {
    /// Properties of `system`.
    #[serde(skip_serializing_if = "is_absent")]
    pub system: BTreeMap<String, String>,

    /// Properties of `system_ext`.
    #[serde(skip_serializing_if = "is_absent")]
    pub system_ext: BTreeMap<String, String>,

    /// Properties of `product`.
    #[serde(skip_serializing_if = "is_absent")]
    pub product: BTreeMap<String, String>,

    /// Properties of `vendor`.
    #[serde(skip_serializing_if = "is_absent")]
    pub vendor: BTreeMap<String, String>,

    /// Properties of `odm`.
    #[serde(skip_serializing_if = "is_absent")]
    pub odm: BTreeMap<String, String>,

    /// Properties of `bootimage`.
    #[serde(skip_serializing_if = "is_absent")]
    pub bootimage: BTreeMap<String, String>,
}

/// The system of the phone. It is always Android 14.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Build {
    /// `Build.ID`, such as `AP2A.240805.005`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,

    /// `Build.DISPLAY`. Without it: `id`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,

    /// `Build.VERSION.INCREMENTAL`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub incremental: Option<String>,

    /// Such as `2024-08-05`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = r"^\d{4}-\d{2}-\d{2}$"))]
    pub security_patch: Option<String>,

    /// `Build.TIME` in milliseconds since 1970. Without it: the day of `security_patch`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time: Option<u64>,

    /// Without it: `user`.
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,

    /// Without it: `release-keys`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<String>,

    /// `Build.USER`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,

    /// `Build.HOST`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,

    /// `Build.VERSION.BASE_OS`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_os: Option<String>,

    /// `Build.FINGERPRINT`. Without it, it is made from the other fields. When it says something else than they do, `start` fails
    /// and names both.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,

    /// `ro.product.first_api_level`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 34))]
    pub first_api_level: Option<u8>,

    /// `uname -r`, such as `5.15.148-android14-11-g...`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kernel_release: Option<String>,

    /// `uname -v`. Without it, it has the time of the build.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kernel_version: Option<String>,

    /// System properties of each partition, such as `ro.miui.ui.version.name`. `getprop` shows all of them, and the `build.prop`
    /// of a partition shows its own. Without an entry, the names of a partition (`ro.product.vendor.model`,
    /// `ro.vendor.build.fingerprint`, ...) follow `identity` and `build`. An entry wins for its own partition only. A name
    /// without a partition (`ro.product.model`, `ro.build.fingerprint`, ...) that `identity` or `build` makes is an error that
    /// names that field.
    #[serde(skip_serializing_if = "is_absent")]
    pub properties: Properties,
}
