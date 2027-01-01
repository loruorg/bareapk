//! The battery.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum BatteryStatus {
    Charging,
    Discharging,
    Full,
    NotCharging,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum Plugged {
    None,
    Ac,
    Usb,
    Wireless,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum BatteryHealth {
    Good,
    Overheat,
    Dead,
    OverVoltage,
    Cold,
}

/// The battery.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Battery {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0, max = 100))]
    pub percent: Option<u8>,

    /// Without it: from `plugged` and `percent`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<BatteryStatus>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugged: Option<Plugged>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub health: Option<BatteryHealth>,

    /// Degrees Celsius.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = -30, max = 90))]
    pub temperature: Option<f64>,

    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0, max = 20000))]
    pub voltage_mv: Option<u32>,

    /// Negative while it is discharged.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_ma: Option<i64>,

    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1))]
    pub capacity_mah: Option<u64>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub cycles: Option<u64>,

    /// Such as `Li-ion`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub technology: Option<String>,

    /// Battery saver.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_power_save: Option<bool>,

    /// Percent that it loses for each hour, or gains while plugged in. Without it the level stays.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0, max = 100))]
    pub drain_per_hour: Option<f64>,
}
