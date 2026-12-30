//! The outline of a stroke.

use std::f32::consts::PI;

use super::flatten;
use super::{Path, Segment};
use crate::geom::{Point, pt};

/// `Paint.Cap`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cap {
    #[default]
    Butt,
    Round,
    Square,
}

/// `Paint.Join`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Join {
    #[default]
    Miter,
    Round,
    Bevel,
}

/// How a path is stroked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stroke {
    pub width: f32,
    pub cap: Cap,
    pub join: Join,
    pub miter: f32,
}

impl Default for Stroke {
    fn default() -> Stroke {
        Stroke { width: 1.0, cap: Cap::Butt, join: Join::Miter, miter: 4.0 }
    }
}

impl Stroke {
    /// How far the outline can reach beyond the path.
    pub fn reach(&self) -> f32 {
        let mut k = 1.0f32;
        if self.join == Join::Miter {
            k = k.max(self.miter);
        }
        if self.cap == Cap::Square {
            k = k.max(std::f32::consts::SQRT_2);
        }
        self.width * 0.5 * k
    }

    /// The shape of the stroke, made of lines. Its fill rule is winding. `scale` is the number of pixels for
    /// one unit of the path.
    pub fn outline(&self, path: &Path, scale: f32) -> Path {
        let mut out = Path::new();
        let half = self.width * 0.5;
        if half.is_nan() || half <= 0.0 {
            return out;
        }
        let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        let tolerance = flatten::TOLERANCE / scale;
        // The angle at which the chord of the outer side leaves the arc by the tolerance.
        let step = 2.0 * (1.0 - (tolerance / half).min(1.0)).acos();
        let pen = Pen { stroke: self, half, step: step.clamp(0.02, PI / 4.0) };
        for line in &contours(path, tolerance, pen.step) {
            pen.contour(line, &mut out);
        }
        out
    }
}

/// One contour of a path as points.
#[derive(Clone, Debug, Default)]
struct Line {
    points: Vec<Point>,
    closed: bool,
    /// Points inside of a curve have no join.
    smooth: Vec<bool>,
    /// The direction of the path before and after each point, where a curve ends. Its last line has another one.
    ways: Vec<[Option<Point>; 2]>,
    /// More than a start.
    drawn: bool,
}

/// The directions at the start and the end of a curve.
fn ways(points: &[Point]) -> [Option<Point>; 2] {
    let (first, last) = (points[0], points[points.len() - 1]);
    let start = points.iter().map(|p| *p - first).find(|d| *d != Point::ZERO);
    let end = points.iter().rev().map(|p| last - *p).find(|d| *d != Point::ZERO);
    [start, end]
}

/// Like [`Path::polylines`], with more points where the direction changes fast, because the outer side of a
/// wide stroke is longer than the path.
fn contours(path: &Path, tolerance: f32, step: f32) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    let turn = |a: Point, b: Point| a.cross(b).atan2(a.dot(b)).abs();
    for s in path.segments() {
        let finer = |parts: usize, turns: f32| {
            let wanted = (turns / step).ceil().clamp(1.0, 256.0);
            let k = parts as f32 / wanted;
            if k >= 1.0 { tolerance } else { tolerance * k * k * 0.99 }
        };
        let (tolerance, [start, end]) = match s {
            Segment::Move(p) => {
                let (points, smooth, ways) = (vec![p], vec![false], vec![[None; 2]]);
                out.push(Line { points, smooth, ways, ..Line::default() });
                continue;
            }
            Segment::Close(_, start) => {
                let Some(line) = out.last_mut() else { continue };
                line.closed = true;
                line.drawn = true;
                if line.points.len() > 1 && line.points.last() == Some(&start) {
                    line.points.pop();
                    line.smooth.pop();
                    if let Some([before, _]) = line.ways.pop() {
                        line.ways[0][0] = before;
                    }
                }
                continue;
            }
            Segment::Line(..) => (tolerance, [None; 2]),
            Segment::Quad(a, b, c) => {
                let n = flatten::quad_parts(a, b, c, tolerance);
                (finer(n, 1.5 * turn(b - a, c - b)), ways(&[a, b, c]))
            }
            Segment::Conic(a, b, c, w) => {
                let n = flatten::conic_parts(a, b, c, w, tolerance);
                (finer(n, 1.2 * turn(b - a, c - b)), ways(&[a, b, c]))
            }
            Segment::Cubic(a, b, c, d) => {
                let n = flatten::cubic_parts(a, b, c, d, tolerance);
                (finer(n, 1.5 * (turn(b - a, c - b) + turn(c - b, d - c))), ways(&[a, b, c, d]))
            }
        };
        let Some(line) = out.last_mut() else { continue };
        line.drawn = true;
        let from = line.points.len();
        flatten::segment(&s, tolerance, |p| {
            if line.points.last() != Some(&p) {
                line.points.push(p);
                line.smooth.push(true);
                line.ways.push([None; 2]);
            }
        });
        *line.smooth.last_mut().expect("not empty") = false;
        if line.points.len() > from {
            line.ways[from - 1][1] = start;
            line.ways.last_mut().expect("not empty")[0] = end;
        }
    }
    out
}

struct Pen<'a> {
    stroke: &'a Stroke,
    half: f32,
    step: f32,
}

impl Pen<'_> {
    fn contour(&self, line: &Line, out: &mut Path) {
        let p = &line.points;
        if p.len() < 2 {
            if line.drawn {
                self.dot(p[0], out);
            }
            return;
        }
        let n = p.len();
        let normal = |d: Point| d.normalized().map_or(Point::ZERO, Point::turned) * self.half;
        let edges = if line.closed { n } else { n - 1 };
        let edges: Vec<Point> = (0..edges).map(|i| normal(p[(i + 1) % n] - p[i])).collect();
        // The normals on both sides of a point.
        let around = |i: usize| {
            let [before, after] = line.ways[i];
            let edge = |i: usize| edges.get(i).copied().unwrap_or_default();
            (before.map_or_else(|| edge((i + n - 1) % n), normal), after.map_or_else(|| edge(i), normal))
        };
        if line.closed {
            for side in [1.0f32, -1.0] {
                let mut ring = Vec::with_capacity(n * 2);
                for i in 0..n {
                    let (a, b) = around(i);
                    self.corner(p[i], a * side, b * side, line.smooth[i], side, &mut ring);
                }
                if side < 0.0 {
                    ring.reverse();
                }
                polygon(&ring, out);
            }
            return;
        }
        let (first, last) = (around(0).1, around(n - 1).0);
        let mut ring = Vec::with_capacity(n * 2 + 16);
        ring.push(p[0] + first);
        for i in 1..n - 1 {
            let (a, b) = around(i);
            self.corner(p[i], a, b, line.smooth[i], 1.0, &mut ring);
        }
        self.cap(p[n - 1], last, &mut ring);
        let mut back = Vec::with_capacity(n);
        for i in 1..n - 1 {
            let (a, b) = around(i);
            self.corner(p[i], -a, -b, line.smooth[i], -1.0, &mut back);
        }
        ring.extend(back.into_iter().rev());
        self.cap(p[0], -first, &mut ring);
        polygon(&ring, out);
    }

    /// The points of one side at a corner. `side` is 1 on the side of the normals and -1 on the other.
    fn corner(&self, p: Point, a: Point, b: Point, smooth: bool, side: f32, ring: &mut Vec<Point>) {
        let r2 = self.half * self.half;
        let cos = (a.dot(b) / r2).clamp(-1.0, 1.0);
        let cross = a.cross(b);
        // Normals point to the right of the way, so a left turn opens this side.
        let outer = cross * side < 0.0 || (cross == 0.0 && cos < 0.0);
        ring.push(p + a);
        if cos > 0.999_999 {
            return;
        }
        if !outer {
            // Through the middle, so that a corner sharper than the width leaves no hole.
            if !smooth || cos < 0.9 {
                ring.push(p);
            }
            ring.push(p + b);
            return;
        }
        let join = if smooth { Join::Round } else { self.stroke.join };
        match join {
            Join::Round => self.arc(p, a, b, if cross == 0.0 { -side } else { cross.signum() }, ring),
            Join::Miter => {
                // The length of the miter is 1 / cos(half of the angle between the normals).
                let half_cos = ((1.0 + cos) * 0.5).sqrt();
                if half_cos * self.stroke.miter >= 1.0
                    && let Some(mid) = (a + b).normalized()
                {
                    ring.push(p + mid * (self.half / half_cos));
                }
            }
            Join::Bevel => {}
        }
        ring.push(p + b);
    }

    /// Points between two offsets, without the ends.
    fn arc(&self, p: Point, a: Point, b: Point, turn: f32, ring: &mut Vec<Point>) {
        let mut angle = a.cross(b).atan2(a.dot(b));
        if angle == 0.0 || angle.signum() != turn {
            angle = angle.abs().min(PI) * turn;
        }
        // An even count, so that the tip of a round cap is one of the points.
        let n = ((angle.abs() / self.step).ceil() as usize).next_multiple_of(2);
        for i in 1..n {
            let (s, c) = (angle * i as f32 / n as f32).sin_cos();
            ring.push(p + pt(a.x * c - a.y * s, a.x * s + a.y * c));
        }
    }

    /// From `p + normal` around the end of the line to `p - normal`.
    fn cap(&self, p: Point, normal: Point, ring: &mut Vec<Point>) {
        ring.push(p + normal);
        match self.stroke.cap {
            Cap::Butt => {}
            Cap::Round => self.arc(p, normal, -normal, -1.0, ring),
            Cap::Square => {
                let ahead = pt(normal.y, -normal.x);
                ring.push(p + normal + ahead);
                ring.push(p - normal + ahead);
            }
        }
        ring.push(p - normal);
    }

    /// A contour without length shows its caps.
    fn dot(&self, p: Point, out: &mut Path) {
        let r = self.half;
        match self.stroke.cap {
            Cap::Butt => {}
            Cap::Round => out.add_circle(p, r, super::Direction::Clockwise),
            Cap::Square => {
                polygon(&[p + pt(-r, -r), p + pt(r, -r), p + pt(r, r), p + pt(-r, r)], out);
            }
        }
    }
}

/// Adds a contour. Backwards, so that every outline winds clockwise.
fn polygon(ring: &[Point], out: &mut Path) {
    let mut points = ring.iter().rev();
    if let Some(first) = points.next() {
        out.move_to(*first);
        for p in points {
            out.line_to(*p);
        }
        out.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::Rect;
    use crate::path::Direction;

    fn area(p: &Path) -> f32 {
        let mut sum = 0.0;
        p.device_lines(&crate::geom::Matrix::IDENTITY, 0.01, |a, b| sum += a.cross(b) * 0.5);
        sum
    }

    #[test]
    fn a_line_becomes_a_rectangle() {
        let mut p = Path::new();
        p.move_to(pt(10.0, 10.0)).line_to(pt(30.0, 10.0));
        let s = Stroke { width: 4.0, ..Stroke::default() };
        assert_eq!(s.outline(&p, 1.0).bounds(), Rect::new(10.0, 8.0, 30.0, 12.0));
        let s = Stroke { width: 4.0, cap: Cap::Square, ..Stroke::default() };
        assert_eq!(s.outline(&p, 1.0).bounds(), Rect::new(8.0, 8.0, 32.0, 12.0));
        let s = Stroke { width: 4.0, cap: Cap::Round, ..Stroke::default() };
        let o = s.outline(&p, 50.0);
        assert_eq!(o.bounds(), Rect::new(8.0, 8.0, 32.0, 12.0));
        assert!((area(&o).abs() - (80.0 + 4.0 * PI)).abs() < 0.05, "{}", area(&o));
    }

    #[test]
    fn joins() {
        let mut p = Path::new();
        p.move_to(pt(0.0, 0.0)).line_to(pt(20.0, 0.0)).line_to(pt(20.0, 20.0));
        let bounds =
            |join, miter| Stroke { width: 4.0, join, miter, cap: Cap::Butt }.outline(&p, 9.0).bounds();
        assert_eq!(bounds(Join::Miter, 4.0), Rect::new(0.0, -2.0, 22.0, 20.0));
        let o = Stroke { width: 4.0, join: Join::Miter, ..Stroke::default() }.outline(&p, 9.0);
        let tip = |o: &Path| o.points().iter().any(|p| p.distance(pt(22.0, -2.0)) < 1e-3);
        assert!(tip(&o));
        let o = Stroke { width: 4.0, join: Join::Miter, miter: 1.0, cap: Cap::Butt }.outline(&p, 9.0);
        assert!(!tip(&o));
    }

    #[test]
    fn a_join_of_curves_follows_their_ends() {
        // Two curves that meet in a narrow angle. The tip lies where straight lines along their ends would have it.
        let (a, b) = (pt(-4.0, -20.0), pt(4.0, -20.0));
        let mut curves = Path::new();
        curves.move_to(pt(-30.0, -30.0)).quad_to(a, Point::ZERO).quad_to(b, pt(30.0, -30.0));
        let mut lines = Path::new();
        lines.move_to(a).line_to(Point::ZERO).line_to(b);
        let s = Stroke { width: 4.0, miter: 9.0, ..Stroke::default() };
        for scale in [0.1, 1.0, 10.0] {
            let (tip, wanted) =
                (s.outline(&curves, scale).bounds().bottom, s.outline(&lines, 1.0).bounds().bottom);
            assert!((tip - wanted).abs() < 1e-3, "{tip} and not {wanted}");
        }
    }

    #[test]
    fn a_ring_has_two_sides() {
        let mut p = Path::new();
        p.add_circle(pt(0.0, 0.0), 50.0, Direction::Clockwise);
        let s = Stroke { width: 10.0, ..Stroke::default() };
        let a = area(&s.outline(&p, 10.0)).abs();
        assert!((a - PI * (55.0f32.powi(2) - 45.0f32.powi(2))).abs() < 2.0, "{a}");
    }

    #[test]
    fn dots() {
        let mut p = Path::new();
        p.move_to(pt(5.0, 5.0)).line_to(pt(5.0, 5.0));
        let mk = |cap| Stroke { width: 4.0, cap, ..Stroke::default() }.outline(&p, 1.0);
        assert!(mk(Cap::Butt).is_empty());
        assert_eq!(mk(Cap::Square).bounds(), Rect::new(3.0, 3.0, 7.0, 7.0));
        assert_eq!(mk(Cap::Round).bounds(), Rect::new(3.0, 3.0, 7.0, 7.0));
    }
}
