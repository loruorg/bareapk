//! A page in the browser: the sensors of the phone. Their events come as often as on a phone, as soon as a page wants them, and the
//! browser makes them by itself from the last values.

use serde_json::{Value, json};

use super::page::{Core, Place};
use crate::page::Motion;

/// Kinds of sensors, and whether each one tells a position.
const KINDS: [&str; 6] = [
    "accelerometer",
    "gravity",
    "linear-acceleration",
    "gyroscope",
    "relative-orientation",
    "absolute-orientation",
];

impl Core {
    /// Puts sensors of the phone in the place of those of the computer, which most often has none.
    pub(super) fn open_sensors(&self, place: &Place) {
        let rate = json!({ "available": true, "minimumFrequency": 1, "maximumFrequency": 60 });
        for kind in KINDS {
            let params = json!({ "enabled": true, "type": kind, "metadata": rate });
            place.send("Emulation.setSensorOverrideEnabled", params);
        }
        self.state.lock().told_motion = None;
        self.apply_motion(place);
    }

    /// Several movements in a row can have one order, which tells the last one.
    pub(super) fn apply_motion(&self, place: &Place) {
        let motion = {
            let mut state = self.state.lock();
            let motion = state.motion;
            if state.told_motion.replace(motion) == Some(motion) {
                return;
            }
            motion
        };
        for (kind, reading) in KINDS.into_iter().zip(readings(motion)) {
            place.send("Emulation.setSensorOverrideReadings", json!({ "type": kind, "reading": reading }));
        }
    }
}

fn readings(motion: Motion) -> [Value; 6] {
    let three = |[x, y, z]: [f32; 3]| json!({ "xyz": { "x": x, "y": y, "z": z } });
    let own: [f32; 3] = std::array::from_fn(|at| motion.acceleration[at] - motion.gravity[at]);
    let [x, y, z, w] = position(motion.gravity);
    let position = json!({ "quaternion": { "x": x, "y": y, "z": z, "w": w } });
    [
        three(motion.acceleration),
        three(motion.gravity),
        three(own),
        three(motion.turning),
        position.clone(),
        position,
    ]
}

/// The shortest turn that brings the phone from the table into the position in which it feels this pull, as a quaternion.
fn position(pull: [f32; 3]) -> [f32; 4] {
    let length = pull.iter().map(|v| v * v).sum::<f32>().sqrt();
    let [x, y, z] = pull.map(|v| v / length);
    // With its screen down, or without any pull, there is no shortest one.
    if !length.is_normal() || z < -0.999_999 {
        return if z < 0.0 { [1.0, 0.0, 0.0, 0.0] } else { [0.0, 0.0, 0.0, 1.0] };
    }
    let size = (2.0 * (1.0 + z)).sqrt();
    [y / size, -x / size, 0.0, size / 2.0]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pull_says_how_the_phone_is_held() {
        let near = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4);
        let half = std::f32::consts::FRAC_1_SQRT_2;
        assert!(near(position([0.0, 0.0, 9.8]), [0.0, 0.0, 0.0, 1.0]));
        assert!(near(position([0.0, 9.8, 0.0]), [half, 0.0, 0.0, half]));
        assert!(near(position([-9.8, 0.0, 0.0]), [0.0, half, 0.0, half]));
        assert!(near(position([0.0, 0.0, -9.8]), [1.0, 0.0, 0.0, 0.0]));
        assert!(near(position([0.0; 3]), [0.0, 0.0, 0.0, 1.0]));
    }
}
