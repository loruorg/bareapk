//! `PathEffect` and its subclasses.

use std::sync::Arc;

use super::{Path, PathMeasure, Segment};
use crate::geom::{Matrix, Point, pt};

/// How `PathDashPathEffect` places its shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Path1DStyle {
    Translate,
    Rotate,
    Morph,
}

/// A change of the path before it is stroked or filled.
#[derive(Clone, Debug)]
pub enum PathEffect {
    /// Lengths of lines and gaps in turn, and where in them the path starts.
    Dash { intervals: Vec<f32>, phase: f32 },
    /// Round corners between lines.
    Corner { radius: f32 },
    /// Lines of a given length whose ends are moved at random.
    Discrete { length: f32, deviation: f32 },
    /// A shape, stamped along the path.
    Stamp { shape: Arc<Path>, advance: f32, phase: f32, style: Path1DStyle },
    /// `inner` first, then `outer`.
    Compose { outer: Arc<PathEffect>, inner: Arc<PathEffect> },
    /// Both results together.
    Sum(Arc<PathEffect>, Arc<PathEffect>),
}

/// More pieces than this would only waste memory.
const MAX_PIECES: f32 = 100_000.0;

impl PathEffect {
    /// Android refuses intervals with an odd count, with negative values or with a sum of zero.
    pub fn dash(intervals: &[f32], phase: f32) -> Option<PathEffect> {
        let sum: f32 = intervals.iter().sum();
        let ok = intervals.len() >= 2
            && intervals.len().is_multiple_of(2)
            && intervals.iter().all(|v| *v >= 0.0)
            && sum > 0.0
            && sum.is_finite()
            && phase.is_finite();
        ok.then(|| PathEffect::Dash { intervals: intervals.to_vec(), phase })
    }

    /// The changed path, and whether it is filled instead of stroked. `filled` tells whether the paint fills.
    /// `scale` is the number of pixels for one unit.
    pub fn apply(&self, path: &Path, filled: bool, scale: f32) -> (Path, bool) {
        match self {
            PathEffect::Dash { intervals, phase } => {
                if filled {
                    (path.clone(), true)
                } else {
                    (dash(path, intervals, *phase, scale), false)
                }
            }
            PathEffect::Corner { radius } => (round_corners(path, *radius), filled),
            PathEffect::Discrete { length, deviation } => {
                (scatter(path, *length, *deviation, filled, scale), filled)
            }
            PathEffect::Stamp { shape, advance, phase, style } => {
                (stamp(path, shape, *advance, *phase, *style, scale), true)
            }
            PathEffect::Compose { outer, inner } => {
                let (mid, filled) = inner.apply(path, filled, scale);
                outer.apply(&mid, filled, scale)
            }
            PathEffect::Sum(a, b) => {
                let (mut one, f1) = a.apply(path, filled, scale);
                let (two, f2) = b.apply(path, filled, scale);
                one.add_path(&two, &Matrix::IDENTITY, false);
                (one, f1 && f2)
            }
        }
    }
}

fn dash(path: &Path, intervals: &[f32], phase: f32, scale: f32) -> Path {
    let total: f32 = intervals.iter().sum();
    let mut out = Path::new();
    let mut at = phase.rem_euclid(total);
    let mut first = 0;
    while first + 1 < intervals.len() && at >= intervals[first] {
        at -= intervals[first];
        first += 1;
    }
    let first_length = (intervals[first] - at).max(0.0);
    let mut m = PathMeasure::with_scale(path, false, scale);
    while m.length() > 0.0 {
        let length = m.length();
        if length * intervals.len() as f32 / total > MAX_PIECES {
            out.add_path(path, &Matrix::IDENTITY, false);
            return out;
        }
        // On a closed contour the first piece is drawn at the end, joined with the last one.
        let mut skip = m.is_closed();
        let mut added = false;
        let mut distance = 0.0f64;
        let mut piece = first_length;
        let mut index = first;
        while distance < length as f64 {
            added = index % 2 == 0 && !skip;
            if added {
                m.segment(distance as f32, distance as f32 + piece, &mut out, true);
            }
            distance += piece as f64;
            skip = false;
            index = (index + 1) % intervals.len();
            piece = intervals[index];
        }
        if m.is_closed() && first.is_multiple_of(2) {
            m.segment(0.0, first_length, &mut out, !added);
        }
        if !m.next_contour() {
            break;
        }
    }
    out
}

fn round_corners(path: &Path, radius: f32) -> Path {
    if radius.is_nan() || radius <= 0.0 {
        return path.clone();
    }
    let step = |a: Point, b: Point| {
        let d = b - a;
        let l = d.length();
        if l <= radius * 2.0 { (d * 0.5, false) } else { (d * (radius / l), true) }
    };
    let segments: Vec<Segment> = path.segments().collect();
    let closes_after = |i: usize| {
        segments[i + 1..]
            .iter()
            .take_while(|s| !matches!(s, Segment::Move(_)))
            .any(|s| matches!(s, Segment::Close(..)))
    };
    let mut out = Path { fill: path.fill, ..Path::default() };
    // The corner that is not drawn yet, and the first step of a closed contour.
    let mut corner: Option<Point> = None;
    let mut first: Option<Point> = None;
    let mut fresh = false;
    let line = |out: &mut Path, a: Point, b: Point, fresh: &mut bool, first: &mut Option<Point>| {
        let (s, straight) = step(a, b);
        if *fresh {
            out.move_to(a + s);
            *first = Some(s);
            *fresh = false;
        } else {
            out.quad_to(a, a + s);
        }
        if straight {
            out.line_to(b - s);
        }
    };
    for (i, s) in segments.iter().enumerate() {
        match *s {
            Segment::Move(p) => {
                if let Some(c) = corner.take() {
                    out.line_to(c);
                }
                first = None;
                fresh = closes_after(i);
                if !fresh {
                    out.move_to(p);
                }
            }
            Segment::Line(a, b) => {
                if a != b {
                    line(&mut out, a, b, &mut fresh, &mut first);
                    corner = Some(b);
                }
            }
            Segment::Close(a, b) => {
                if a != b {
                    line(&mut out, a, b, &mut fresh, &mut first);
                    corner = Some(b);
                }
                if let (Some(c), Some(f)) = (corner, first) {
                    out.quad_to(c, c + f);
                }
                out.close();
                corner = None;
            }
            Segment::Quad(a, b, c) => {
                if fresh {
                    out.move_to(a);
                    fresh = false;
                } else if let Some(p) = corner {
                    out.line_to(p);
                }
                out.quad_to(b, c);
                corner = Some(c);
            }
            Segment::Conic(a, b, c, w) => {
                if fresh {
                    out.move_to(a);
                    fresh = false;
                } else if let Some(p) = corner {
                    out.line_to(p);
                }
                out.conic_to(b, c, w);
                corner = Some(c);
            }
            Segment::Cubic(a, b, c, d) => {
                if fresh {
                    out.move_to(a);
                    fresh = false;
                } else if let Some(p) = corner {
                    out.line_to(p);
                }
                out.cubic_to(b, c, d);
                corner = Some(d);
            }
        }
    }
    if let Some(c) = corner {
        out.line_to(c);
    }
    out
}

/// The generator that Android uses here, so that a path is disturbed in the same way.
struct Random(u32);

impl Random {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        ((self.0 as i32) >> 15) as f32 / 65536.0
    }
}

fn scatter(path: &Path, piece: f32, deviation: f32, filled: bool, scale: f32) -> Path {
    let mut out = Path { fill: path.fill, ..Path::default() };
    let mut m = PathMeasure::with_scale(path, filled, scale);
    let seed = (m.length() + 0.5).floor() as u32;
    let mut random = Random(seed ^ seed.rotate_right(16));
    let mut moved = |m: &PathMeasure, at: f32| {
        let (p, d) = m.position(at)?;
        Some(p + pt(d.y, -d.x) * (random.next() * deviation))
    };
    while m.length() > 0.0 {
        let length = m.length();
        if piece.is_nan() || piece * if filled { 3.0 } else { 2.0 } > length || piece <= 0.0 {
            m.segment(0.0, length, &mut out, true);
        } else {
            let mut n = (length / piece).round().min(MAX_PIECES) as usize;
            let delta = length / n as f32;
            let mut at = 0.0;
            if m.is_closed() {
                n -= 1;
                at = delta * 0.5;
            }
            if let Some(p) = moved(&m, at) {
                out.move_to(p);
            }
            for _ in 0..n {
                at += delta;
                if let Some(p) = moved(&m, at) {
                    out.line_to(p);
                }
            }
            if m.is_closed() {
                out.close();
            }
        }
        if !m.next_contour() {
            break;
        }
    }
    out
}

fn stamp(path: &Path, shape: &Path, advance: f32, phase: f32, style: Path1DStyle, scale: f32) -> Path {
    let mut out = Path { fill: shape.fill, ..Path::default() };
    if !(advance > 0.0 && advance.is_finite() && phase.is_finite()) || shape.is_empty() {
        return out;
    }
    let mut start = if phase < 0.0 { -phase % advance } else { advance - phase % advance };
    if start >= advance {
        start = 0.0;
    }
    let mut m = PathMeasure::with_scale(path, false, scale);
    while m.length() > 0.0 {
        let mut at = start;
        if m.length() / advance > MAX_PIECES {
            return out;
        }
        while at < m.length() {
            match style {
                Path1DStyle::Translate => {
                    if let Some(k) = m.matrix(at, true, false) {
                        out.add_path(shape, &k, false);
                    }
                }
                Path1DStyle::Rotate => {
                    if let Some(k) = m.matrix(at, true, true) {
                        out.add_path(shape, &k, false);
                    }
                }
                Path1DStyle::Morph => bend_along(shape, &m, at, &mut out),
            }
            at += advance;
        }
        if !m.next_contour() {
            break;
        }
    }
    out
}

/// Adds a shape whose x axis follows the measured contour.
pub(crate) fn bend_along(shape: &Path, m: &PathMeasure, at: f32, out: &mut Path) {
    let map = |p: Point| match m.position(at + p.x) {
        Some((q, d)) => q + pt(-d.y, d.x) * p.y,
        None => p,
    };
    for s in shape.segments() {
        match s {
            Segment::Move(p) => out.move_to(map(p)),
            // A line can become bent, so it gets a middle point.
            Segment::Line(a, b) => out.quad_to(map(a.lerp(b, 0.5)), map(b)),
            Segment::Quad(_, b, c) => out.quad_to(map(b), map(c)),
            Segment::Conic(_, b, c, w) => out.conic_to(map(b), map(c), w),
            Segment::Cubic(_, b, c, d) => out.cubic_to(map(b), map(c), map(d)),
            Segment::Close(..) => out.close(),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::Rect;
    use crate::path::{Direction, Verb};

    #[test]
    fn dashes_of_a_line() {
        let mut p = Path::new();
        p.move_to(pt(0.0, 0.0)).line_to(pt(25.0, 0.0));
        let e = PathEffect::dash(&[10.0, 5.0], 3.0).unwrap();
        let (d, filled) = e.apply(&p, false, 1.0);
        assert!(!filled);
        let x: Vec<f32> = d.points().iter().map(|p| p.x).collect();
        assert_eq!(x, [0.0, 7.0, 12.0, 22.0]);
        assert!(PathEffect::dash(&[1.0], 0.0).is_none());
        assert!(PathEffect::dash(&[0.0, 0.0], 0.0).is_none());
    }

    #[test]
    fn dashes_join_at_the_start_of_a_closed_contour() {
        let mut p = Path::new();
        p.add_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Direction::Clockwise);
        let (d, _) = PathEffect::dash(&[6.0, 5.0], 0.0).unwrap().apply(&p, false, 1.0);
        // The pieces are 0-6, 11-17, 22-28, 33-39 of 40, so the last one does not reach the first.
        assert_eq!(d.verbs().iter().filter(|v| **v == Verb::Move).count(), 4);
        let (d, _) = PathEffect::dash(&[6.0, 5.5], 0.0).unwrap().apply(&p, false, 1.0);
        // Here the last piece runs from 34.5 to 40 and goes on through the corner.
        assert_eq!(d.verbs().iter().filter(|v| **v == Verb::Move).count(), 3);
    }

    #[test]
    fn corners_get_round() {
        let mut p = Path::new();
        p.add_rect(Rect::new(0.0, 0.0, 100.0, 100.0), Direction::Clockwise);
        let (r, filled) = PathEffect::Corner { radius: 10.0 }.apply(&p, true, 1.0);
        assert!(filled);
        assert_eq!(r.verbs().iter().filter(|v| **v == Verb::Quad).count(), 4);
        assert_eq!(r.points()[0], pt(10.0, 0.0));
        assert_eq!(r.bounds(), Rect::new(0.0, 0.0, 100.0, 100.0));
    }

    #[test]
    fn stamps() {
        let mut dot = Path::new();
        dot.add_rect(Rect::new(-1.0, -1.0, 1.0, 1.0), Direction::Clockwise);
        let mut p = Path::new();
        p.move_to(pt(0.0, 0.0)).line_to(pt(0.0, 30.0));
        for style in [Path1DStyle::Translate, Path1DStyle::Rotate, Path1DStyle::Morph] {
            let e = PathEffect::Stamp { shape: Arc::new(dot.clone()), advance: 10.0, phase: 0.0, style };
            let (s, filled) = e.apply(&p, false, 1.0);
            assert!(filled);
            assert_eq!(s.verbs().iter().filter(|v| **v == Verb::Move).count(), 3);
        }
    }
}
