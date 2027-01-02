//! What the sensors say that follow how the phone is held. All of them agree, because games and compasses take several together.

use crate::motion::Sample;

/// As many values as an event has room for.
pub(crate) const MOST: usize = 16;

/// Microtesla to the north and down, as in the middle of Europe. The upper side of the phone points to the north.
const FIELD: (f32, f32) = (20.0, 45.0);
/// How exact the direction is, in radians.
const NEAR: f32 = 0.05;

type Vector = [f32; 3];

fn dot(a: Vector, b: Vector) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Vector, b: Vector) -> Vector {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn unit(v: Vector) -> Option<Vector> {
    let length = dot(v, v).sqrt();
    (length > 1e-3).then(|| v.map(|part| part / length))
}

/// East, north and up in the directions of the phone.
fn world(gravity: Vector) -> [Vector; 3] {
    let up = unit(gravity).unwrap_or([0.0, 0.0, 1.0]);
    let flat = |v: Vector| {
        let along = dot(v, up);
        unit([v[0] - along * up[0], v[1] - along * up[1], v[2] - along * up[2]])
    };
    // A phone that stands points to the north with its back.
    let north = flat([0.0, 1.0, 0.0]).filter(|_| up[1].abs() < 0.999).or_else(|| flat([0.0, 0.0, -1.0]));
    let north = north.unwrap_or([0.0, 1.0, 0.0]);
    [cross(north, up), north, up]
}

/// The turn from the directions of the phone to those of the world, as a quaternion: x, y, z and w.
fn quaternion([east, north, up]: [Vector; 3]) -> [f32; 4] {
    let (m00, m11, m22) = (east[0], north[1], up[2]);
    let half = |v: f32| v.max(0.0).sqrt() / 2.0;
    let w = half(1.0 + m00 + m11 + m22);
    let sign = |size: f32, of: f32| if of < 0.0 { -size } else { size };
    [
        sign(half(1.0 + m00 - m11 - m22), up[1] - north[2]),
        sign(half(1.0 - m00 + m11 - m22), east[2] - up[0]),
        sign(half(1.0 - m00 - m11 + m22), north[0] - east[1]),
        w,
    ]
}

fn fill(parts: &[&[f32]]) -> Option<[f32; MOST]> {
    let mut all = [0.0; MOST];
    all.iter_mut().zip(parts.iter().copied().flatten()).for_each(|(to, from)| *to = *from);
    Some(all)
}

/// The values of a kind, which is one of `Sensor.TYPE_*`. None for one that does not feel how the phone is held.
pub(crate) fn felt(kind: i32, sample: &Sample) -> Option<[f32; MOST]> {
    let Sample { acceleration, gravity, turning } = sample;
    let axes = world(*gravity);
    let [east, north, up] = axes;
    let field: Vector = std::array::from_fn(|i| FIELD.0 * north[i] - FIELD.1 * up[i]);
    let turn = quaternion(axes);
    // Each axis is there.
    let used = [1.0; 3];
    match kind {
        1 => fill(&[acceleration]),
        2 => fill(&[&field]),
        3 => {
            let degrees = |v: f32| v.to_degrees();
            fill(&[&[degrees_of(east, north), degrees((-up[1]).asin()), degrees(up[0].asin())]])
        }
        4 => fill(&[turning]),
        9 => fill(&[gravity]),
        10 => fill(&[&std::array::from_fn::<f32, 3, _>(|i| acceleration[i] - gravity[i])]),
        11 | 20 => fill(&[&turn, &[NEAR]]),
        // The second three are what the phone takes away from the others, which is nothing here.
        14 => fill(&[&field]),
        15 => fill(&[&turn]),
        16 => fill(&[turning]),
        28 => fill(&[&turn]),
        35 => fill(&[acceleration]),
        38 => fill(&[acceleration, &used]),
        39 => fill(&[turning, &used]),
        40 => fill(&[acceleration, &[0.0; 3], &used]),
        41 => fill(&[turning, &[0.0; 3], &used]),
        42 => fill(&[&[degrees_of(east, north), NEAR.to_degrees()]]),
        _ => None,
    }
}

/// Where the upper side of the phone points, from 0 to 360.
fn degrees_of(east: Vector, north: Vector) -> f32 {
    east[1].atan2(north[1]).to_degrees().rem_euclid(360.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::motion::{GRAVITY, Motion, Tilt};

    /// What a phone on a table feels.
    const ON_A_TABLE: Sample =
        Sample { acceleration: [0.0, 0.0, GRAVITY], gravity: [0.0, 0.0, GRAVITY], turning: [0.0; 3] };

    fn near(a: &[f32], b: &[f32]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 2e-3)
    }

    fn held(right: f32, forward: f32) -> Sample {
        let motion = Motion::default();
        motion.tilt(Tilt { right, forward }, 1);
        motion.sample(10_000_000_000, 0)
    }

    #[test]
    fn a_phone_on_a_table_points_to_the_north() {
        assert!(near(&felt(11, &ON_A_TABLE).unwrap(), &[0.0, 0.0, 0.0, 1.0, NEAR]));
        assert!(near(&felt(2, &ON_A_TABLE).unwrap(), &[0.0, 20.0, -45.0]));
        assert!(near(&felt(3, &ON_A_TABLE).unwrap(), &[0.0; 3]));
        assert!(near(&felt(10, &ON_A_TABLE).unwrap(), &[0.0; 3]));
        assert!(felt(5, &ON_A_TABLE).is_none());
    }

    #[test]
    fn all_sensors_agree() {
        for (right, forward) in [(30.0, 0.0), (0.0, -40.0), (-25.0, 60.0), (0.0, -89.99), (80.0, 10.0)] {
            let sample = held(right, forward);
            let [x, y, z, w] = *felt(11, &sample).unwrap().first_chunk().unwrap();
            assert!((x * x + y * y + z * z + w * w - 1.0).abs() < 2e-3, "{right} {forward}");
            // The last row of the matrix that Android makes of it is what gravity says.
            let up = [2.0 * (x * z - w * y), 2.0 * (y * z + w * x), 1.0 - 2.0 * (x * x + y * y)];
            assert!(near(&up, &sample.gravity.map(|g| g / GRAVITY)), "{right} {forward}: {up:?} {sample:?}");
            // The field has the same size and the same angle to the ground in each position.
            let field = *felt(2, &sample).unwrap().first_chunk::<3>().unwrap();
            assert!((dot(field, field).sqrt() - 49.244).abs() < 0.01);
            assert!((dot(field, up) + 45.0).abs() < 0.05, "{right} {forward}");
        }
    }
}
