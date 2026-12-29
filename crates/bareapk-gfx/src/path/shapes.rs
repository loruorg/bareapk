//! Rectangles, ovals and arcs as parts of a path. Start points and order are those of Android, because
//! dashes, `PathMeasure` and `PathIterator` show them.

use super::arc::{self, Arc};
use super::{Direction, Path, Verb};
use crate::geom::{Point, RRect, Rect, pt};

/// The weight of a quarter of a circle.
pub(crate) const QUARTER: f32 = std::f32::consts::FRAC_1_SQRT_2;

impl Path {
    pub fn from_rect(r: Rect) -> Path {
        let mut p = Path::new();
        p.add_rect(r, Direction::Clockwise);
        p
    }

    pub fn from_rrect(r: &RRect) -> Path {
        let mut p = Path::new();
        p.add_rrect(r, Direction::Clockwise);
        p
    }

    pub fn from_oval(r: Rect) -> Path {
        let mut p = Path::new();
        p.add_oval(r, Direction::Clockwise);
        p
    }

    pub fn add_rect(&mut self, r: Rect, dir: Direction) {
        self.add_rect_from(r, dir, 0);
    }

    fn add_rect_from(&mut self, r: Rect, dir: Direction, start: usize) {
        self.add_polygon_from(&r.corners(), dir, start);
    }

    fn add_polygon_from(&mut self, c: &[Point; 4], dir: Direction, start: usize) {
        let step = step(dir, 4);
        self.move_to(c[start % 4]);
        for i in 1..4 {
            self.line_to(c[(start + i * step) % 4]);
        }
        self.close();
    }

    pub fn add_oval(&mut self, r: Rect, dir: Direction) {
        self.add_oval_from(r, dir, 1);
    }

    fn add_oval_from(&mut self, r: Rect, dir: Direction, start: usize) {
        let c = r.center();
        let ends = [pt(c.x, r.top), pt(r.right, c.y), pt(c.x, r.bottom), pt(r.left, c.y)];
        let corners = r.corners();
        self.move_to(ends[start % 4]);
        let step = step(dir, 4);
        // The corner that a quarter goes around: after the end clockwise, before it the other way.
        let first = start + usize::from(dir == Direction::Clockwise);
        for i in 0..4 {
            let corner = corners[(first + i * step) % 4];
            self.conic_to(corner, ends[(start + (i + 1) * step) % 4], QUARTER);
        }
        self.close();
    }

    pub fn add_circle(&mut self, c: Point, radius: f32, dir: Direction) {
        if radius > 0.0 {
            self.add_oval(Rect::new(c.x - radius, c.y - radius, c.x + radius, c.y + radius), dir);
        }
    }

    pub fn add_rrect(&mut self, r: &RRect, dir: Direction) {
        let start = if dir == Direction::Clockwise { 6 } else { 7 };
        if r.is_rect() || r.rect.is_empty() {
            return self.add_rect_from(r.rect, dir, start / 2);
        }
        if r.is_oval() {
            return self.add_oval_from(r.rect, dir, start / 2);
        }
        let (b, q) = (&r.rect, &r.radii);
        let ends = [
            pt(b.left + q[0].x, b.top),
            pt(b.right - q[1].x, b.top),
            pt(b.right, b.top + q[1].y),
            pt(b.right, b.bottom - q[2].y),
            pt(b.right - q[2].x, b.bottom),
            pt(b.left + q[3].x, b.bottom),
            pt(b.left, b.bottom - q[3].y),
            pt(b.left, b.top + q[0].y),
        ];
        let corners = b.corners();
        let step = step(dir, 8);
        let mut at = start;
        self.move_to(ends[at]);
        for _ in 0..4 {
            at = (at + step) % 8;
            self.line_to(ends[at]);
            // Both neighbours of a corner have indexes 2k-1 and 2k.
            let corner = if dir == Direction::Clockwise { at.div_ceil(2) % 4 } else { (at / 2) % 4 };
            at = (at + step) % 8;
            self.conic_to(corners[corner], ends[at], QUARTER);
        }
        self.close();
    }

    /// `Path.arcTo`: joins the arc with a line, unless `force_move` is set. The sweep counts modulo 360 degrees.
    pub fn arc_to(&mut self, oval: Rect, start: f32, sweep: f32, force_move: bool) {
        if oval.width() < 0.0 || oval.height() < 0.0 {
            return;
        }
        let force_move = force_move || self.is_empty();
        let begin = |path: &mut Path, p: Point| {
            if force_move {
                path.move_to(p);
            } else {
                path.ensure_started();
                let near = |a: f32, b: f32| (a - b).abs() <= 1.0 / 4096.0;
                let last = path.last_point().unwrap_or_default();
                if !(near(last.x, p.x) && near(last.y, p.y)) {
                    path.line_to(p);
                }
            }
        };
        match arc::build(&oval, start, sweep) {
            Arc::Point(p) => begin(self, p),
            Arc::Curves { from, parts } => {
                begin(self, from);
                for (c, p, w) in parts {
                    self.conic_to(c, p, w);
                }
            }
        }
    }

    /// `Path.addArc`: a new contour. A sweep of a full turn or more is a closed oval.
    pub fn add_arc(&mut self, oval: Rect, start: f32, sweep: f32) {
        if oval.is_empty() || sweep == 0.0 {
            return;
        }
        if sweep.abs() >= 360.0 {
            let quarter = start / 90.0;
            let nearest = (quarter + 0.5).floor();
            if (quarter - nearest).abs() <= 1.0 / 4096.0 {
                let mut index = (nearest + 1.0) % 4.0;
                if index < 0.0 {
                    index += 4.0;
                }
                let dir = if sweep > 0.0 { Direction::Clockwise } else { Direction::CounterClockwise };
                return self.add_oval_from(oval, dir, index as usize);
            }
        }
        self.arc_to(oval, start, sweep, true);
    }

    /// The shape that `Canvas.drawArc` fills or strokes.
    pub fn for_draw_arc(oval: Rect, start: f32, sweep: f32, use_center: bool, fills: bool) -> Path {
        let mut path = Path::new();
        if fills && !use_center && sweep.abs() >= 360.0 {
            path.add_oval(oval, Direction::Clockwise);
            return path;
        }
        if use_center {
            path.move_to(oval.center());
        }
        let step = 360.0f32.copysign(sweep);
        let mut at = start;
        let mut rest = sweep;
        while rest.abs() >= 360.0 {
            path.arc_to(oval, at, step * 0.5, false);
            path.arc_to(oval, at + step * 0.5, step * 0.5, false);
            at += step;
            rest -= step;
            if path.verbs().len() > 64 {
                rest %= 360.0;
            }
        }
        path.arc_to(oval, at, rest, false);
        if use_center {
            path.close();
        }
        path
    }

    /// The rectangle when the path is exactly one closed or closable rectangle.
    pub fn as_rect(&self) -> Option<Rect> {
        let closed = self.verbs.last() == Some(&Verb::Close);
        let body = &self.verbs[..self.verbs.len() - usize::from(closed)];
        if body.first() != Some(&Verb::Move) || body.len() < 4 || body[1..].iter().any(|v| *v != Verb::Line) {
            return None;
        }
        let p = &self.points;
        let ok = match p.len() {
            4 => true,
            5 => p[4] == p[0],
            _ => false,
        };
        if !ok || self.fill.is_inverse() {
            return None;
        }
        let across = p[0].y == p[1].y && p[1].x == p[2].x && p[2].y == p[3].y && p[3].x == p[0].x;
        let down = p[0].x == p[1].x && p[1].y == p[2].y && p[2].x == p[3].x && p[3].y == p[0].y;
        (across || down).then(|| Rect::around(&p[..4]))
    }

    /// `Path.isConvex`: one contour that turns only one way.
    pub fn is_convex(&self) -> bool {
        let mut contours = 0;
        let mut dirs: Vec<Point> = Vec::with_capacity(self.points.len());
        let mut start = Point::ZERO;
        let mut last = Point::ZERO;
        for (i, p) in self.points_with_moves() {
            if i {
                contours += 1;
                start = p;
            } else if p != last {
                dirs.push(p - last);
            }
            last = p;
        }
        if contours > 1 || !self.is_finite() {
            return false;
        }
        if last != start {
            dirs.push(start - last);
        }
        if dirs.len() < 3 {
            return true;
        }
        let mut sign = 0.0f32;
        let mut turns = 0;
        let mut last_dx = 0.0f32;
        for (i, d) in dirs.iter().enumerate() {
            let next = dirs[(i + 1) % dirs.len()];
            let c = d.cross(next);
            let limit = (d.length() * next.length()) * 1e-6;
            if c.abs() > limit {
                if sign != 0.0 && sign.signum() != c.signum() {
                    return false;
                }
                sign = c;
            }
            // A star turns one way too, but it changes its direction along x more than twice.
            if d.x != 0.0 {
                if last_dx != 0.0 && (d.x > 0.0) != (last_dx > 0.0) {
                    turns += 1;
                }
                last_dx = d.x;
            }
        }
        turns <= 2
    }

    fn points_with_moves(&self) -> impl Iterator<Item = (bool, Point)> {
        let mut at = 0;
        self.verbs.iter().flat_map(move |v| {
            let from = at;
            at += v.points();
            (from..at).map(move |i| (*v == Verb::Move, self.points[i]))
        })
    }
}

/// Forward or backward in a ring of `n`.
fn step(dir: Direction, n: usize) -> usize {
    if dir == Direction::Clockwise { 1 } else { n - 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_rect_starts_at_the_lower_left() {
        let mut p = Path::new();
        p.add_rrect(&RRect::new(Rect::new(0.0, 0.0, 100.0, 50.0), 10.0, 5.0), Direction::Clockwise);
        assert_eq!(p.points()[0], pt(0.0, 45.0));
        assert_eq!(p.points()[1], pt(0.0, 5.0));
        assert_eq!(p.points()[2..4], [pt(0.0, 0.0), pt(10.0, 0.0)]);
        assert_eq!(p.verbs().len(), 10);
        let mut q = Path::new();
        q.add_rrect(&RRect::new(Rect::new(0.0, 0.0, 100.0, 50.0), 10.0, 5.0), Direction::CounterClockwise);
        assert_eq!(q.points()[0], pt(0.0, 5.0));
        assert_eq!(q.points()[1], pt(0.0, 45.0));
        assert_eq!(q.points()[2..4], [pt(0.0, 50.0), pt(10.0, 50.0)]);
    }

    #[test]
    fn oval_starts_at_the_right() {
        for dir in [Direction::Clockwise, Direction::CounterClockwise] {
            let mut p = Path::new();
            p.add_oval(Rect::new(0.0, 0.0, 10.0, 20.0), dir);
            assert_eq!(p.points()[0], pt(10.0, 10.0));
            let below = if dir == Direction::Clockwise { 20.0 } else { 0.0 };
            assert_eq!(p.points()[1..3], [pt(10.0, below), pt(5.0, below)]);
            assert!(p.is_convex());
        }
    }

    #[test]
    fn arcs() {
        let oval = Rect::new(-10.0, -10.0, 10.0, 10.0);
        let mut p = Path::new();
        p.arc_to(oval, 0.0, 90.0, false);
        assert_eq!(p.verbs(), [Verb::Move, Verb::Conic]);
        assert!(p.points()[2].distance(pt(0.0, 10.0)) < 1e-4);
        let mut p = Path::new();
        p.arc_to(oval, 0.0, 200.0, false);
        assert_eq!(p.verbs(), [Verb::Move, Verb::Conic, Verb::Conic, Verb::Conic]);
        // A full turn has equal ends, so only the start remains.
        let mut p = Path::new();
        p.arc_to(oval, 0.0, 360.0, false);
        assert_eq!(p.verbs(), [Verb::Move]);
        let mut p = Path::new();
        p.add_arc(oval, 0.0, 360.0);
        assert_eq!(p.verbs().last(), Some(&Verb::Close));
    }

    #[test]
    fn rect_is_recognized() {
        let r = Rect::new(1.0, 2.0, 3.0, 4.0);
        assert_eq!(Path::from_rect(r).as_rect(), Some(r));
        let mut p = Path::new();
        p.move_to(pt(0.0, 0.0)).line_to(pt(5.0, 1.0)).line_to(pt(5.0, 5.0)).line_to(pt(0.0, 5.0));
        assert_eq!(p.as_rect(), None);
        assert!(p.is_convex());
        p.line_to(pt(3.0, 2.0));
        assert!(!p.is_convex());
    }
}
