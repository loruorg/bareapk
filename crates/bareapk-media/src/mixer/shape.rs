//! Curves that change the volume of a track over time, for soft starts and ends.

/// How values between two points of a curve are found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Between {
    /// The value of the point before.
    Step,
    Linear,
    Cubic,
    /// Cubic without values outside of the two points.
    Monotonic,
}

/// A curve from 0 to 1 in time, which takes `seconds`.
#[derive(Clone, Debug)]
pub struct Curve {
    pub seconds: f64,
    pub between: Between,
    /// Time and volume of each point, by time.
    pub points: Vec<(f32, f32)>,
    /// The volumes are in decibels.
    pub decibels: bool,
}

impl Curve {
    fn at(&self, x: f32) -> f32 {
        let p = &self.points;
        let next = p.partition_point(|(t, _)| *t <= x);
        let v = if p.is_empty() {
            1.0
        } else if next == 0 {
            p[0].1
        } else if next == p.len() {
            p[next - 1].1
        } else {
            let ((x0, y0), (x1, y1)) = (p[next - 1], p[next]);
            let (width, k) = (x1 - x0, (x - x0) / (x1 - x0));
            match self.between {
                Between::Step => y0,
                Between::Linear => y0 + (y1 - y0) * k,
                Between::Cubic | Between::Monotonic => {
                    let (m0, m1) = (self.slope(next - 1) * width, self.slope(next) * width);
                    let (k2, k3) = (k * k, k * k * k);
                    y0 * (2.0 * k3 - 3.0 * k2 + 1.0)
                        + m0 * (k3 - 2.0 * k2 + k)
                        + y1 * (3.0 * k2 - 2.0 * k3)
                        + m1 * (k3 - k2)
                }
            }
        };
        let v = if self.decibels { 10f32.powf(v / 20.0) } else { v };
        v.clamp(0.0, 1.0)
    }

    fn slope(&self, at: usize) -> f32 {
        let p = &self.points;
        let part = |a: usize, b: usize| (p[b].1 - p[a].1) / (p[b].0 - p[a].0);
        if at == 0 || at + 1 >= p.len() {
            return 0.0;
        }
        let (before, after) = (part(at - 1, at), part(at, at + 1));
        if self.between == Between::Monotonic {
            // A flat or turning place has no slope, and others not more than the curve can take.
            if before * after <= 0.0 { 0.0 } else { 2.0 * before * after / (before + after) }
        } else {
            (p[at + 1].1 - p[at - 1].1) / (p[at + 1].0 - p[at - 1].0)
        }
    }
}

/// A curve at work.
#[derive(Clone, Debug)]
pub struct Shaper {
    pub curve: Curve,
    /// Place on the curve, from 0 to 1.
    pub x: f32,
    pub back: bool,
    pub running: bool,
}

impl Shaper {
    pub fn volume(&self) -> f32 {
        self.curve.at(self.x)
    }

    /// Lets time pass.
    pub fn advance(&mut self, seconds: f64) {
        if self.running {
            let part = if self.curve.seconds > 0.0 { (seconds / self.curve.seconds) as f32 } else { 1.0 };
            self.x = (self.x + if self.back { -part } else { part }).clamp(0.0, 1.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn curve(between: Between, points: &[(f32, f32)]) -> Curve {
        Curve { seconds: 2.0, between, points: points.to_vec(), decibels: false }
    }

    #[test]
    fn curves_go_through_their_points() {
        let points = [(0.0, 0.0), (0.25, 0.8), (0.5, 0.2), (1.0, 1.0)];
        for between in [Between::Step, Between::Linear, Between::Cubic, Between::Monotonic] {
            let c = curve(between, &points);
            for (x, y) in points {
                assert!((c.at(x) - y).abs() < 1e-6, "{between:?} at {x}");
            }
        }
        assert!((curve(Between::Linear, &points).at(0.375) - 0.5).abs() < 1e-6);
        assert!((0..=100).all(|n| curve(Between::Monotonic, &points[..2]).at(n as f32 / 400.0) <= 0.8));
    }

    #[test]
    fn a_curve_runs_forward_and_back() {
        let mut s = Shaper {
            curve: curve(Between::Linear, &[(0.0, 0.0), (1.0, 1.0)]),
            x: 0.0,
            back: false,
            running: true,
        };
        s.advance(0.5);
        assert_eq!(s.volume(), 0.25);
        s.advance(5.0);
        assert_eq!(s.volume(), 1.0);
        s.back = true;
        s.advance(1.0);
        assert_eq!(s.volume(), 0.5);
        s.running = false;
        s.advance(1.0);
        assert_eq!(s.volume(), 0.5);
    }
}
