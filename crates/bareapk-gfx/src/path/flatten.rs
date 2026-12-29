//! Curves as short lines.

use super::{Path, Segment, conic_at, cubic_at, quad_at};
use crate::geom::{Matrix, Point};

/// The largest distance between a curve and its lines, in pixels.
pub const TOLERANCE: f32 = 1.0 / 64.0;

/// No curve on a screen needs more. It bounds the work for absurd coordinates.
const MAX_LINES: f32 = 512.0;

fn count(second_difference: f32, tolerance: f32) -> usize {
    // The distance of a quadratic curve from its chord is a quarter of the second difference, and it falls
    // with the square of the number of parts.
    let n = (second_difference / (4.0 * tolerance)).sqrt().ceil();
    if n.is_nan() { 1 } else { n.clamp(1.0, MAX_LINES) as usize }
}

fn bend(a: Point, b: Point, c: Point) -> f32 {
    (a - b * 2.0 + c).length()
}

pub(crate) fn quad_parts(a: Point, b: Point, c: Point, tolerance: f32) -> usize {
    count(bend(a, b, c), tolerance)
}

pub(crate) fn conic_parts(a: Point, b: Point, c: Point, w: f32, tolerance: f32) -> usize {
    count(bend(a, b, c) * w.max(1.0), tolerance)
}

pub(crate) fn cubic_parts(a: Point, b: Point, c: Point, d: Point, tolerance: f32) -> usize {
    count(bend(a, b, c).max(bend(b, c, d)) * 3.0, tolerance)
}

/// The end points of the lines of one part, without its start.
pub(crate) fn segment(s: &Segment, tolerance: f32, mut f: impl FnMut(Point)) {
    match *s {
        Segment::Move(p) | Segment::Line(_, p) | Segment::Close(_, p) => f(p),
        Segment::Quad(a, b, c) => {
            let n = quad_parts(a, b, c, tolerance);
            (1..n).for_each(|i| f(quad_at(a, b, c, i as f32 / n as f32)));
            f(c);
        }
        Segment::Conic(a, b, c, w) => {
            let n = conic_parts(a, b, c, w, tolerance);
            (1..n).for_each(|i| f(conic_at(a, b, c, w, i as f32 / n as f32)));
            f(c);
        }
        Segment::Cubic(a, b, c, d) => {
            let n = cubic_parts(a, b, c, d, tolerance);
            (1..n).for_each(|i| f(cubic_at(a, b, c, d, i as f32 / n as f32)));
            f(d);
        }
    }
}

/// One contour as a list of points without repeats.
#[derive(Clone, Debug, Default)]
pub(crate) struct Polyline {
    pub points: Vec<Point>,
    pub closed: bool,
    /// For each point: true when it lies inside of a curve, where the direction changes smoothly.
    pub smooth: Vec<bool>,
}

impl Path {
    /// Calls `f` for each line of the filled shape in device space. Open contours are closed.
    pub(crate) fn device_lines(&self, m: &Matrix, tolerance: f32, mut f: impl FnMut(Point, Point)) {
        let moved;
        let path = if m.has_perspective() {
            moved = self.projected(m);
            &moved
        } else {
            self
        };
        let m = if m.has_perspective() { &Matrix::IDENTITY } else { m };
        let map = |p: Point| m.map_point(p);
        let mut start = Point::ZERO;
        let mut last = Point::ZERO;
        for s in path.segments() {
            let s = match s {
                Segment::Move(p) => {
                    if last != start {
                        f(last, start);
                    }
                    start = map(p);
                    last = start;
                    continue;
                }
                Segment::Close(..) => Segment::Line(last, start),
                Segment::Line(_, b) => Segment::Line(last, map(b)),
                Segment::Quad(_, b, c) => Segment::Quad(last, map(b), map(c)),
                Segment::Conic(_, b, c, w) => Segment::Conic(last, map(b), map(c), w),
                Segment::Cubic(_, b, c, d) => Segment::Cubic(last, map(b), map(c), map(d)),
            };
            segment(&s, tolerance, |p| {
                f(last, p);
                last = p;
            });
        }
        if last != start {
            f(last, start);
        }
    }
}
