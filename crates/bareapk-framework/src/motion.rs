//! How a person holds the device, and what its sensors say then.
//!
//! The device lies on a table until somebody tilts it. A tilt is a movement and no jump, because games take the difference of
//! two values for the speed, and the gyroscope has to agree with both.

use parking_lot::Mutex;

/// Meters per second squared, as `SensorManager.STANDARD_GRAVITY`.
pub(crate) const GRAVITY: f32 = 9.80665;
/// Degrees per second of a movement.
const SPEED: f32 = 240.0;
const SECOND: f32 = 1e9;
/// How long after a movement the sensors still count as used.
const REST: i64 = 2_000_000_000;

/// Degrees from the position on the table, as a person sees the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Tilt {
    /// The right side goes down.
    pub right: f32,
    /// The upper side goes down.
    pub forward: f32,
}

#[derive(Clone, Copy, Debug, Default)]
struct Movement {
    from: Tilt,
    to: Tilt,
    /// Time of the clock of the system in nanoseconds.
    began: i64,
    /// A value of the accelerometer that a tool has set, in the directions of the device.
    fixed: Option<[f32; 3]>,
}

#[derive(Default)]
pub(crate) struct Motion(Mutex<Movement>);

/// Values of all sensors at one moment, in the directions of the device.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Sample {
    pub acceleration: [f32; 3],
    pub gravity: [f32; 3],
    /// Radians per second around each direction.
    pub turning: [f32; 3],
}

impl Movement {
    /// Seconds from the start to the end.
    fn length(&self) -> f32 {
        let way = (self.to.right - self.from.right).abs().max((self.to.forward - self.from.forward).abs());
        way / SPEED
    }

    fn end(&self) -> i64 {
        self.began + (self.length() * SECOND) as i64
    }

    fn at(&self, now: i64) -> Tilt {
        let length = self.length();
        let part =
            if length > 0.0 { ((now - self.began) as f32 / SECOND / length).clamp(0.0, 1.0) } else { 1.0 };
        let between = |a: f32, b: f32| a + (b - a) * part;
        Tilt {
            right: between(self.from.right, self.to.right),
            forward: between(self.from.forward, self.to.forward),
        }
    }
}

impl Movement {
    /// Degrees per second to the right and forward, on average between two times.
    fn speed(&self, last: i64, now: i64) -> (f32, f32) {
        let last = last.max(self.began);
        if last < now {
            let (before, tilt, time) = (self.at(last), self.at(now), (now - last) as f32 / SECOND);
            return ((tilt.right - before.right) / time, (tilt.forward - before.forward) / time);
        }
        let length = if now < self.end() { self.length() } else { f32::INFINITY };
        ((self.to.right - self.from.right) / length, (self.to.forward - self.from.forward) / length)
    }
}

impl Motion {
    pub fn tilt(&self, to: Tilt, now: i64) {
        let mut movement = self.0.lock();
        *movement = Movement { from: movement.at(now), to, began: now, fixed: None };
    }

    /// The same position for the next process, whose clock can be another one.
    pub fn at_rest(&self) -> Self {
        let Movement { to, fixed, .. } = *self.0.lock();
        Self(Mutex::new(Movement { from: to, to, began: 0, fixed }))
    }

    /// Sets what the accelerometer says, whatever that means for the position of the device.
    pub fn accelerate(&self, value: [f32; 3], now: i64) {
        *self.0.lock() = Movement { began: now, fixed: Some(value), ..Movement::default() };
    }

    /// True while the device moves or is held in another way than on the table. Else the values stay the same, and nobody
    /// needs them again.
    pub fn is_used(&self, now: i64) -> bool {
        let movement = self.0.lock();
        movement.to != Tilt::default()
            || movement.fixed.is_some_and(|[x, y, z]| x != 0.0 || y != 0.0 || (z - GRAVITY).abs() > 0.1)
            || (movement.began != 0 && now - movement.end() < REST)
    }

    /// `rotation` is one of `Surface.ROTATION_*`: how the picture on the screen is turned against the device.
    pub fn sample(&self, now: i64, rotation: i32) -> Sample {
        self.sample_since(now, now, rotation)
    }

    /// The same for somebody who has read the sensors before, at the time `last`. An app adds up what the gyroscope says, so a
    /// movement that was over between the two looks counts too.
    pub fn sample_since(&self, last: i64, now: i64, rotation: i32) -> Sample {
        let movement = *self.0.lock();
        if let Some(value) = movement.fixed {
            return Sample { acceleration: value, gravity: value, turning: [0.0; 3] };
        }
        let tilt = movement.at(now);
        let (right, forward) = (tilt.right.to_radians(), tilt.forward.to_radians());
        // The table pushes the device up. A side that goes down gets less of that, and the other one more.
        let side = [-right.sin() * forward.cos(), -forward.sin(), right.cos() * forward.cos()];
        let gravity = turn(side.map(|v| v * GRAVITY), rotation);
        let (right, forward) = movement.speed(last, now);
        let turning = turn([-forward.to_radians(), right.to_radians(), 0.0], rotation);
        Sample { acceleration: gravity, gravity, turning }
    }
}

/// From the directions of the picture to those of the device.
fn turn([x, y, z]: [f32; 3], rotation: i32) -> [f32; 3] {
    match rotation {
        0 => [x, y, z],
        1 => [y, -x, z],
        2 => [-x, -y, z],
        _ => [-y, x, z],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LATER: i64 = 1_000_000_000;

    fn near(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3)
    }

    #[test]
    fn a_device_on_a_table_says_so() {
        let motion = Motion::default();
        for rotation in 0..4 {
            let sample = motion.sample(5, rotation);
            assert!(near(sample.acceleration, [0.0, 0.0, GRAVITY]), "{sample:?}");
            assert!(near(sample.turning, [0.0; 3]), "{sample:?}");
        }
        assert!(!motion.is_used(5));
    }

    #[test]
    fn a_side_that_goes_down_gets_a_negative_value() {
        let motion = Motion::default();
        motion.tilt(Tilt { right: 30.0, forward: 0.0 }, 1);
        let half = GRAVITY / 2.0;
        assert!(near(motion.sample(LATER, 0).gravity, [-half, 0.0, GRAVITY * 0.866_025_4]));
        // Held sideways, the right side of the picture is the lower side of the device.
        assert!(near(motion.sample(LATER, 1).gravity, [0.0, half, GRAVITY * 0.866_025_4]));
        assert!(near(motion.sample(LATER, 3).gravity, [0.0, -half, GRAVITY * 0.866_025_4]));
        assert!(near(motion.at_rest().sample(0, 0).gravity, [-half, 0.0, GRAVITY * 0.866_025_4]));
        motion.tilt(Tilt { right: 0.0, forward: -30.0 }, LATER);
        assert!(near(motion.sample(2 * LATER, 0).gravity, [0.0, half, GRAVITY * 0.866_025_4]));
    }

    #[test]
    fn a_tilt_is_a_movement() {
        let motion = Motion::default();
        motion.tilt(Tilt { right: 24.0, forward: 0.0 }, 1);
        // A tenth of a second for 24 degrees, and here half of it is over.
        let middle = motion.sample(50_000_001, 0);
        assert!((middle.gravity[0] + GRAVITY * 12f32.to_radians().sin()).abs() < 1e-2, "{middle:?}");
        assert!(near(middle.turning, [0.0, SPEED.to_radians(), 0.0]), "{middle:?}");
        assert!(near(motion.sample(LATER, 0).turning, [0.0; 3]));
        // Back from the middle of the way, without a jump.
        motion.tilt(Tilt::default(), 50_000_001);
        let back = motion.sample(50_000_001, 0);
        assert!((back.gravity[0] - middle.gravity[0]).abs() < 1e-3);
        assert!(back.turning[1] < 0.0);
    }

    #[test]
    fn a_late_look_sees_the_whole_turn() {
        let motion = Motion::default();
        motion.tilt(Tilt { right: 30.0, forward: 0.0 }, LATER);
        // The turn has taken an eighth of a second, and the look comes half a second after its begin.
        let late = motion.sample_since(0, LATER * 3 / 2, 0).turning;
        assert!(near(late, [0.0, 60f32.to_radians(), 0.0]), "{late:?}");
        assert!(near(motion.sample_since(LATER * 3 / 2, 2 * LATER, 0).turning, [0.0; 3]));
    }

    #[test]
    fn the_sensors_rest_some_time_after_the_last_movement() {
        let motion = Motion::default();
        motion.tilt(Tilt { right: 10.0, forward: 0.0 }, 1);
        assert!(motion.is_used(100 * LATER));
        motion.tilt(Tilt::default(), 100 * LATER);
        assert!(motion.is_used(101 * LATER));
        assert!(!motion.is_used(103 * LATER));
        motion.accelerate([1.0, 2.0, 3.0], 104 * LATER);
        assert_eq!(motion.sample(200 * LATER, 1).acceleration, [1.0, 2.0, 3.0]);
        assert!(motion.is_used(200 * LATER));
        // This is the table again.
        motion.accelerate([0.0, 0.0, 9.81], 201 * LATER);
        assert!(motion.is_used(202 * LATER) && !motion.is_used(204 * LATER));
    }
}
