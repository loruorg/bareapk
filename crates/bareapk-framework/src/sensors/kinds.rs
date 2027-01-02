//! The kinds of sensors that Android knows, with what a usual one of each kind says about itself.

use crate::motion::GRAVITY;

/// When a sensor has something to say: `Sensor.REPORTING_MODE_*`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// As often as an app has asked for.
    Continuous = 0,
    /// At the start, and when its value is another one.
    OnChange = 1,
    /// Once, and then it is off.
    OneShot = 2,
    /// When something happens, such as a step.
    Special = 3,
}

pub(crate) struct Kind {
    /// The name without `android.sensor.`.
    pub name: &'static str,
    /// `Sensor.TYPE_*`.
    pub number: i32,
    pub mode: Mode,
    /// How many values an event has.
    pub count: usize,
    /// It reports also while the phone sleeps.
    pub wakes: bool,
    pub range: f32,
    pub resolution: f32,
    /// What it says on a table in a room, for kinds whose values do not come from how the phone is held.
    pub rest: &'static [f32],
}

/// `Sensor.TYPE_DEVICE_PRIVATE_BASE`: kinds of a maker have numbers from here on.
pub(crate) const OF_MAKERS: i32 = 0x1_0000;

const PREFIX: &str = "android.sensor.";

const fn kind(
    name: &'static str,
    number: i32,
    mode: Mode,
    count: usize,
    range: f32,
    resolution: f32,
) -> Kind {
    Kind { name, number, mode, count, wakes: false, range, resolution, rest: &[] }
}

const fn resting(of: Kind, rest: &'static [f32]) -> Kind {
    Kind { rest, ..of }
}

const fn waking(of: Kind) -> Kind {
    Kind { wakes: true, ..of }
}

use Mode::{Continuous, OnChange, OneShot, Special};

/// Radians per second of a gyroscope, and microtesla of a compass.
const TURNS: f32 = 34.9;
const MAGNET: f32 = 4912.0;

pub(crate) static KINDS: [Kind; 41] = [
    kind("accelerometer", 1, Continuous, 3, 4.0 * GRAVITY, 0.001),
    kind("magnetic_field", 2, Continuous, 3, MAGNET, 0.15),
    kind("orientation", 3, Continuous, 3, 360.0, 0.01),
    kind("gyroscope", 4, Continuous, 3, TURNS, 0.001),
    resting(kind("light", 5, OnChange, 1, 43_000.0, 1.0), &[200.0]),
    resting(kind("pressure", 6, Continuous, 1, 1100.0, 0.01), &[1013.25]),
    resting(kind("temperature", 7, OnChange, 1, 85.0, 0.1), &[22.0]),
    resting(waking(kind("proximity", 8, OnChange, 1, 5.0, 5.0)), &[5.0]),
    kind("gravity", 9, Continuous, 3, GRAVITY, 0.001),
    kind("linear_acceleration", 10, Continuous, 3, 4.0 * GRAVITY, 0.001),
    kind("rotation_vector", 11, Continuous, 5, 1.0, 1e-7),
    resting(kind("relative_humidity", 12, OnChange, 1, 100.0, 0.1), &[45.0]),
    resting(kind("ambient_temperature", 13, OnChange, 1, 85.0, 0.1), &[22.0]),
    kind("magnetic_field_uncalibrated", 14, Continuous, 6, MAGNET, 0.15),
    kind("game_rotation_vector", 15, Continuous, 4, 1.0, 1e-7),
    kind("gyroscope_uncalibrated", 16, Continuous, 6, TURNS, 0.001),
    waking(kind("significant_motion", 17, OneShot, 1, 1.0, 1.0)),
    kind("step_detector", 18, Special, 1, 1.0, 1.0),
    resting(kind("step_counter", 19, OnChange, 1, 4_294_967_300.0, 1.0), &[0.0]),
    kind("geomagnetic_rotation_vector", 20, Continuous, 5, 1.0, 1e-7),
    resting(kind("heart_rate", 21, OnChange, 1, 255.0, 1.0), &[0.0]),
    waking(kind("tilt_detector", 22, Special, 1, 1.0, 1.0)),
    waking(kind("wake_gesture", 23, OneShot, 1, 1.0, 1.0)),
    waking(kind("glance_gesture", 24, OneShot, 1, 1.0, 1.0)),
    waking(kind("pick_up_gesture", 25, OneShot, 1, 1.0, 1.0)),
    waking(kind("wrist_tilt_gesture", 26, Special, 1, 1.0, 1.0)),
    resting(kind("device_orientation", 27, OnChange, 1, 3.0, 1.0), &[0.0]),
    kind("pose_6dof", 28, Continuous, 15, 1.0, 1e-6),
    waking(kind("stationary_detect", 29, OneShot, 1, 1.0, 1.0)),
    waking(kind("motion_detect", 30, OneShot, 1, 1.0, 1.0)),
    kind("heart_beat", 31, Special, 1, 1.0, 0.01),
    kind("dynamic_sensor_meta", 32, Special, 2, 1.0, 1.0),
    resting(waking(kind("low_latency_offbody_detect", 34, OnChange, 1, 1.0, 1.0)), &[1.0]),
    kind("accelerometer_uncalibrated", 35, Continuous, 6, 4.0 * GRAVITY, 0.001),
    resting(waking(kind("hinge_angle", 36, OnChange, 1, 360.0, 1.0)), &[180.0]),
    kind("head_tracker", 37, Continuous, 7, 1.0, 1e-6),
    kind("accelerometer_limited_axes", 38, Continuous, 6, 4.0 * GRAVITY, 0.001),
    kind("gyroscope_limited_axes", 39, Continuous, 6, TURNS, 0.001),
    kind("accelerometer_limited_axes_uncalibrated", 40, Continuous, 9, 4.0 * GRAVITY, 0.001),
    kind("gyroscope_limited_axes_uncalibrated", 41, Continuous, 9, TURNS, 0.001),
    kind("heading", 42, Continuous, 2, 360.0, 0.1),
];

/// The kind with a name such as `android.sensor.light`. None for one of a maker.
pub(crate) fn by_name(name: &str) -> Option<&'static Kind> {
    let name = name.strip_prefix(PREFIX)?;
    KINDS.iter().find(|kind| kind.name == name)
}

impl Kind {
    pub fn full_name(&self) -> String {
        format!("{PREFIX}{}", self.name)
    }

    /// The permission that an app needs to hear it.
    pub fn permission(&self) -> Option<&'static str> {
        match self.number {
            18 | 19 => Some("android.permission.ACTIVITY_RECOGNITION"),
            21 | 31 => Some("android.permission.BODY_SENSORS"),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_is_there_once() {
        assert!(KINDS.windows(2).all(|pair| pair[0].number < pair[1].number));
        assert_eq!(by_name("android.sensor.proximity").map(|k| (k.number, k.wakes)), Some((8, true)));
        assert!(by_name("com.example.sensor.double_tap").is_none() && by_name("light").is_none());
        // Whoever does not follow how the phone is held says something at rest, unless something has to happen first.
        for kind in KINDS.iter().filter(|k| k.mode == OnChange) {
            assert_eq!(kind.rest.len(), kind.count, "{}", kind.name);
        }
    }
}
