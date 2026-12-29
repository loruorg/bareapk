//! Parts of an ellipse as conics.

use super::shapes::QUARTER;
use crate::geom::{Matrix, Point, Rect, pt};

pub(super) enum Arc {
    /// The arc has no length.
    Point(Point),
    Curves {
        from: Point,
        /// Middle point, end point and weight.
        parts: Vec<(Point, Point, f32)>,
    },
}

pub(super) fn build(oval: &Rect, start: f32, sweep: f32) -> Arc {
    let c = oval.center();
    let (rx, ry) = (oval.width() * 0.5, oval.height() * 0.5);
    if sweep == 0.0 && (start == 0.0 || start == 360.0) {
        return Arc::Point(pt(oval.right, c.y));
    }
    if rx == 0.0 && ry == 0.0 {
        return Arc::Point(pt(oval.right, oval.top));
    }
    let unit = |deg: f32| {
        let (s, c) = crate::geom::snapped_sin_cos(deg);
        pt(c, s)
    };
    let from = unit(start);
    let mut to = unit(start + sweep);
    if from == to && sweep.abs() < 360.0 && sweep.abs() > 359.0 {
        // Too near for f32: move the end back until it differs.
        let mut stop = (start + sweep).to_radians();
        let delta = (1.0f32 / 512.0).copysign(sweep);
        while from == to {
            stop -= delta;
            to = pt(stop.cos(), stop.sin());
        }
    }
    let map = Matrix([rx, 0.0, c.x, 0.0, ry, c.y, 0.0, 0.0, 1.0]);
    let clockwise = sweep > 0.0;
    let x = from.dot(to);
    let y = from.cross(to);
    if y.abs() <= 1.0 / 4096.0 && x > 0.0 && ((y >= 0.0 && clockwise) || (y <= 0.0 && !clockwise)) {
        return Arc::Point(map.map_point(to));
    }
    let y = if clockwise { y } else { -y };
    // Whole quarters first, then the rest.
    let quarters = if y == 0.0 {
        2
    } else if x == 0.0 {
        if y > 0.0 { 1 } else { 3 }
    } else {
        let mut n = if y < 0.0 { 2 } else { 0 };
        if (x < 0.0) != (y < 0.0) {
            n += 1;
        }
        n
    };
    const AXES: [Point; 4] = [pt(1.0, 0.0), pt(0.0, 1.0), pt(-1.0, 0.0), pt(0.0, -1.0)];
    // Turns the first axis to the start, mirrored when the arc runs the other way.
    let flip = if clockwise { 1.0 } else { -1.0 };
    let place = |p: Point| {
        let p = pt(p.x, p.y * flip);
        map.map_point(pt(p.x * from.x - p.y * from.y, p.x * from.y + p.y * from.x))
    };
    let mut parts = Vec::with_capacity(5);
    for i in 0..quarters {
        let (a, b) = (AXES[i % 4], AXES[(i + 1) % 4]);
        parts.push((place(a + b), place(b), QUARTER));
    }
    let last = AXES[quarters % 4];
    let end = pt(x, y);
    let dot = last.dot(end);
    if dot < 1.0 {
        // The middle point lies where both tangents meet.
        let cos_half = ((1.0 + dot) * 0.5).sqrt();
        if let Some(mid) = (last + end).normalized() {
            parts.push((place(mid * (1.0 / cos_half)), place(end), cos_half));
        }
    }
    Arc::Curves { from: map.map_point(from), parts }
}
