//! Sensors and cameras.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::fits::refuse;
use crate::Failure;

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

    /// Path of a picture or film on this computer that the camera sees. It fills the picture of the camera. Apps often show and read only
    /// the middle, so a code there takes at most a third of the width.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
}

/// The longest side of a sensor, in pixels. No phone has more than half of it.
const MOST: u64 = 32_768;

impl Camera {
    /// What is right alone and does not fit a camera. `at` is its place in the list.
    pub(super) fn check(&self, at: usize) -> Result<(), Failure> {
        let own = format!("device.cameras[{at}]");
        if let Some(degrees) = self.orientation.filter(|degrees| degrees % 90 != 0) {
            return refuse(format!("{own}.orientation is {degrees}. It must be 0, 90, 180 or 270."));
        }
        for (name, side) in [("width", self.width), ("height", self.height)] {
            if let Some(side) = side.filter(|side| *side > MOST) {
                return refuse(format!("{own}.{name} is {side}. It must not be over {MOST}."));
            }
        }
        for (name, all) in [("focal_lengths", &self.focal_lengths), ("apertures", &self.apertures)] {
            if let Some(wrong) = all.iter().flatten().find(|value| **value <= 0.0) {
                return refuse(format!("{own}.{name} has {wrong}. Each one must be over 0."));
            }
        }
        for (name, side) in [("sensor_width", self.sensor_width), ("sensor_height", self.sensor_height)] {
            if side.is_some_and(|side| side <= 0.0) {
                return refuse(format!("{own}.{name} is 0. It must be over 0."));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::Phone;

    #[test]
    fn a_camera_fits_a_phone() {
        let read = |camera: Value| Phone::read(&json!({ "cameras": [{ "facing": "back" }, camera] }));
        assert!(
            read(json!({ "facing": "front", "orientation": 270, "width": 4080, "height": 3072 })).is_ok()
        );
        for (wrong, field) in [
            (json!({ "facing": "front", "orientation": 45 }), "orientation is 45"),
            (json!({ "facing": "front", "width": 1_000_000 }), "width is 1000000"),
            (json!({ "facing": "front", "apertures": [1.8, 0.0] }), "apertures has 0"),
            (json!({ "facing": "front", "sensor_height": 0 }), "sensor_height is 0"),
        ] {
            let text = read(wrong).unwrap_err().to_string();
            assert!(text.contains("device.cameras[1].") && text.contains(field), "{text}");
        }
    }
}
