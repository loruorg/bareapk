//! Animators that change nodes and values without the app.

use std::sync::Arc;

use parking_lot::Mutex;

use super::{PaintValue, Step, Timeline, Value};
use crate::canvas::{Node, Properties};
use crate::color::Color;

/// A property of a node, in the order of `RenderNodeAnimator`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Property {
    TranslationX,
    TranslationY,
    TranslationZ,
    ScaleX,
    ScaleY,
    Rotation,
    RotationX,
    RotationY,
    X,
    Y,
    Z,
    Alpha,
}

impl Property {
    pub fn from_index(i: u32) -> Option<Property> {
        use Property::*;
        let all = [
            TranslationX,
            TranslationY,
            TranslationZ,
            ScaleX,
            ScaleY,
            Rotation,
            RotationX,
            RotationY,
            X,
            Y,
            Z,
            Alpha,
        ];
        all.get(i as usize).copied()
    }

    fn get(self, p: &Properties) -> f32 {
        match self {
            Property::TranslationX => p.translation[0],
            Property::TranslationY => p.translation[1],
            Property::TranslationZ => p.translation[2],
            Property::ScaleX => p.scale[0],
            Property::ScaleY => p.scale[1],
            Property::Rotation => p.rotation,
            Property::RotationX => p.rotation_x,
            Property::RotationY => p.rotation_y,
            Property::X => p.left as f32 + p.translation[0],
            Property::Y => p.top as f32 + p.translation[1],
            Property::Z => p.elevation + p.translation[2],
            Property::Alpha => p.alpha,
        }
    }

    fn set(self, p: &mut Properties, v: f32) {
        match self {
            Property::TranslationX => p.translation[0] = v,
            Property::TranslationY => p.translation[1] = v,
            Property::TranslationZ => p.translation[2] = v,
            Property::ScaleX => p.scale[0] = v,
            Property::ScaleY => p.scale[1] = v,
            Property::Rotation => p.rotation = v,
            Property::RotationX => p.rotation_x = v,
            Property::RotationY => p.rotation_y = v,
            Property::X => p.translation[0] = v - p.left as f32,
            Property::Y => p.translation[1] = v - p.top as f32,
            Property::Z => p.translation[2] = v - p.elevation,
            Property::Alpha => p.alpha = v.clamp(0.0, 1.0),
        }
    }
}

/// What an animator changes.
#[derive(Clone, Debug)]
pub enum Subject {
    Property(Property),
    Value(Arc<Value>),
    /// The alpha of a paint, from 0 to 255.
    PaintAlpha(Arc<PaintValue>),
    StrokeWidth(Arc<PaintValue>),
    /// The radius of a circle around this point that shows the node.
    Reveal(f32, f32),
}

impl Subject {
    fn get(&self, p: &Properties) -> f32 {
        match self {
            Subject::Property(property) => property.get(p),
            Subject::Value(v) => v.get(),
            Subject::PaintAlpha(v) => v.get().color.a * 255.0,
            Subject::StrokeWidth(v) => v.get().stroke.width,
            Subject::Reveal(..) => p.reveal.map_or(0.0, |r| r.2),
        }
    }

    fn set(&self, p: &mut Properties, v: f32) {
        match self {
            Subject::Property(property) => property.set(p, v),
            Subject::Value(value) => value.set(v),
            Subject::PaintAlpha(paint) => paint.change(|paint| {
                let alpha = (v + 0.5).floor().clamp(0.0, 255.0) / 255.0;
                paint.color = Color { a: alpha, ..paint.color };
            }),
            Subject::StrokeWidth(paint) => paint.change(|paint| paint.stroke.width = v),
            Subject::Reveal(x, y) => p.reveal = Some((*x, *y, v)),
        }
    }
}

type Listener = Arc<dyn Fn() + Send + Sync>;

struct State {
    timeline: Timeline,
    from: Option<f32>,
    listener: Option<Listener>,
}

/// Moves one value of a node, or one that its content uses, to a goal.
pub struct NodeAnimator {
    subject: Subject,
    goal: f32,
    state: Mutex<State>,
}

/// Where animators of a frame leave what the app must hear.
#[derive(Default)]
pub struct Endings(pub Vec<Listener>);

impl std::fmt::Debug for Endings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} endings", self.0.len())
    }
}

impl std::fmt::Debug for NodeAnimator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?} to {}", self.subject, self.goal)
    }
}

impl NodeAnimator {
    pub fn new(subject: Subject, goal: f32) -> NodeAnimator {
        let state = State { timeline: Timeline::default(), from: None, listener: None };
        NodeAnimator { subject, goal, state: Mutex::new(state) }
    }

    /// Changes duration, delay and curve.
    pub fn time<R>(&self, f: impl FnOnce(&mut Timeline) -> R) -> R {
        f(&mut self.state.lock().timeline)
    }

    /// Without this the animation starts at the present value.
    pub fn set_from(&self, v: f32) {
        self.state.lock().from = Some(v);
    }

    /// `f` runs once when the animation is over, on the thread that draws.
    pub fn set_listener(&self, f: Option<Listener>) {
        self.state.lock().listener = f;
    }

    /// Starts with the next frame. The app sees the goal from now on, so that later changes of the node do not undo
    /// the animation.
    pub fn start(&self, node: Option<&Node>) {
        self.state.lock().timeline.start();
        if let Some(node) = node {
            self.reach_goal(node);
        }
    }

    /// `staged` are properties that no frame has shown yet.
    pub(crate) fn attach(&self, staged: Option<&Properties>) {
        let mut s = self.state.lock();
        if let (None, Some(p), Subject::Property(property)) = (s.from, staged, &self.subject) {
            s.from = Some(property.get(p));
        }
    }

    pub(crate) fn reach_goal(&self, node: &Node) {
        if let Subject::Property(property) = self.subject {
            node.stage(|p| property.set(p, self.goal));
        }
    }

    pub(crate) fn is_started(&self) -> bool {
        self.state.lock().timeline.is_wanted()
    }

    /// Ends the animation where it is.
    pub fn end(&self) {
        self.state.lock().timeline.cancel();
    }

    /// Ends the animation at once, for a node that leaves the screen.
    pub(crate) fn stop(&self, out: &mut Endings) {
        let mut s = self.state.lock();
        if s.timeline.stop() {
            out.0.extend(s.listener.take());
        }
    }

    /// One frame. True when the animator is no longer needed.
    pub(crate) fn frame(&self, p: &mut Properties, now: i64, take: bool, out: &mut Endings) -> bool {
        let mut s = self.state.lock();
        if take && s.timeline.take_wishes(now) {
            out.0.extend(s.listener.take());
        }
        let Step { part, over, ended, .. } = s.timeline.step(now);
        if let Some(part) = part {
            let from = *s.from.get_or_insert_with(|| self.subject.get(p));
            self.subject.set(p, from + (self.goal - from) * part);
        }
        if ended {
            out.0.extend(s.listener.take());
        }
        over
    }
}
