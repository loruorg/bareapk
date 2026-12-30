//! Animators of vector pictures, which run without the app.

use std::sync::Arc;

use parking_lot::Mutex;

use super::{Group, Part, Vector, VectorPath};
use crate::animation::{Curve, Endings, Step, Timeline};
use crate::color::{Color, Transfer};
use crate::path::PathData;

/// A property with the values between which it moves.
#[derive(Clone, Debug)]
pub enum Change {
    /// The index of [`GroupProperties::numbers`](super::GroupProperties::numbers).
    Group(Arc<Group>, usize, Values<f32>),
    Path(Arc<VectorPath>, usize, Values<f32>),
    Color(Arc<VectorPath>, usize, Values<u32>),
    Data(Part, Arc<PathData>, Arc<PathData>),
    Alpha(Arc<Vector>, Values<f32>),
}

/// Two values, or a table with values at even distances.
pub type Values<T> = Vec<T>;

/// `ValueAnimator.RESTART` and `REVERSE`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Repeat {
    #[default]
    Restart,
    Reverse,
}

/// One property over a time. Times are milliseconds.
#[derive(Clone, Debug)]
pub struct Track {
    pub change: Change,
    pub curve: Curve,
    pub delay: i64,
    pub duration: i64,
    /// How often it runs after the first time. `None` is without end.
    pub repeats: Option<u32>,
    pub repeat: Repeat,
}

/// The value of a table at a part of the way. Curves can leave the range of a pair.
fn between<T: Copy>(values: &[T], part: f32, mix: impl Fn(T, T, f32) -> T) -> Option<T> {
    match values {
        [] => None,
        [a, b] => Some(mix(*a, *b, part)),
        many => {
            let last = many.len() - 1;
            if part <= 0.0 {
                return Some(many[0]);
            }
            if part >= 1.0 {
                return Some(many[last]);
            }
            let at = part * last as f32;
            let low = (at as usize).min(last.saturating_sub(1));
            Some(mix(many[low], many[(low + 1).min(last)], at - low as f32))
        }
    }
}

fn line(a: f32, b: f32, part: f32) -> f32 {
    a * (1.0 - part) + b * part
}

/// Mixes light, not encoded values.
fn mix_colors(a: u32, b: u32, part: f32) -> u32 {
    let (a, b) = (Color::from_argb(a), Color::from_argb(b));
    let mix = |a: f32, b: f32| {
        let light = line(Transfer::SRGB.to_linear(a), Transfer::SRGB.to_linear(b), part);
        Transfer::SRGB.from_linear(light.max(0.0)).min(1.0)
    };
    let alpha = line(a.a, b.a, part).clamp(0.0, 1.0);
    Color::new(mix(a.r, b.r), mix(a.g, b.g), mix(a.b, b.b), alpha).to_argb()
}

impl Change {
    fn apply(&self, part: f32) {
        match self {
            Change::Group(g, index, values) => {
                between(values, part, line).into_iter().for_each(|v| g.show(|p| p.set(*index, v)));
            }
            Change::Path(path, index, values) => {
                between(values, part, line).into_iter().for_each(|v| path.show(|p| p.set(*index, v)));
            }
            Change::Color(path, index, values) => {
                let color = between(values, part, mix_colors);
                color.into_iter().for_each(|v| path.show(|p| p.set_color(*index, v)));
            }
            Change::Data(shape, from, to) => {
                from.interpolate(to, part).into_iter().for_each(|d| shape.show_data(Arc::new(d)));
            }
            Change::Alpha(vector, values) => {
                between(values, part, line).into_iter().for_each(|v| vector.show_alpha(v));
            }
        }
    }
}

impl Track {
    fn total(&self) -> i64 {
        let times = self.repeats.map_or(i64::from(u32::MAX), i64::from) + 1;
        times.saturating_mul(self.duration).saturating_add(self.delay)
    }

    /// The part of one run, and the number of runs before it. `None` before the start.
    fn place(&self, time: i64) -> Option<(f32, i64)> {
        if time < self.delay {
            return None;
        }
        if time >= self.total() || self.duration <= 0 {
            return Some((1.0, self.repeats.map_or(0, i64::from)));
        }
        let inside = time - self.delay;
        Some(((inside % self.duration) as f32 / self.duration as f32, inside / self.duration))
    }

    fn apply(&self, (part, runs): (f32, i64)) {
        let back = self.repeat == Repeat::Reverse && runs % 2 == 1;
        self.change.apply(self.curve.at(if back { 1.0 - part } else { part }));
    }
}

type Listener = Arc<dyn Fn() + Send + Sync>;

struct State {
    timeline: Timeline,
    tracks: Vec<Track>,
    /// Tracks that have shown their last value.
    done: Vec<bool>,
    ready: bool,
    listener: Option<Listener>,
}

/// All tracks of an animated vector picture.
pub struct VectorAnimator(Mutex<State>);

impl std::fmt::Debug for VectorAnimator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(&self.0.lock().tracks).finish()
    }
}

impl Default for VectorAnimator {
    fn default() -> VectorAnimator {
        let mut timeline = Timeline::default();
        (timeline.curve, timeline.duration) = (Curve::Linear, 0);
        VectorAnimator(Mutex::new(State {
            timeline,
            tracks: Vec::new(),
            done: Vec::new(),
            ready: false,
            listener: None,
        }))
    }
}

impl VectorAnimator {
    pub fn add(&self, track: Track) {
        let mut s = self.0.lock();
        s.tracks.push(track);
        s.done.push(false);
        s.ready = false;
    }

    /// Runs from the start, or on from where it is. `listener` runs once at the end. The one of the last start runs now.
    pub fn start(&self, listener: Listener, backward: bool) -> Option<Listener> {
        let mut s = self.0.lock();
        if !s.ready {
            // The last value of a property comes from the track that ends last.
            s.tracks.sort_by_key(Track::total);
            s.timeline.duration = s.tracks.last().map_or(0, Track::total);
            s.ready = true;
        }
        if backward {
            s.timeline.reverse();
        } else {
            s.timeline.start();
        }
        s.listener.replace(listener)
    }

    pub fn reset(&self) {
        self.0.lock().timeline.reset();
    }

    pub fn end(&self) {
        self.0.lock().timeline.end();
    }

    /// One frame. True when it is over.
    pub fn frame(&self, now: i64, take: bool, out: &mut Endings) -> bool {
        let mut s = self.0.lock();
        if take && s.timeline.take_wishes(now) {
            out.0.extend(s.listener.take());
        }
        let Step { time, over, ended, .. } = s.timeline.step(now);
        let State { tracks, done, timeline, listener, .. } = &mut *s;
        match time {
            Some(0) if timeline.duration > 0 => {
                // The first value of a property comes from the track that starts first.
                for (track, done) in tracks.iter().zip(done.iter_mut()).rev() {
                    track.apply((0.0, 0));
                    *done = false;
                }
            }
            Some(time) => {
                for (track, done) in tracks.iter().zip(done.iter_mut()) {
                    let Some(place) = track.place(time) else { continue };
                    let last = time >= track.total();
                    if !(last && *done) {
                        track.apply(place);
                    }
                    *done = last;
                }
            }
            None => {}
        }
        if ended {
            out.0.extend(listener.take());
        }
        over
    }

    /// Ends it at once, for a window that is gone.
    pub fn stop(&self, out: &mut Endings) {
        let mut s = self.0.lock();
        if s.timeline.stop() {
            out.0.extend(s.listener.take());
        }
    }
}
