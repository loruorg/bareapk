//! `Path.approximate`: the path as points with their share of the whole length.

use super::{Path, Segment, conic_at, cubic_at, quad_at};
use crate::geom::Point;

impl Path {
    /// Triples of fraction, x and y. No curve point is farther from its line than `error`.
    pub fn approximate(&self, error: f32) -> Vec<f32> {
        let mut points: Vec<Point> = Vec::new();
        let mut lengths: Vec<f32> = Vec::new();
        let error2 = error * error;
        for s in self.segments() {
            match s {
                Segment::Move(p) => {
                    // A move adds no length.
                    let at = lengths.last().copied().unwrap_or(0.0);
                    points.push(p);
                    lengths.push(at);
                }
                Segment::Line(_, p) | Segment::Close(_, p) => add_line(p, &mut points, &mut lengths),
                Segment::Quad(a, b, c) => {
                    curve(&|t| quad_at(a, b, c, t), error2, false, &mut points, &mut lengths);
                }
                Segment::Conic(a, b, c, w) => {
                    curve(&|t| conic_at(a, b, c, w, t), error2, false, &mut points, &mut lengths);
                }
                Segment::Cubic(a, b, c, d) => {
                    curve(&|t| cubic_at(a, b, c, d, t), error2, true, &mut points, &mut lengths);
                }
            }
        }
        if points.is_empty() {
            points.push(Point::ZERO);
            lengths.push(0.0);
        }
        let total = *lengths.last().expect("not empty");
        if total == 0.0 {
            // Callers need two points with the fractions zero and one.
            points.push(*points.last().expect("not empty"));
            lengths.push(1.0);
        }
        let total = if total == 0.0 { 1.0 } else { total };
        points.iter().zip(&lengths).flat_map(|(p, l)| [l / total, p.x, p.y]).collect()
    }
}

fn add_line(p: Point, points: &mut Vec<Point>, lengths: &mut Vec<f32>) {
    let (last, at) = match (points.last(), lengths.last()) {
        (Some(p), Some(l)) => (*p, *l),
        _ => (p, 0.0),
    };
    if last != p {
        points.push(p);
        lengths.push(at + last.distance(p));
    }
}

fn curve(
    at: &dyn Fn(f32) -> Point,
    error2: f32,
    double_check: bool,
    points: &mut Vec<Point>,
    lengths: &mut Vec<f32>,
) {
    let mut steps = vec![(0.0f32, at(0.0)), (1.0f32, at(1.0))];
    let mut i = 0;
    while i + 1 < steps.len() {
        let (t0, p0) = steps[i];
        let (t1, p1) = steps[i + 1];
        let mid = (t0 + t1) * 0.5;
        let p = at(mid);
        let off = |t: f32, q: Point| {
            let line = p0.lerp(p1, (t - t0) / (t1 - t0));
            let d = q - line;
            d.dot(d) > error2
        };
        let mut split = off(mid, p);
        if !split && double_check {
            // The middle of an S lies on its chord.
            let quarter = (t0 + mid) * 0.5;
            split = off(quarter, at(quarter));
        }
        if split && t1 - t0 > 1e-5 && steps.len() < 1 << 16 {
            steps.insert(i + 1, (mid, p));
        } else {
            i += 1;
        }
    }
    for (_, p) in steps {
        add_line(p, points, lengths);
    }
}

#[cfg(test)]
mod tests {
    use crate::geom::pt;
    use crate::path::Path;

    #[test]
    fn fractions_run_from_zero_to_one() {
        let mut p = Path::new();
        p.move_to(pt(0.0, 0.0)).line_to(pt(30.0, 0.0)).line_to(pt(30.0, 10.0));
        assert_eq!(p.approximate(0.5), [0.0, 0.0, 0.0, 0.75, 30.0, 0.0, 1.0, 30.0, 10.0]);
        assert_eq!(Path::new().approximate(0.5), [0.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
        let mut p = Path::new();
        p.move_to(pt(0.0, 0.0)).cubic_to(pt(0.0, 50.0), pt(100.0, 50.0), pt(100.0, 100.0));
        let a = p.approximate(0.5);
        assert!(a.len() > 12 && a[a.len() - 3] == 1.0);
    }
}
