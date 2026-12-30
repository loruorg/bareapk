//! `VelocityTracker`: how fast a finger moves, by a parabola through its last samples, and how fast a wheel turns.

use std::collections::VecDeque;

use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::motion::{self, Motion, axis};

/// Samples older than this say nothing about the present speed.
const HORIZON: i64 = 100_000_000;
/// After a pause of this length the finger stood still.
const STOPPED: i64 = 40_000_000;
const MOST_SAMPLES: usize = 20;
const AXES: [usize; 3] = [axis::X, axis::Y, axis::SCROLL];
/// The place in [`AXES`] of the one that gives steps in place of positions.
const STEPS: usize = 2;

const DOWN: i32 = 0;
const UP: i32 = 1;
const POINTER_DOWN: i32 = 5;
const POINTER_UP: i32 = 6;
const HOVER_ENTER: i32 = 9;

#[derive(Default)]
struct Track {
    id: i32,
    samples: VecDeque<(i64, [f32; 3])>,
}

#[derive(Default)]
struct State {
    tracks: Vec<Track>,
    /// The pointer that is asked for when no number is given.
    active: i32,
    last_time: i64,
    /// Results of the last computation: pointer, then a value for each axis.
    velocities: Vec<(i32, [f32; 3])>,
}

struct Tracker(Mutex<State>);

impl State {
    fn add(&mut self, event: &Motion) {
        match event.action & 0xff {
            DOWN | HOVER_ENTER => {
                self.tracks.clear();
                self.active = event.pointers.first().map_or(-1, |p| p.id);
            }
            POINTER_DOWN => {
                let index = (event.action >> 8 & 0xff) as usize;
                let id = event.pointers.get(index).map(|p| p.id);
                self.tracks.retain(|t| Some(t.id) != id);
            }
            // The place where a finger leaves is that of its last movement, and would look like a stop.
            UP | POINTER_UP => {
                let late = event.samples.last().is_some_and(|s| s.time - self.last_time > STOPPED);
                if late {
                    self.tracks.clear();
                }
                return;
            }
            _ => {}
        }
        for (at, sample) in event.samples.iter().enumerate() {
            if sample.time - self.last_time > STOPPED && self.last_time != 0 {
                self.tracks.clear();
            }
            self.last_time = sample.time;
            for (index, pointer) in event.pointers.iter().enumerate() {
                // As the view sees it. A list that moves its own window adds that to the event.
                let place = AXES.map(|a| event.axis(a, index, at as i32, false).unwrap_or_default());
                let track = match self.tracks.iter().position(|t| t.id == pointer.id) {
                    Some(at) => &mut self.tracks[at],
                    None => {
                        self.tracks.push(Track { id: pointer.id, ..Track::default() });
                        self.tracks.last_mut().expect("it was added above")
                    }
                };
                if track.samples.back().is_some_and(|(time, _)| *time == sample.time) {
                    track.samples.pop_back();
                }
                if track.samples.len() == MOST_SAMPLES {
                    track.samples.pop_front();
                }
                track.samples.push_back((sample.time, place));
            }
        }
        if !self.tracks.iter().any(|t| t.id == self.active) {
            self.active = self.tracks.first().map_or(-1, |t| t.id);
        }
    }
}

impl Track {
    /// Units for each second along an axis.
    fn velocity(&self, axis: usize) -> f32 {
        let Some((now, _)) = self.samples.back() else { return 0.0 };
        let recent: Vec<(f64, f64)> = self
            .samples
            .iter()
            .filter(|(time, _)| now - time <= HORIZON)
            .map(|(time, place)| ((time - now) as f64 / 1e9, f64::from(place[axis])))
            .collect();
        (if axis == STEPS { push(&recent) } else { slope(&recent) }) as f32
    }
}

/// The slope at time 0 of the parabola with the smallest squared error. Fewer than three samples give a line.
fn slope(samples: &[(f64, f64)]) -> f64 {
    let n = samples.len() as f64;
    let sum = |f: &dyn Fn(f64, f64) -> f64| samples.iter().map(|(t, x)| f(*t, *x)).sum::<f64>();
    let (st, sx, stt, stx) = (sum(&|t, _| t), sum(&|_, x| x), sum(&|t, _| t * t), sum(&|t, x| t * x));
    let (cov_tt, cov_tx) = (stt - st * st / n, stx - st * sx / n);
    if samples.len() < 2 || cov_tt == 0.0 {
        return 0.0;
    }
    if samples.len() > 2 {
        let (sttt, stttt, sttx) = (sum(&|t, _| t.powi(3)), sum(&|t, _| t.powi(4)), sum(&|t, x| t * t * x));
        let cov_t2 = sttt - st * stt / n;
        let var_2 = stttt - stt * stt / n;
        let cov_2x = sttx - stt * sx / n;
        let denominator = cov_tt * var_2 - cov_t2 * cov_t2;
        if denominator != 0.0 {
            return (cov_tx * var_2 - cov_2x * cov_t2) / denominator;
        }
    }
    cov_tx / cov_tt
}

/// The speed of something that gives steps. Each step does work on a body without friction, and the body has the speed that
/// belongs to its energy.
fn push(samples: &[(f64, f64)]) -> f64 {
    let speed = |work: f64| work.signum() * (2.0 * work.abs()).sqrt();
    let mut work = 0.0;
    for (n, pair) in samples.windows(2).enumerate() {
        let &[(before, _), (now, step)] = pair else { continue };
        if now == before {
            continue;
        }
        let current = step / (now - before);
        if samples.len() == 2 {
            return current;
        }
        work += (current - speed(work)) * current.abs();
        if n == 0 {
            // The body had this speed already when the first step came.
            work *= 0.5;
        }
    }
    speed(work)
}

type T = Peer<Tracker>;

fn add(env: &Env, tracker: T, event: Ref) -> Result<(), Thrown> {
    let event = motion::of_object(env, event)?;
    tracker.0.lock().add(&event);
    Ok(())
}

/// `units` is the number of milliseconds that one unit of the result stands for.
fn compute(_: &Env, tracker: T, units: i32, most: f32) {
    let mut state = tracker.0.lock();
    let one = |track: &Track| {
        let values: [f32; 3] = std::array::from_fn(|axis| {
            (track.velocity(axis) * units as f32 / 1000.0).clamp(-most.abs(), most.abs())
        });
        (track.id, values)
    };
    state.velocities = state.tracks.iter().map(one).collect();
}

fn velocity(_: &Env, tracker: T, axis: i32, id: i32) -> f32 {
    let state = tracker.0.lock();
    let id = if id == -1 { state.active } else { id };
    let Some(axis) = AXES.iter().position(|a| *a == axis as usize) else { return 0.0 };
    state.velocities.iter().find(|(of, _)| *of == id).map_or(0.0, |(_, values)| values[axis])
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/view/VelocityTracker")
        .method("nativeInitialize", "(I)J", |env: &Env, _strategy: i32| {
            Peer::new(env, Tracker(Mutex::default()))
        })
        .method("nativeDispose", "(J)V", |_: &Env, tracker: T| tracker.free())
        .method("nativeClear", "(J)V", |_: &Env, tracker: T| *tracker.0.lock() = State::default())
        .method("nativeAddMovement", "(JLandroid/view/MotionEvent;)V", add)
        .method("nativeComputeCurrentVelocity", "(JIF)V", compute)
        .method("nativeGetVelocity", "(JII)F", velocity)
        .method("nativeIsAxisSupported", "(I)Z", |_: &Env, axis: i32| AXES.contains(&(axis as usize)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steady_and_faster_movement() {
        let steady: Vec<_> = (0..6).map(|n| (f64::from(n - 5) * 0.01, f64::from(n) * 5.0)).collect();
        assert!((slope(&steady) - 500.0).abs() < 1e-6);
        // x = 1000 t^2 + 200 t, so the speed at 0 is 200.
        let faster: Vec<_> =
            (0..8).map(|n| f64::from(n - 7) * 0.01).map(|t| (t, 1000.0 * t * t + 200.0 * t)).collect();
        assert!((slope(&faster) - 200.0).abs() < 1e-6);
        assert_eq!(slope(&[(0.0, 4.0)]), 0.0);
    }

    #[test]
    fn steps_of_a_wheel() {
        let steady: Vec<_> = (0..6).map(|n| (f64::from(n - 5) * 0.01, -30.0)).collect();
        assert!((push(&steady) + 3000.0).abs() < 1e-6);
        assert!((push(&steady[..2]) + 3000.0).abs() < 1e-6);
        assert_eq!(push(&steady[..1]), 0.0);
        // 1000 at first, then a push of 3000: the work is 500,000 and 6,000,000.
        let faster = push(&[(-0.02, 0.0), (-0.01, 10.0), (0.0, 30.0)]);
        assert!((faster - 13_000_000f64.sqrt()).abs() < 1e-6, "{faster}");
    }
}
