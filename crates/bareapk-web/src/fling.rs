//! A page that goes on after the finger has left it, with the friction of Android.

use std::time::Instant;

/// How fast the speed falls, from the natural logarithms of 0.78 and 0.9.
const DECELERATION: f32 = 2.358_201_8;
const FRICTION: f32 = 0.015;
/// The tension at which the curve of the platform changes.
const INFLEXION: f32 = 0.35;
/// Pixels per second and density below which a page stays where it is.
const LEAST: f32 = 50.0;

pub struct Fling {
    start: Instant,
    from: f32,
    distance: f32,
    /// In seconds.
    duration: f32,
}

impl Fling {
    /// `speed` is in pixels per second, positive to later parts of the page.
    pub fn new(speed: f32, density: f32) -> Option<Fling> {
        if speed.abs() < LEAST * density {
            return None;
        }
        // Gravity, inches in a metre, dots in an inch, and a factor for the look and feel.
        let force = 9.806_65 * 39.37 * density * 160.0 * 0.84;
        let depth = (INFLEXION * speed.abs() / (FRICTION * force)).ln();
        let duration = (depth / (DECELERATION - 1.0)).exp();
        let distance = FRICTION * force * (DECELERATION / (DECELERATION - 1.0) * depth).exp();
        Some(Fling { start: Instant::now(), from: 0.0, distance: distance.copysign(speed), duration })
    }

    pub fn from(mut self, y: i32) -> Fling {
        self.from = y as f32;
        self
    }

    /// The place at this moment, and whether the movement is over.
    pub fn now(&self) -> (i32, bool) {
        self.at(self.start.elapsed().as_secs_f32())
    }

    fn at(&self, seconds: f32) -> (i32, bool) {
        let part = (seconds / self.duration).clamp(0.0, 1.0);
        let gone = 1.0 - (1.0 - part).powf(DECELERATION);
        ((self.from + self.distance * gone).round() as i32, part >= 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_slows_down_and_ends() {
        assert!(Fling::new(50.0, 2.0).is_none());
        let fling = Fling::new(-8000.0, 2.625).unwrap().from(5000);
        let all: Vec<i32> = (0..=10).map(|i| fling.at(fling.duration * i as f32 / 10.0).0).collect();
        let steps: Vec<i32> = all.windows(2).map(|p| p[0] - p[1]).collect();
        assert!(steps.iter().all(|s| *s >= 0) && steps[0] > steps[8], "{steps:?}");
        assert_eq!(fling.at(100.0), (all[10], true));
        // The distance of the platform for this speed is a few screens at most.
        assert!((1000..6000).contains(&(5000 - all[10])), "{}", 5000 - all[10]);
    }
}
