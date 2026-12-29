//! Paths with the verbs and the rules of `android.graphics.Path`.

mod approximate;
mod arc;
mod effect;
pub(crate) mod flatten;
mod measure;
mod op;
mod parser;
mod region;
mod shapes;
mod stroke;

pub(crate) use effect::bend_along;
pub use effect::{Path1DStyle, PathEffect};
pub use measure::PathMeasure;
pub use op::PathOp;
pub use parser::{PathData, PathDataError};
pub use region::{Region, RegionOp};
pub use stroke::{Cap, Join, Stroke};

use crate::geom::{Matrix, Point, Rect, pt};

/// The kinds of path parts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Verb {
    Move,
    Line,
    Quad,
    /// A quadratic curve whose middle point has a weight. Arcs are made of these.
    Conic,
    Cubic,
    Close,
}

impl Verb {
    /// How many points the verb adds.
    pub fn points(self) -> usize {
        match self {
            Verb::Move | Verb::Line => 1,
            Verb::Quad | Verb::Conic => 2,
            Verb::Cubic => 3,
            Verb::Close => 0,
        }
    }
}

/// `Path.FillType`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FillType {
    #[default]
    Winding,
    EvenOdd,
    InverseWinding,
    InverseEvenOdd,
}

impl FillType {
    pub fn is_inverse(self) -> bool {
        matches!(self, FillType::InverseWinding | FillType::InverseEvenOdd)
    }

    pub fn is_even_odd(self) -> bool {
        matches!(self, FillType::EvenOdd | FillType::InverseEvenOdd)
    }

    pub fn inverted(self) -> FillType {
        match self {
            FillType::Winding => FillType::InverseWinding,
            FillType::EvenOdd => FillType::InverseEvenOdd,
            FillType::InverseWinding => FillType::Winding,
            FillType::InverseEvenOdd => FillType::EvenOdd,
        }
    }
}

/// `Path.Direction`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Direction {
    #[default]
    Clockwise,
    CounterClockwise,
}

/// One part of a path with its start point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Segment {
    Move(Point),
    Line(Point, Point),
    Quad(Point, Point, Point),
    Conic(Point, Point, Point, f32),
    Cubic(Point, Point, Point, Point),
    /// Goes from the first point back to the second, the start of the contour.
    Close(Point, Point),
}

/// Lines and curves.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Path {
    pub(crate) verbs: Vec<Verb>,
    pub(crate) points: Vec<Point>,
    pub(crate) weights: Vec<f32>,
    pub fill: FillType,
    /// Index of the point of the last move, when the contour is still open.
    last_move: Option<usize>,
    /// The point where a contour starts that follows a close.
    restart: Point,
}

impl Path {
    pub fn new() -> Path {
        Path::default()
    }

    pub fn is_empty(&self) -> bool {
        self.verbs.is_empty()
    }

    pub fn verbs(&self) -> &[Verb] {
        &self.verbs
    }

    pub fn points(&self) -> &[Point] {
        &self.points
    }

    pub fn weights(&self) -> &[f32] {
        &self.weights
    }

    /// Removes every part and sets the fill type back.
    pub fn reset(&mut self) {
        *self = Path::default();
    }

    /// Removes every part but keeps the memory and the fill type.
    pub fn rewind(&mut self) {
        self.verbs.clear();
        self.points.clear();
        self.weights.clear();
        self.last_move = None;
        self.restart = Point::ZERO;
    }

    pub fn last_point(&self) -> Option<Point> {
        self.points.last().copied()
    }

    /// Where the next relative part starts.
    fn current(&self) -> Point {
        if self.last_move.is_none() { self.restart } else { self.last_point().unwrap_or_default() }
    }

    pub fn set_last_point(&mut self, p: Point) {
        match self.points.last_mut() {
            Some(last) => *last = p,
            None => {
                self.move_to(p);
            }
        }
    }

    pub fn move_to(&mut self, p: Point) -> &mut Path {
        // Moves in a row are one move.
        if self.verbs.last() == Some(&Verb::Move) {
            *self.points.last_mut().expect("a move has a point") = p;
        } else {
            self.last_move = Some(self.points.len());
            self.verbs.push(Verb::Move);
            self.points.push(p);
        }
        self
    }

    /// Starts a contour where Android starts one: at the last start, or at the origin.
    fn ensure_started(&mut self) {
        if self.last_move.is_none() {
            let p = self.restart;
            self.move_to(p);
        }
    }

    pub fn line_to(&mut self, p: Point) -> &mut Path {
        self.ensure_started();
        self.verbs.push(Verb::Line);
        self.points.push(p);
        self
    }

    pub fn quad_to(&mut self, c: Point, p: Point) -> &mut Path {
        self.ensure_started();
        self.verbs.push(Verb::Quad);
        self.points.extend([c, p]);
        self
    }

    pub fn conic_to(&mut self, c: Point, p: Point, weight: f32) -> &mut Path {
        if weight.is_nan() || weight <= 0.0 {
            return self.line_to(p);
        }
        if !weight.is_finite() {
            self.line_to(c);
            return self.line_to(p);
        }
        if weight == 1.0 {
            return self.quad_to(c, p);
        }
        self.ensure_started();
        self.verbs.push(Verb::Conic);
        self.points.extend([c, p]);
        self.weights.push(weight);
        self
    }

    pub fn cubic_to(&mut self, c1: Point, c2: Point, p: Point) -> &mut Path {
        self.ensure_started();
        self.verbs.push(Verb::Cubic);
        self.points.extend([c1, c2, p]);
        self
    }

    pub fn close(&mut self) -> &mut Path {
        if let Some(i) = self.last_move
            && !matches!(self.verbs.last(), None | Some(Verb::Close))
        {
            self.verbs.push(Verb::Close);
            self.restart = self.points[i];
            self.last_move = None;
        }
        self
    }

    pub fn r_move_to(&mut self, d: Point) -> &mut Path {
        // After a close the move is relative to the last point, not to the start of the contour.
        let from = self.last_point().unwrap_or_default();
        self.move_to(from + d)
    }

    pub fn r_line_to(&mut self, d: Point) -> &mut Path {
        let from = self.current();
        self.line_to(from + d)
    }

    pub fn r_quad_to(&mut self, c: Point, d: Point) -> &mut Path {
        let from = self.current();
        self.quad_to(from + c, from + d)
    }

    pub fn r_conic_to(&mut self, c: Point, d: Point, weight: f32) -> &mut Path {
        let from = self.current();
        self.conic_to(from + c, from + d, weight)
    }

    pub fn r_cubic_to(&mut self, c1: Point, c2: Point, d: Point) -> &mut Path {
        let from = self.current();
        self.cubic_to(from + c1, from + c2, from + d)
    }

    /// Every part in order.
    pub fn segments(&self) -> Segments<'_> {
        Segments {
            path: self,
            verb: 0,
            point: 0,
            weight: 0,
            start: Point::ZERO,
            last: Point::ZERO,
            closed: false,
        }
    }

    /// The bounds of all points, also of those between the ends of curves.
    pub fn bounds(&self) -> Rect {
        Rect::around(&self.points)
    }

    /// The bounds of the drawn shape.
    pub fn tight_bounds(&self) -> Rect {
        let mut all = Vec::with_capacity(self.points.len());
        for s in self.segments() {
            match s {
                Segment::Move(_) | Segment::Close(..) => {}
                Segment::Line(a, b) => all.extend([a, b]),
                Segment::Quad(a, b, c) => {
                    all.extend([a, c]);
                    for t in quad_extrema(a, b, c) {
                        all.push(quad_at(a, b, c, t));
                    }
                }
                Segment::Conic(a, b, c, w) => {
                    all.extend([a, c]);
                    for t in conic_extrema(a, b, c, w) {
                        all.push(conic_at(a, b, c, w, t));
                    }
                }
                Segment::Cubic(a, b, c, d) => {
                    all.extend([a, d]);
                    for t in cubic_extrema(a, b, c, d) {
                        all.push(cubic_at(a, b, c, d, t));
                    }
                }
            }
        }
        if all.is_empty() { self.bounds() } else { Rect::around(&all) }
    }

    pub fn is_finite(&self) -> bool {
        self.points.iter().all(|p| p.is_finite())
    }

    pub fn offset(&mut self, dx: f32, dy: f32) {
        for p in &mut self.points {
            *p = *p + pt(dx, dy);
        }
        self.restart = self.restart + pt(dx, dy);
    }

    /// The image of the path. With perspective, curves are divided until they are nearly right.
    pub fn transformed(&self, m: &Matrix) -> Path {
        if m.is_identity() {
            return self.clone();
        }
        if m.has_perspective() {
            return self.projected(m);
        }
        let mut out = self.clone();
        m.map_points(&mut out.points);
        out.restart = m.map_point(self.restart);
        out
    }

    fn projected(&self, m: &Matrix) -> Path {
        let mut out = Path { fill: self.fill, ..Path::default() };
        for s in self.segments() {
            match s {
                Segment::Move(p) => {
                    out.move_to(m.map_point(p));
                }
                Segment::Line(_, p) => {
                    out.line_to(m.map_point(p));
                }
                Segment::Quad(a, b, c) => project_conic(m, a, b, c, 1.0, &mut out),
                Segment::Conic(a, b, c, w) => project_conic(m, a, b, c, w, &mut out),
                Segment::Cubic(a, b, c, d) => {
                    let mut rest = [a, b, c, d];
                    for i in 0..4 {
                        let (head, tail) = split_cubic(rest, 1.0 / (4 - i) as f32);
                        out.cubic_to(m.map_point(head[1]), m.map_point(head[2]), m.map_point(head[3]));
                        rest = tail;
                    }
                }
                Segment::Close(..) => {
                    out.close();
                }
            }
        }
        out
    }

    /// Adds the parts of another path. With `extend`, its first move becomes a line.
    pub fn add_path(&mut self, other: &Path, m: &Matrix, extend: bool) {
        let moved;
        let src = if m.is_identity() {
            other
        } else {
            moved = other.transformed(m);
            &moved
        };
        let mut first = true;
        for s in src.segments() {
            match s {
                Segment::Move(p) => {
                    if first && extend && !self.is_empty() {
                        self.ensure_started();
                        if self.last_point() != Some(p) {
                            self.line_to(p);
                        }
                    } else {
                        self.move_to(p);
                    }
                }
                Segment::Line(_, p) => {
                    self.line_to(p);
                }
                Segment::Quad(_, c, p) => {
                    self.quad_to(c, p);
                }
                Segment::Conic(_, c, p, w) => {
                    self.conic_to(c, p, w);
                }
                Segment::Cubic(_, c1, c2, p) => {
                    self.cubic_to(c1, c2, p);
                }
                Segment::Close(..) => {
                    self.close();
                }
            }
            first = false;
        }
    }

    /// Twice the area inside of all contours, seen as polygons of their points. Positive when they run clockwise.
    pub(crate) fn signed_area(&self) -> f32 {
        let mut sum = 0.0;
        let mut start = Point::ZERO;
        let mut last = Point::ZERO;
        let mut at = 0;
        for v in &self.verbs {
            for p in &self.points[at..at + v.points()] {
                if *v == Verb::Move {
                    sum += last.cross(start);
                    start = *p;
                } else {
                    sum += last.cross(*p);
                }
                last = *p;
            }
            at += v.points();
        }
        sum + last.cross(start)
    }

    /// The same shape, drawn the other way around.
    pub fn reversed(&self) -> Path {
        let mut contours: Vec<(Vec<Segment>, bool)> = Vec::new();
        for s in self.segments() {
            match s {
                Segment::Move(_) => contours.push((vec![s], false)),
                Segment::Close(..) => {
                    if let Some(c) = contours.last_mut() {
                        c.1 = true;
                    }
                }
                _ => {
                    if let Some(c) = contours.last_mut() {
                        c.0.push(s);
                    }
                }
            }
        }
        let mut out = Path { fill: self.fill, ..Path::default() };
        for (parts, closed) in contours.into_iter().rev() {
            let end = match *parts.last().expect("a contour starts with a move") {
                Segment::Move(p)
                | Segment::Line(_, p)
                | Segment::Quad(_, _, p)
                | Segment::Conic(_, _, p, _)
                | Segment::Cubic(_, _, _, p)
                | Segment::Close(_, p) => p,
            };
            out.move_to(end);
            for s in parts.iter().rev() {
                match *s {
                    Segment::Line(a, _) => out.line_to(a),
                    Segment::Quad(a, b, _) => out.quad_to(b, a),
                    Segment::Conic(a, b, _, w) => out.conic_to(b, a, w),
                    Segment::Cubic(a, b, c, _) => out.cubic_to(c, b, a),
                    Segment::Move(_) | Segment::Close(..) => &mut out,
                };
            }
            if closed {
                out.close();
            }
        }
        out
    }

    /// Same verbs and weights, so that [`Path::interpolate`] works.
    pub fn is_interpolatable(&self, other: &Path) -> bool {
        self.verbs == other.verbs && self.weights == other.weights
    }

    /// The path between this one (at 0) and another (at 1).
    pub fn interpolate(&self, other: &Path, t: f32) -> Option<Path> {
        if !self.is_interpolatable(other) {
            return None;
        }
        let mut out = self.clone();
        for (p, q) in out.points.iter_mut().zip(&other.points) {
            *p = p.lerp(*q, t);
        }
        out.restart = self.restart.lerp(other.restart, t);
        Some(out)
    }
}

/// Iterates over the parts of a path.
pub struct Segments<'a> {
    path: &'a Path,
    verb: usize,
    point: usize,
    weight: usize,
    start: Point,
    last: Point,
    closed: bool,
}

impl Iterator for Segments<'_> {
    type Item = Segment;

    fn next(&mut self) -> Option<Segment> {
        let verb = *self.path.verbs.get(self.verb)?;
        self.verb += 1;
        let p = &self.path.points[self.point..self.point + verb.points()];
        self.point += verb.points();
        let from = self.last;
        Some(match verb {
            Verb::Move => {
                self.start = p[0];
                self.last = p[0];
                Segment::Move(p[0])
            }
            Verb::Line => {
                self.last = p[0];
                Segment::Line(from, p[0])
            }
            Verb::Quad => {
                self.last = p[1];
                Segment::Quad(from, p[0], p[1])
            }
            Verb::Conic => {
                self.last = p[1];
                self.weight += 1;
                Segment::Conic(from, p[0], p[1], self.path.weights[self.weight - 1])
            }
            Verb::Cubic => {
                self.last = p[2];
                Segment::Cubic(from, p[0], p[1], p[2])
            }
            Verb::Close => {
                self.closed = true;
                self.last = self.start;
                Segment::Close(from, self.start)
            }
        })
    }
}

fn project_conic(m: &Matrix, a: Point, b: Point, c: Point, w: f32, out: &mut Path) {
    // The image of a conic is a conic: the weights take part in the projection.
    let [ax, ay, aw] = m.map_homogeneous(a);
    let [bx, by, bw] = m.map_homogeneous(b);
    let [cx, cy, cw] = m.map_homogeneous(c);
    if aw <= 0.0 || bw <= 0.0 || cw <= 0.0 {
        out.line_to(m.map_point(c));
        return;
    }
    let _ = (ax, ay);
    let weight = w * bw / (aw * cw).sqrt();
    out.conic_to(pt(bx / bw, by / bw), pt(cx / cw, cy / cw), weight);
}

pub(crate) fn quad_at(a: Point, b: Point, c: Point, t: f32) -> Point {
    let u = 1.0 - t;
    a * (u * u) + b * (2.0 * u * t) + c * (t * t)
}

pub(crate) fn conic_at(a: Point, b: Point, c: Point, w: f32, t: f32) -> Point {
    let u = 1.0 - t;
    let (ka, kb, kc) = (u * u, 2.0 * u * t * w, t * t);
    (a * ka + b * kb + c * kc) * (1.0 / (ka + kb + kc))
}

pub(crate) fn cubic_at(a: Point, b: Point, c: Point, d: Point, t: f32) -> Point {
    let u = 1.0 - t;
    a * (u * u * u) + b * (3.0 * u * u * t) + c * (3.0 * u * t * t) + d * (t * t * t)
}

/// Divides a cubic curve at `t`.
pub(crate) fn split_cubic(p: [Point; 4], t: f32) -> ([Point; 4], [Point; 4]) {
    let (ab, bc, cd) = (p[0].lerp(p[1], t), p[1].lerp(p[2], t), p[2].lerp(p[3], t));
    let (abc, bcd) = (ab.lerp(bc, t), bc.lerp(cd, t));
    let mid = abc.lerp(bcd, t);
    ([p[0], ab, abc, mid], [mid, bcd, cd, p[3]])
}

/// Divides a quadratic curve at `t`.
pub(crate) fn split_quad(p: [Point; 3], t: f32) -> ([Point; 3], [Point; 3]) {
    let (ab, bc) = (p[0].lerp(p[1], t), p[1].lerp(p[2], t));
    let mid = ab.lerp(bc, t);
    ([p[0], ab, mid], [mid, bc, p[2]])
}

/// The part of a conic between two parameters, as points and weight.
pub(crate) fn conic_part(p: [Point; 3], w: f32, t0: f32, t1: f32) -> ([Point; 3], f32) {
    // Blossoming in homogeneous coordinates.
    let h = [[p[0].x, p[0].y, 1.0], [p[1].x * w, p[1].y * w, w], [p[2].x, p[2].y, 1.0]];
    let polar = |s: f32, t: f32| -> [f32; 3] {
        std::array::from_fn(|i| {
            let ab = h[0][i] + (h[1][i] - h[0][i]) * s;
            let bc = h[1][i] + (h[2][i] - h[1][i]) * s;
            ab + (bc - ab) * t
        })
    };
    let (a, b, c) = (polar(t0, t0), polar(t0, t1), polar(t1, t1));
    let flat = |v: [f32; 3]| pt(v[0] / v[2], v[1] / v[2]);
    ([flat(a), flat(b), flat(c)], b[2] / (a[2] * c[2]).sqrt())
}

fn inside(t: f32) -> Option<f32> {
    (t > 0.0 && t < 1.0).then_some(t)
}

fn quad_extrema(a: Point, b: Point, c: Point) -> impl Iterator<Item = f32> {
    let one = |a: f32, b: f32, c: f32| inside((a - b) / (a - 2.0 * b + c));
    [one(a.x, b.x, c.x), one(a.y, b.y, c.y)].into_iter().flatten()
}

fn conic_extrema(a: Point, b: Point, c: Point, w: f32) -> impl Iterator<Item = f32> {
    let one = |a: f32, b: f32, c: f32| {
        // Zeros of the derivative of the rational function.
        let (p20, p10) = (c - a, b - a);
        roots(w * p20 - p20, p20 - 2.0 * w * p10, w * p10)
    };
    one(a.x, b.x, c.x).into_iter().chain(one(a.y, b.y, c.y)).flatten()
}

fn cubic_extrema(a: Point, b: Point, c: Point, d: Point) -> impl Iterator<Item = f32> {
    let one = |a: f32, b: f32, c: f32, d: f32| roots(d - a + 3.0 * (b - c), 2.0 * (a - 2.0 * b + c), b - a);
    one(a.x, b.x, c.x, d.x).into_iter().chain(one(a.y, b.y, c.y, d.y)).flatten()
}

/// Zeros of `a t^2 + b t + c` between 0 and 1.
pub(crate) fn roots(a: f32, b: f32, c: f32) -> [Option<f32>; 2] {
    let (a, b, c) = (a as f64, b as f64, c as f64);
    if a.abs() < 1e-12 {
        return [if b != 0.0 { inside((-c / b) as f32) } else { None }, None];
    }
    let d = b * b - 4.0 * a * c;
    if d < 0.0 {
        return [None, None];
    }
    let q = -0.5 * (b + d.sqrt().copysign(b));
    let first = inside((q / a) as f32);
    let second = if q != 0.0 { inside((c / q) as f32) } else { None };
    [first, second]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_after_close_starts_at_the_contour_start() {
        let mut p = Path::new();
        p.move_to(pt(3.0, 4.0)).line_to(pt(10.0, 4.0)).close().line_to(pt(5.0, 9.0));
        assert_eq!(p.verbs(), [Verb::Move, Verb::Line, Verb::Close, Verb::Move, Verb::Line]);
        assert_eq!(p.points()[2], pt(3.0, 4.0));
        let mut q = Path::new();
        q.line_to(pt(1.0, 1.0));
        assert_eq!(q.points()[0], Point::ZERO);
    }

    #[test]
    fn tight_bounds_of_curves() {
        let mut p = Path::new();
        p.move_to(pt(0.0, 0.0)).quad_to(pt(50.0, 100.0), pt(100.0, 0.0));
        assert_eq!(p.bounds(), Rect::new(0.0, 0.0, 100.0, 100.0));
        assert_eq!(p.tight_bounds(), Rect::new(0.0, 0.0, 100.0, 50.0));
        let mut p = Path::new();
        p.add_circle(pt(50.0, 50.0), 20.0, Direction::Clockwise);
        let b = p.tight_bounds();
        assert!((b.left - 30.0).abs() < 1e-3 && (b.bottom - 70.0).abs() < 1e-3);
    }

    #[test]
    fn reversed_twice_is_the_same() {
        let mut p = Path::new();
        p.move_to(pt(0.0, 0.0)).line_to(pt(9.0, 0.0)).conic_to(pt(9.0, 9.0), pt(0.0, 9.0), 0.7);
        assert_eq!(p.reversed().reversed(), p);
    }

    #[test]
    fn a_projected_circle_stays_on_the_image() {
        let m = Matrix([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.002, 0.001, 1.0]);
        let mut c = Path::new();
        c.add_circle(pt(100.0, 100.0), 50.0, Direction::Clockwise);
        let back = m.invert().unwrap();
        for s in c.transformed(&m).segments() {
            if let Segment::Conic(a, b, d, w) = s {
                for i in 0..=8 {
                    let p = back.map_point(conic_at(a, b, d, w, i as f32 / 8.0));
                    assert!((p.distance(pt(100.0, 100.0)) - 50.0).abs() < 0.02);
                }
            }
        }
    }
}
