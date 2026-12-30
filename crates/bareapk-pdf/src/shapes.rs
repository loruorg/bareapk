//! Shapes and matrices between the crates.

use bareapk_gfx::geom::{Matrix, pt};
use bareapk_gfx::path::{FillType, Path, Segment};
use hayro_interpret::{FillRule, hayro_syntax};
use kurbo::{Affine, BezPath, PathEl};

pub(crate) use hayro_interpret::kurbo;

pub(crate) fn matrix(a: Affine) -> Matrix {
    let [a, b, c, d, e, f] = a.as_coeffs().map(|v| v as f32);
    Matrix([a, c, e, b, d, f, 0.0, 0.0, 1.0])
}

pub(crate) fn path(from: &BezPath, rule: FillRule) -> Path {
    let p = |p: kurbo::Point| pt(p.x as f32, p.y as f32);
    let mut out = Path::new();
    for e in from.elements() {
        match *e {
            PathEl::MoveTo(a) => out.move_to(p(a)),
            PathEl::LineTo(a) => out.line_to(p(a)),
            PathEl::QuadTo(a, b) => out.quad_to(p(a), p(b)),
            PathEl::CurveTo(a, b, c) => out.cubic_to(p(a), p(b), p(c)),
            PathEl::ClosePath => out.close(),
        };
    }
    out.fill = if rule == FillRule::EvenOdd { FillType::EvenOdd } else { FillType::Winding };
    out
}

pub(crate) fn affine(m: hayro_syntax::transform::Transform) -> Affine {
    Affine::new(m.as_coeffs())
}

/// The shape for the writer. `None` when it is empty.
pub(crate) fn written(from: &Path) -> Option<krilla::geom::Path> {
    let mut out = krilla::geom::PathBuilder::new();
    for s in from.segments() {
        match s {
            Segment::Move(a) => out.move_to(a.x, a.y),
            Segment::Line(_, a) => out.line_to(a.x, a.y),
            Segment::Quad(_, a, b) => out.quad_to(a.x, a.y, b.x, b.y),
            Segment::Conic(a, b, c, weight) => {
                // Two curves of the second degree for each quarter of a circle are nearer than a pixel can show.
                const PARTS: usize = 4;
                for i in 0..PARTS {
                    let (from, to) = (i as f32 / PARTS as f32, (i + 1) as f32 / PARTS as f32);
                    let at = |t: f32| {
                        let u = 1.0 - t;
                        let (x, y, z) = (u * u, 2.0 * u * t * weight, t * t);
                        (a * x + b * y + c * z) * (1.0 / (x + y + z))
                    };
                    let (p, m, q) = (at(from), at((from + to) / 2.0), at(to));
                    // The control point of the curve through these three points.
                    let c = m * 2.0 - (p + q) * 0.5;
                    out.quad_to(c.x, c.y, q.x, q.y);
                }
            }
            Segment::Cubic(_, a, b, c) => out.cubic_to(a.x, a.y, b.x, b.y, c.x, c.y),
            Segment::Close(..) => out.close(),
        }
    }
    out.finish()
}

pub(crate) fn transform(m: &Matrix) -> krilla::geom::Transform {
    let m = &m.0;
    krilla::geom::Transform::from_row(m[0], m[3], m[1], m[4], m[2], m[5])
}
