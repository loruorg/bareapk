//! `Path.op`: set operations on filled shapes.

use kurbo::{BezPath, PathEl};
use linesweeper::topology::{BinaryWindingNumber, Topology};

use super::{Direction, FillType, Path, Segment, conic_part};
use crate::geom::{Point, pt};

/// `Path.Op`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathOp {
    Difference,
    Intersect,
    Union,
    Xor,
    ReverseDifference,
}

impl PathOp {
    fn keeps(self, a: bool, b: bool) -> bool {
        match self {
            PathOp::Difference => a && !b,
            PathOp::Intersect => a && b,
            PathOp::Union => a || b,
            PathOp::Xor => a != b,
            PathOp::ReverseDifference => b && !a,
        }
    }
}

impl Path {
    /// The shape that `op` makes of two filled shapes. `None` when a path is not finite or the shapes are too
    /// degenerate for the computation.
    pub fn op(a: &Path, b: &Path, op: PathOp) -> Option<Path> {
        if op == PathOp::Intersect
            && let (Some(r), Some(q)) = (a.as_rect(), b.as_rect())
        {
            let both = r.intersect(&q);
            let mut out = Path { fill: FillType::EvenOdd, ..Path::default() };
            if !both.is_empty() {
                out.add_rect(both, Direction::Clockwise);
            }
            return Some(out);
        }
        if !a.is_finite() || !b.is_finite() {
            return None;
        }
        let inside = |fill: FillType, w: i32| {
            let on = if fill.is_even_odd() { w % 2 != 0 } else { w != 0 };
            on != fill.is_inverse()
        };
        // Whether the endless outside belongs to the result.
        let outside = op.keeps(a.fill.is_inverse(), b.fill.is_inverse());
        let (one, two) = (to_bez(a), to_bez(b));
        let extent = a.bounds().join(&b.bounds());
        let largest = [extent.left, extent.top, extent.right, extent.bottom].map(f32::abs);
        let largest = largest.into_iter().fold(1.0f32, f32::max) as f64;
        let eps = (largest * 1e-9).max(1e-6);
        // The sweep checks its own rules with assertions. A shape that breaks one gives no result here, as in
        // Android, where the operation then returns false.
        let run = std::panic::AssertUnwindSafe(|| {
            let top = Topology::from_paths_binary(&one, &two, eps).ok()?;
            Some(top.contours(|w: &BinaryWindingNumber| {
                op.keeps(inside(a.fill, w.shape_a), inside(b.fill, w.shape_b)) != outside
            }))
        });
        let contours = std::panic::catch_unwind(run).ok()??;
        let fill = if outside { FillType::InverseEvenOdd } else { FillType::EvenOdd };
        let mut out = Path { fill, ..Path::default() };
        for c in contours.contours() {
            append(&c.path, &mut out);
        }
        Some(out)
    }
}

fn to_bez(path: &Path) -> BezPath {
    let k = |p: Point| kurbo::Point::new(p.x as f64, p.y as f64);
    let mut out = BezPath::new();
    let mut open: Option<(Point, Point)> = None;
    for s in path.segments() {
        match s {
            Segment::Move(p) => {
                if let Some((start, last)) = open.replace((p, p)) {
                    end(&mut out, start, last);
                }
                out.move_to(k(p));
            }
            Segment::Line(_, p) => {
                out.line_to(k(p));
                open = open.map(|o| (o.0, p));
            }
            Segment::Quad(_, c, p) => {
                out.quad_to(k(c), k(p));
                open = open.map(|o| (o.0, p));
            }
            Segment::Conic(a, b, c, w) => {
                for i in 0..2 {
                    let t = i as f32 * 0.5;
                    let (q, w) = conic_part([a, b, c], w, t, t + 0.5);
                    let m = 4.0 / 3.0 * w / (1.0 + w);
                    let last = if i == 1 { c } else { q[2] };
                    out.curve_to(k(q[0].lerp(q[1], m)), k(q[2].lerp(q[1], m)), k(last));
                }
                open = open.map(|o| (o.0, c));
            }
            Segment::Cubic(_, c1, c2, p) => {
                out.curve_to(k(c1), k(c2), k(p));
                open = open.map(|o| (o.0, p));
            }
            Segment::Close(..) => {
                if let Some((start, last)) = open.take() {
                    end(&mut out, start, last);
                }
            }
        }
    }
    if let Some((start, last)) = open {
        end(&mut out, start, last);
    }
    out
}

fn end(out: &mut BezPath, start: Point, last: Point) {
    if start != last {
        out.line_to(kurbo::Point::new(start.x as f64, start.y as f64));
    }
    out.close_path();
}

/// Adds a contour without the tiny lines that the sweep leaves at crossings.
fn append(src: &BezPath, out: &mut Path) {
    let k = |p: kurbo::Point| pt(p.x as f32, p.y as f32);
    let mut start = Point::ZERO;
    let mut last = Point::ZERO;
    let near = |a: Point, b: Point| a.distance(b) < 1e-4;
    let elements = src.elements();
    for (i, e) in elements.iter().enumerate() {
        match *e {
            PathEl::MoveTo(p) => {
                start = k(p);
                last = start;
                out.move_to(start);
            }
            PathEl::LineTo(p) => {
                let p = k(p);
                let closes = matches!(elements.get(i + 1), None | Some(PathEl::ClosePath)) && near(p, start);
                if !near(p, last) && !closes {
                    out.line_to(p);
                    last = p;
                }
            }
            PathEl::QuadTo(c, p) => {
                last = k(p);
                out.quad_to(k(c), last);
            }
            PathEl::CurveTo(c1, c2, p) => {
                last = k(p);
                out.cubic_to(k(c1), k(c2), last);
            }
            PathEl::ClosePath => {
                out.close();
            }
        }
    }
    out.close();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::{IRect, Rect};
    use crate::path::Region;

    const OPS: [PathOp; 5] =
        [PathOp::Difference, PathOp::Intersect, PathOp::Union, PathOp::Xor, PathOp::ReverseDifference];

    fn compare(a: &Path, b: &Path) {
        let clip = Region::from(IRect::new(-20, -20, 220, 220));
        let (ra, rb) = (Region::from_path(a, &clip), Region::from_path(b, &clip));
        for op in OPS {
            let c = Path::op(a, b, op).unwrap();
            let rc = Region::from_path(&c, &clip);
            let mut wrong = 0;
            for y in -20..220 {
                for x in -20..220 {
                    if rc.contains(x, y) != op.keeps(ra.contains(x, y), rb.contains(x, y)) {
                        wrong += 1;
                    }
                }
            }
            // Centres that lie on an edge may fall to either side.
            assert!(wrong < 60, "{op:?}: {wrong} pixels differ");
        }
    }

    #[test]
    fn ops_agree_with_pixels() {
        let mut a = Path::new();
        a.add_circle(pt(80.0, 80.0), 60.3, Direction::Clockwise);
        let mut b = Path::new();
        b.add_rect(Rect::new(70.2, 60.1, 180.7, 150.4), Direction::CounterClockwise);
        compare(&a, &b);
        let mut star = Path::new();
        star.move_to(pt(100.0, 10.0));
        for i in 1..5 {
            let t = i as f32 * 144.0f32.to_radians();
            star.line_to(pt(100.0 + 90.0 * t.sin(), 100.0 - 90.0 * t.cos()));
        }
        star.close();
        compare(&star, &a);
        star.fill = FillType::EvenOdd;
        compare(&star, &a);
        star.fill = FillType::InverseWinding;
        compare(&star, &a);
    }

    #[test]
    fn rectangles_stay_rectangles() {
        let a = Path::from_rect(Rect::new(0.0, 0.0, 10.0, 10.0));
        let b = Path::from_rect(Rect::new(5.0, 5.0, 20.0, 20.0));
        let c = Path::op(&a, &b, PathOp::Intersect).unwrap();
        assert_eq!(c.as_rect(), Some(Rect::new(5.0, 5.0, 10.0, 10.0)));
        let u = Path::op(&a, &b, PathOp::Union).unwrap();
        assert_eq!(u.bounds(), Rect::new(0.0, 0.0, 20.0, 20.0));
        assert!(Path::op(&a, &Path::new(), PathOp::Intersect).unwrap().is_empty());
        let d = Path::op(&a, &a, PathOp::Difference).unwrap();
        assert!(d.tight_bounds().is_empty());
    }
}
