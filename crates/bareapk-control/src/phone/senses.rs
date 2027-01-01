//! Sensors and cameras.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A sensor.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Sensor {
    /// Such as `android.sensor.accelerometer`.
    #[serde(rename = "type")]
    pub kind: String,

    /// Such as `LSM6DSV Accelerometer`.
    pub name: String,

    /// Such as `STMicro`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<f64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<f64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0))]
    pub power_ma: Option<f64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_delay_us: Option<u64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_delay_us: Option<u64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_wake_up: Option<bool>,

    /// Values at rest. `tilt` and `set_acceleration` still move accelerometer, gravity and gyroscope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = 16))]
    pub values: Option<Vec<f64>>,

    /// Size of the small changes at rest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0))]
    pub noise: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum Facing {
    Back,
    Front,
    External,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum CameraLevel {
    Limited,
    Full,
    #[serde(rename = "level_3")]
    Level3,
    External,
}

/// A camera.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Camera {
    pub facing: Facing,

    /// Degrees.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0, max = 270))]
    pub orientation: Option<u32>,

    /// Pixels of the sensor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1))]
    pub width: Option<u64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1))]
    pub height: Option<u64>,

    /// Millimeters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focal_lengths: Option<Vec<f64>>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apertures: Option<Vec<f64>>,

    /// Millimeters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0))]
    pub sensor_width: Option<f64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0))]
    pub sensor_height: Option<f64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_flash: Option<bool>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<CameraLevel>,

    /// Path of a picture or film on this computer that the camera sees.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
}
