//! `PathMeasure`: lengths and positions along the contours of a path.

use super::{Path, Segment, conic_at, conic_part, cubic_at, quad_at, split_cubic, split_quad};
use crate::geom::{Matrix, Point, pt};

/// Android measures curves as chords that are at most this far from the curve.
const LIMIT: f32 = 0.5;

/// A piece of a segment up to the parameter `t`, where the length of the contour is `distance`.
#[derive(Clone, Copy, Debug)]
struct Mark {
    distance: f32,
    segment: u32,
    t: f32,
}

#[derive(Clone, Debug, Default)]
struct Contour {
    segments: Vec<Segment>,
    marks: Vec<Mark>,
    length: f32,
    closed: bool,
}

/// Measures the contours of a path one after the other.
#[derive(Clone, Debug, Default)]
pub struct PathMeasure {
    contours: Vec<Contour>,
    current: usize,
}

impl PathMeasure {
    pub fn new(path: &Path, force_closed: bool) -> PathMeasure {
        PathMeasure::with_scale(path, force_closed, 1.0)
    }

    /// `scale` larger than one measures curves more exactly.
    pub fn with_scale(path: &Path, force_closed: bool, scale: f32) -> PathMeasure {
        let mut contours: Vec<Contour> = Vec::new();
        let mut open: Option<(Contour, Point, Point)> = None;
        let tolerance = LIMIT / scale;
        let mut finish = |open: Option<(Contour, Point, Point)>| {
            let Some((mut c, start, last)) = open else { return };
            if force_closed && !c.closed {
                if last != start {
                    c.add(Segment::Line(last, start), tolerance);
                }
                c.closed = true;
            }
            if c.length > 0.0 && c.length.is_finite() {
                contours.push(c);
            }
        };
        for s in path.segments() {
            match s {
                Segment::Move(p) => finish(open.replace((Contour::default(), p, p))),
                Segment::Close(a, b) => {
                    if let Some((c, _, last)) = &mut open {
                        c.add(Segment::Line(a, b), tolerance);
                        c.closed = true;
                        *last = b;
                    }
                }
                Segment::Line(_, p)
                | Segment::Quad(_, _, p)
                | Segment::Conic(_, _, p, _)
                | Segment::Cubic(_, _, _, p) => {
                    if let Some((c, _, last)) = &mut open {
                        c.add(s, tolerance);
                        *last = p;
                    }
                }
            }
        }
        finish(open);
        PathMeasure { contours, current: 0 }
    }

    fn contour(&self) -> Option<&Contour> {
        self.contours.get(self.current)
    }

    /// The length of the current contour, or zero.
    pub fn length(&self) -> f32 {
        self.contour().map_or(0.0, |c| c.length)
    }

    pub fn is_closed(&self) -> bool {
        self.contour().is_some_and(|c| c.closed)
    }

    /// Goes to the next contour. False at the end.
    pub fn next_contour(&mut self) -> bool {
        self.current = (self.current + 1).min(self.contours.len());
        self.current < self.contours.len()
    }

    /// Position and direction (with length one) at a distance from the start.
    pub fn position(&self, distance: f32) -> Option<(Point, Point)> {
        let c = self.contour()?;
        if distance.is_nan() {
            return None;
        }
        let (segment, t) = c.find(distance.clamp(0.0, c.length));
        Some(at(&c.segments[segment], t))
    }

    /// A matrix that moves the origin to the position and turns it into the direction.
    pub fn matrix(&self, distance: f32, position: bool, tangent: bool) -> Option<Matrix> {
        let (p, d) = self.position(distance)?;
        let mut m = if tangent { Matrix::sin_cos(d.y, d.x) } else { Matrix::IDENTITY };
        if position {
            m = m.post_translate(p.x, p.y);
        }
        Some(m)
    }

    /// Adds the part between two distances to `out`. False when there is none.
    pub fn segment(&self, start: f32, stop: f32, out: &mut Path, start_with_move: bool) -> bool {
        let Some(c) = self.contour() else { return false };
        let (start, stop) = (start.max(0.0), stop.min(c.length));
        if start.is_nan() || stop.is_nan() || start > stop {
            return false;
        }
        let (s0, t0) = c.find(start);
        let (s1, t1) = c.find(stop);
        if start_with_move {
            out.move_to(at(&c.segments[s0], t0).0);
        }
        if s0 == s1 {
            part(&c.segments[s0], t0, t1, out);
        } else {
            part(&c.segments[s0], t0, 1.0, out);
            for s in &c.segments[s0 + 1..s1] {
                part(s, 0.0, 1.0, out);
            }
            part(&c.segments[s1], 0.0, t1, out);
        }
        true
    }
}

impl Contour {
    fn add(&mut self, s: Segment, tolerance: f32) {
        let index = self.segments.len() as u32;
        let before = self.length;
        match s {
            Segment::Line(a, b) => self.mark(a.distance(b), index, 1.0),
            Segment::Quad(a, b, c) => self.quad([a, b, c], 0.0, 1.0, index, tolerance, 0),
            Segment::Conic(a, b, c, w) => {
                self.conic(&(a, b, c, w), (0.0, a), (1.0, c), index, tolerance, 0);
            }
            Segment::Cubic(a, b, c, d) => self.cubic([a, b, c, d], 0.0, 1.0, index, tolerance, 0),
            Segment::Move(_) | Segment::Close(..) => {}
        }
        if self.length > before {
            self.segments.push(s);
        }
    }

    fn mark(&mut self, length: f32, segment: u32, t: f32) {
        let distance = self.length + length;
        // A piece too short to change the sum would give two marks at one distance.
        if distance > self.length {
            self.length = distance;
            self.marks.push(Mark { distance, segment, t });
        }
    }

    fn quad(&mut self, p: [Point; 3], t0: f32, t1: f32, index: u32, tolerance: f32, depth: u32) {
        let mid = p[0].lerp(p[2], 0.5);
        let d = (p[1] - mid) * 0.5;
        if depth < 20 && d.x.abs().max(d.y.abs()) > tolerance {
            let half = (t0 + t1) * 0.5;
            let (a, b) = split_quad(p, 0.5);
            self.quad(a, t0, half, index, tolerance, depth + 1);
            self.quad(b, half, t1, index, tolerance, depth + 1);
        } else {
            self.mark(p[0].distance(p[2]), index, t1);
        }
    }

    fn conic(
        &mut self,
        c: &(Point, Point, Point, f32),
        from: (f32, Point),
        to: (f32, Point),
        index: u32,
        tolerance: f32,
        depth: u32,
    ) {
        let half = (from.0 + to.0) * 0.5;
        let p = conic_at(c.0, c.1, c.2, c.3, half);
        let d = p - from.1.lerp(to.1, 0.5);
        if depth < 20 && d.x.abs().max(d.y.abs()) > tolerance {
            self.conic(c, from, (half, p), index, tolerance, depth + 1);
            self.conic(c, (half, p), to, index, tolerance, depth + 1);
        } else {
            self.mark(from.1.distance(to.1), index, to.0);
        }
    }

    fn cubic(&mut self, p: [Point; 4], t0: f32, t1: f32, index: u32, tolerance: f32, depth: u32) {
        let far = |q: Point, t: f32| {
            let d = q - p[0].lerp(p[3], t);
            d.x.abs().max(d.y.abs()) > tolerance
        };
        if depth < 20 && (far(p[1], 1.0 / 3.0) || far(p[2], 2.0 / 3.0)) {
            let half = (t0 + t1) * 0.5;
            let (a, b) = split_cubic(p, 0.5);
            self.cubic(a, t0, half, index, tolerance, depth + 1);
            self.cubic(b, half, t1, index, tolerance, depth + 1);
        } else {
            self.mark(p[0].distance(p[3]), index, t1);
        }
    }

    /// The segment and the parameter at a distance.
    fn find(&self, distance: f32) -> (usize, f32) {
        let i = self.marks.partition_point(|m| m.distance < distance).min(self.marks.len() - 1);
        let m = self.marks[i];
        let (d0, t0) = match i.checked_sub(1).map(|k| self.marks[k]) {
            Some(before) => (before.distance, if before.segment == m.segment { before.t } else { 0.0 }),
            None => (0.0, 0.0),
        };
        let t = t0 + (m.t - t0) * (distance - d0) / (m.distance - d0);
        (m.segment as usize, t)
    }
}

fn at(s: &Segment, t: f32) -> (Point, Point) {
    let (p, d) = match *s {
        Segment::Line(a, b) | Segment::Close(a, b) => (a.lerp(b, t), b - a),
        Segment::Quad(a, b, c) => {
            let d = if (t == 0.0 && a == b) || (t == 1.0 && b == c) {
                c - a
            } else {
                (b - a) * (1.0 - t) + (c - b) * t
            };
            (quad_at(a, b, c, t), d)
        }
        Segment::Conic(a, b, c, w) => {
            let d = if (t == 0.0 && a == b) || (t == 1.0 && b == c) {
                c - a
            } else {
                // The derivative of the rational curve but for a positive factor.
                let (p20, p10) = (c - a, b - a);
                let k = p10 * w;
                (p20 * w - p20) * (t * t) + (p20 - k * 2.0) * t + k
            };
            (conic_at(a, b, c, w, t), d)
        }
        Segment::Cubic(a, b, c, d) => {
            let u = 1.0 - t;
            let mut v = (b - a) * (u * u) + (c - b) * (2.0 * u * t) + (d - c) * (t * t);
            if v == Point::ZERO {
                v = if t < 0.5 { c - a } else { d - b };
                if v == Point::ZERO {
                    v = d - a;
                }
            }
            (cubic_at(a, b, c, d, t), v)
        }
        Segment::Move(p) => (p, Point::ZERO),
    };
    (p, d.normalized().unwrap_or(pt(0.0, 0.0)))
}

/// Adds the part of a segment between two parameters. The path is already at its start.
fn part(s: &Segment, t0: f32, t1: f32, out: &mut Path) {
    if t0 == t1 {
        // A dash without length still has caps.
        if let Some(p) = out.last_point() {
            out.line_to(p);
        }
        return;
    }
    match *s {
        Segment::Line(a, b) | Segment::Close(a, b) => {
            out.line_to(if t1 == 1.0 { b } else { a.lerp(b, t1) });
        }
        Segment::Quad(a, b, c) => {
            let mut p = [a, b, c];
            if t1 < 1.0 {
                p = split_quad(p, t1).0;
            }
            if t0 > 0.0 {
                p = split_quad(p, t0 / t1).1;
            }
            out.quad_to(p[1], p[2]);
        }
        Segment::Conic(a, b, c, w) => {
            let (p, w) =
                if t0 == 0.0 && t1 == 1.0 { ([a, b, c], w) } else { conic_part([a, b, c], w, t0, t1) };
            out.conic_to(p[1], p[2], w);
        }
        Segment::Cubic(a, b, c, d) => {
            let mut p = [a, b, c, d];
            if t1 < 1.0 {
                p = split_cubic(p, t1).0;
            }
            if t0 > 0.0 {
                p = split_cubic(p, t0 / t1).1;
            }
            out.cubic_to(p[1], p[2], p[3]);
        }
        Segment::Move(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::Rect;
    use crate::path::{Direction, Verb};

    #[test]
    fn measures_a_rectangle() {
        let mut p = Path::new();
        p.add_rect(Rect::new(0.0, 0.0, 30.0, 20.0), Direction::Clockwise);
        p.move_to(pt(50.0, 0.0)).line_to(pt(50.0, 7.0));
        let mut m = PathMeasure::new(&p, false);
        assert_eq!(m.length(), 100.0);
        assert!(m.is_closed());
        assert_eq!(m.position(40.0), Some((pt(30.0, 10.0), pt(0.0, 1.0))));
        let mut out = Path::new();
        assert!(m.segment(25.0, 35.0, &mut out, true));
        assert_eq!(out.points(), [pt(25.0, 0.0), pt(30.0, 0.0), pt(30.0, 5.0)]);
        assert!(m.next_contour());
        assert_eq!(m.length(), 7.0);
        assert!(!m.is_closed());
        assert!(!m.next_contour());
        assert_eq!(m.length(), 0.0);
        assert_eq!(PathMeasure::new(&p, true).contours[1].length, 14.0);
    }

    #[test]
    fn a_circle_is_nearly_round() {
        let mut p = Path::new();
        p.add_circle(pt(0.0, 0.0), 100.0, Direction::Clockwise);
        let m = PathMeasure::new(&p, false);
        assert!((m.length() - 628.3).abs() < 3.0, "{}", m.length());
        let (q, d) = m.position(m.length() / 4.0).unwrap();
        assert!(q.distance(pt(0.0, 100.0)) < 0.5 && d.distance(pt(-1.0, 0.0)) < 0.02);
        let mut out = Path::new();
        m.segment(10.0, 60.0, &mut out, true);
        assert_eq!(out.verbs(), [Verb::Move, Verb::Conic]);
        assert!((out.points()[2].length() - 100.0).abs() < 1e-2);
    }
}
