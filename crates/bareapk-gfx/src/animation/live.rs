//! Drawing calls whose arguments change after they were recorded: `CanvasProperty` and ripples.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use parking_lot::Mutex;

use crate::canvas::{Live, Paint, Painter};
use crate::color::Color;
use crate::geom::{Matrix, RRect, Rect, pt};
use crate::shader::Shader;
use crate::shader::runtime::{RuntimeEffect, UniformKind};

/// `CanvasProperty<Float>`.
#[derive(Debug)]
pub struct Value(AtomicU32);

impl Value {
    pub fn new(v: f32) -> Value {
        Value(AtomicU32::new(v.to_bits()))
    }

    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }

    pub fn set(&self, v: f32) {
        self.0.store(v.to_bits(), Ordering::Relaxed);
    }
}

/// `CanvasProperty<Paint>`.
#[derive(Debug)]
pub struct PaintValue(Mutex<(Paint, u32)>);

impl PaintValue {
    pub fn new(p: Paint) -> PaintValue {
        PaintValue(Mutex::new((p, 0)))
    }

    pub fn get(&self) -> Paint {
        self.0.lock().0.clone()
    }

    pub fn change(&self, f: impl FnOnce(&mut Paint)) {
        let mut own = self.0.lock();
        f(&mut own.0);
        own.1 = own.1.wrapping_add(1);
    }

    fn version(&self) -> u32 {
        self.0.lock().1
    }
}

type V = Arc<Value>;

/// The shape of a call.
#[derive(Debug)]
pub enum LiveShape {
    /// Centre and radius.
    Circle([V; 3]),
    /// Edges and the radii of the corners.
    RoundRect([V; 6]),
    /// Centre, radius, progress and turbulence of a ripple, with its color and its program.
    Ripple([V; 5], Color, Box<RuntimeEffect>),
}

/// A shape with a paint that both can change.
#[derive(Debug)]
pub struct LiveDraw {
    shape: LiveShape,
    paint: Arc<PaintValue>,
    /// The values of the last frame.
    seen: Mutex<Vec<u32>>,
}

impl LiveDraw {
    pub fn new(shape: LiveShape, paint: Arc<PaintValue>) -> LiveDraw {
        LiveDraw { shape, paint, seen: Mutex::default() }
    }

    fn values(&self) -> &[V] {
        match &self.shape {
            LiveShape::Circle(v) => v,
            LiveShape::RoundRect(v) => v,
            LiveShape::Ripple(v, ..) => v,
        }
    }
}

impl Live for LiveDraw {
    fn draw(&self, painter: &mut Painter) {
        let v: Vec<f32> = self.values().iter().map(|v| v.get()).collect();
        let mut paint = self.paint.get();
        match &self.shape {
            LiveShape::Circle(_) => painter.draw_circle(pt(v[0], v[1]), v[2], &paint),
            LiveShape::RoundRect(_) => {
                painter.draw_rrect(&RRect::new(Rect::new(v[0], v[1], v[2], v[3]), v[4], v[5]), &paint);
            }
            LiveShape::Ripple(_, color, effect) => {
                let effect = ripple(effect, &v, *color);
                paint.shader = Some(Arc::new(Shader::Runtime(Arc::new(effect), Matrix::IDENTITY)));
                painter.draw_circle(pt(v[0], v[1]), v[2], &paint);
            }
        }
    }

    fn advance(&self, _: i64, _: bool) -> bool {
        let now: Vec<u32> =
            self.values().iter().map(|v| v.get().to_bits()).chain([self.paint.version()]).collect();
        let mut seen = self.seen.lock();
        let changed = *seen != now;
        *seen = now;
        changed
    }

    fn is_running(&self) -> bool {
        // The animators of the node know this.
        false
    }

    fn recolored(&self, change: &dyn Fn(Color) -> Color) -> Option<Arc<dyn Live>> {
        let LiveShape::Ripple(values, color, effect) = &self.shape else { return None };
        let shape = LiveShape::Ripple(values.clone(), change(*color), effect.clone());
        Some(Arc::new(LiveDraw::new(shape, self.paint.clone())))
    }

    fn bounds(&self) -> Rect {
        let v: Vec<f32> = self.values().iter().map(|v| v.get()).collect();
        let edge = self.paint.get().stroke.width;
        match &self.shape {
            LiveShape::RoundRect(_) => Rect::new(v[0], v[1], v[2], v[3]).outset(edge, edge),
            _ => Rect::new(v[0] - v[2], v[1] - v[2], v[0] + v[2], v[1] + v[2]).outset(edge, edge),
        }
    }
}

/// Three circles and three turns that move with the turbulence. The program of the platform reads them by name.
fn ripple(effect: &RuntimeEffect, v: &[f32], color: Color) -> RuntimeEffect {
    use std::f32::consts::PI;
    const SCALE: f32 = 1.5;
    let mut out = effect.clone();
    let [x, y, radius, progress, turbulence] = [v[0], v[1], v[2], v[3], v[4]];
    let mut set = |name: &str, values: &[f32]| {
        let kind = out.program().uniform(name).map(|u| u.kind);
        // Programs may leave some of them out.
        if let Some(kind) = kind.filter(|k| *k != UniformKind::Int) {
            let _ = out.set(name, kind, values);
        }
    };
    set("in_origin", &[x, y]);
    set("in_radius", &[radius]);
    set("in_progress", &[progress]);
    set("in_turbulencePhase", &[turbulence]);
    set("in_noisePhase", &[turbulence * 0.001]);
    set("in_color", &[color.r, color.g, color.b, color.a]);
    let circles = [
        ("in_tCircle1", 0.5, 0.01, 0.55),
        ("in_tCircle2", 0.2, -0.0066, 0.45),
        ("in_tCircle3", 1.0, -0.0066, 0.35),
    ];
    for (name, start, speed, angle) in circles {
        let (sin, cos) = (SCALE * angle).sin_cos();
        set(name, &[SCALE * start + turbulence * speed * cos, SCALE * start + turbulence * speed * sin]);
    }
    let turns = [("in_tRotation1", 1.0, 1.7), ("in_tRotation2", -1.0, 2.0), ("in_tRotation3", 1.0, 2.75)];
    for (name, way, start) in turns {
        let (sin, cos) = (turbulence * PI * 0.007_812_5 * way + start * PI).sin_cos();
        set(name, &[cos, sin]);
    }
    out
}
