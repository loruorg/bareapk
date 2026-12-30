//! Interpolators: how far an animation is at each part of its time.

use std::f32::consts::PI;

/// A function from the part of the time to the part of the way. Both run from 0 to 1, and some curves go beyond that.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Curve {
    #[default]
    AccelerateDecelerate,
    Linear,
    Accelerate(f32),
    Decelerate(f32),
    Anticipate(f32),
    Overshoot(f32),
    AnticipateOvershoot(f32),
    Bounce,
    /// A sine with this number of turns.
    Cycle(f32),
    /// Points of a curve, with increasing times.
    Points(Vec<f32>, Vec<f32>),
    /// Values at even distances.
    Table(Vec<f32>),
}

fn pull(t: f32, tension: f32) -> f32 {
    t * t * ((tension + 1.0) * t - tension)
}

fn push(t: f32, tension: f32) -> f32 {
    t * t * ((tension + 1.0) * t + tension)
}

fn bounce(t: f32) -> f32 {
    let arc = |t: f32| t * t * 8.0;
    let t = t * 1.1226;
    if t < 0.3535 {
        arc(t)
    } else if t < 0.7408 {
        arc(t - 0.547_19) + 0.7
    } else if t < 0.9644 {
        arc(t - 0.8526) + 0.9
    } else {
        arc(t - 1.0435) + 0.95
    }
}

fn along(times: &[f32], values: &[f32], t: f32) -> f32 {
    let count = times.len().min(values.len());
    if t <= 0.0 || count == 0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let after = times[..count].partition_point(|v| *v <= t).clamp(1, count.max(2) - 1);
    let (Some(from), Some(to)) = (times.get(after - 1), times.get(after)) else { return values[0] };
    let part = if to == from { 0.0 } else { (t - from) / (to - from) };
    values[after - 1] + part * (values[after] - values[after - 1])
}

impl Curve {
    pub fn at(&self, t: f32) -> f32 {
        match self {
            Curve::AccelerateDecelerate => ((t + 1.0) * PI).cos() / 2.0 + 0.5,
            Curve::Linear => t,
            Curve::Accelerate(factor) if *factor == 1.0 => t * t,
            Curve::Accelerate(factor) => t.powf(2.0 * factor),
            Curve::Decelerate(factor) if *factor == 1.0 => 1.0 - (1.0 - t) * (1.0 - t),
            Curve::Decelerate(factor) => 1.0 - (1.0 - t).powf(2.0 * factor),
            Curve::Anticipate(tension) => pull(t, *tension),
            Curve::Overshoot(tension) => push(t - 1.0, *tension) + 1.0,
            Curve::AnticipateOvershoot(tension) if t < 0.5 => 0.5 * pull(t * 2.0, *tension),
            Curve::AnticipateOvershoot(tension) => 0.5 * (push(t * 2.0 - 2.0, *tension) + 2.0),
            Curve::Bounce => bounce(t),
            Curve::Cycle(turns) => (2.0 * turns * PI * t).sin(),
            Curve::Points(times, values) => along(times, values, t),
            Curve::Table(values) => {
                let Some(last) = values.len().checked_sub(1) else { return t };
                let at = (t * last as f32).max(0.0);
                let low = (at as usize).min(last);
                let high = (low + 1).min(last);
                values[low] + (values[high] - values[low]) * (at - low as f32).min(1.0)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_start_and_end() {
        let all = [
            Curve::AccelerateDecelerate,
            Curve::Linear,
            Curve::Accelerate(1.0),
            Curve::Accelerate(1.5),
            Curve::Decelerate(1.0),
            Curve::Decelerate(3.0),
            Curve::Anticipate(2.0),
            Curve::Overshoot(2.0),
            Curve::AnticipateOvershoot(3.0),
            Curve::Points(vec![0.0, 0.25, 1.0], vec![0.0, 0.75, 1.0]),
            Curve::Table(vec![0.0, 0.9, 1.0]),
        ];
        for c in all {
            assert!(c.at(0.0).abs() < 1e-6 && (c.at(1.0) - 1.0).abs() < 1e-6, "{c:?}");
        }
        assert!(Curve::Anticipate(2.0).at(0.3) < 0.0 && Curve::Overshoot(2.0).at(0.7) > 1.0);
        assert!((Curve::Cycle(1.0).at(0.25) - 1.0).abs() < 1e-6);
        assert!((Curve::Points(vec![0.0, 0.25, 1.0], vec![0.0, 0.75, 1.0]).at(0.125) - 0.375).abs() < 1e-6);
        assert!((Curve::Table(vec![0.0, 0.9, 1.0]).at(0.25) - 0.45).abs() < 1e-6);
        assert!((Curve::Bounce.at(1.0) - 1.0).abs() < 1e-3);
    }
}
