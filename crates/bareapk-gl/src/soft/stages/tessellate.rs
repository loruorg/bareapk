//! Cuts a patch into triangles, lines or points.

use crate::glsl::tree::{Primitive, Tessellation};
use crate::limits::TESS_LEVEL;

/// The places of the vertices in the patch, and the vertices of each primitive.
#[derive(Default, Debug)]
pub struct Cut {
    pub places: Vec<[f32; 3]>,
    pub order: Vec<u32>,
    pub corners: usize,
}

/// How the sides are cut.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Spacing {
    Equal,
    Even,
    Odd,
}

/// A vertex on a side: how far it is from the start, and its number.
type Side = Vec<(f32, u32)>;

impl Spacing {
    /// The level as it counts, and the number of its parts.
    fn rounded(self, level: f32) -> (f32, usize) {
        let most = TESS_LEVEL as f32;
        match self {
            Self::Equal => {
                let level = level.clamp(1.0, most).ceil();
                (level, level as usize)
            }
            Self::Even => {
                let level = level.clamp(2.0, most);
                (level, (level / 2.0).ceil() as usize * 2)
            }
            Self::Odd => {
                let level = level.clamp(1.0, most - 1.0);
                (level, ((level - 1.0) / 2.0).ceil() as usize * 2 + 1)
            }
        }
    }

    /// The places of the cuts of a side, from 0 to 1. The second half is the mirror of the first one, to the last bit.
    fn places(self, level: f32) -> Vec<f32> {
        let (level, parts) = self.rounded(level);
        // All parts have the same length, except for one at each end that grows with the level.
        let whole = 1.0 / level;
        let short = (1.0 - (parts as f32 - 2.0) * whole) / 2.0;
        let place = |i: usize| match i {
            0 => 0.0,
            _ if parts == 1 => 1.0,
            _ if self == Self::Equal => i as f32 / parts as f32,
            _ => short + (i - 1) as f32 * whole,
        };
        // Both a place and its mirror have to be exact numbers.
        const STEP: f32 = 1.0 / (1 << 20) as f32;
        let place = |i: usize| (place(i) / STEP).round() * STEP;
        let half = parts / 2;
        (0..=parts)
            .map(|i| match i {
                _ if 2 * i == parts => 0.5,
                _ if i <= half => place(i),
                _ => 1.0 - place(parts - i),
            })
            .collect()
    }
}

struct Cutter {
    places: Vec<[f32; 3]>,
    triangles: Vec<[u32; 3]>,
}

impl Cutter {
    fn add(&mut self, place: [f32; 3]) -> u32 {
        self.places.push(place);
        self.places.len() as u32 - 1
    }

    /// Fills the room between two sides that go the same way.
    fn join(&mut self, a: &[(f32, u32)], b: &[(f32, u32)]) {
        let (mut i, mut j) = (0, 0);
        while i + 1 < a.len() || j + 1 < b.len() {
            let on_a = j + 1 >= b.len() || (i + 1 < a.len() && a[i].0 + a[i + 1].0 <= b[j].0 + b[j + 1].0);
            if on_a {
                self.triangles.push([a[i].1, a[i + 1].1, b[j].1]);
                i += 1;
            } else {
                self.triangles.push([b[j].1, b[j + 1].1, a[i].1]);
                j += 1;
            }
        }
    }

    /// The three sides of a triangle in the middle of the patch. The sides start at the corners 1, 2 and 0, and lie across
    /// from 0, 1 and 2.
    fn ring(&mut self, places: &[f32]) -> [Side; 3] {
        let first = places[0];
        let count = places.len();
        if count == 1 {
            let middle = self.add([1.0 / 3.0; 3]);
            return [0; 3].map(|_| vec![(0.5, middle)]);
        }
        let away = first * 2.0 / 3.0;
        // Every vertex lies on a line from the side of the patch straight to the inside.
        let mut all = Vec::new();
        for side in 0..3 {
            for t in &places[..count - 1] {
                let mut place = [away; 3];
                place[(side + 1) % 3] = 1.0 - t - away / 2.0;
                place[(side + 2) % 3] = t - away / 2.0;
                all.push(self.add(place));
            }
        }
        let own = count - 1;
        [0, 1, 2].map(|side| (0..count).map(|i| (places[i], all[(side * own + i) % (3 * own)])).collect())
    }

    fn triangle(&mut self, spacing: Spacing, outer: [f32; 4], inner: f32) {
        let single = outer[..3].iter().chain([&inner]).all(|l| spacing.rounded(*l).1 == 1);
        // The corners belong to two sides.
        let corners = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]].map(|c| self.add(c));
        if single {
            self.triangles.push(corners);
            return;
        }
        let mut before = [0, 1, 2].map(|side| {
            let (from, to) = ((side + 1) % 3, (side + 2) % 3);
            let places = spacing.places(outer[side]);
            let last = places.len() - 1;
            let mut out = Side::new();
            for (i, t) in places.iter().enumerate() {
                let number = match i {
                    0 => corners[from],
                    _ if i == last => corners[to],
                    _ => {
                        let mut place = [0.0; 3];
                        (place[from], place[to]) = (1.0 - t, *t);
                        self.add(place)
                    }
                };
                out.push((*t, number));
            }
            out
        });
        let places = spacing.places(more_than_one(spacing, inner));
        let mut skip = 1;
        while places.len() > 2 * skip {
            let ring = self.ring(&places[skip..places.len() - skip]);
            before.iter().zip(&ring).for_each(|(a, b)| self.join(a, b));
            if ring[0].len() == 2 {
                self.triangles.push([ring[0][0].1, ring[1][0].1, ring[2][0].1]);
            }
            before = ring;
            skip += 1;
        }
    }

    fn square(&mut self, spacing: Spacing, outer: [f32; 4], inner: [f32; 2]) {
        let corners = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]].map(|[u, v]| self.add([u, v, 0.0]));
        if outer.iter().chain(&inner).all(|l| spacing.rounded(*l).1 == 1) {
            self.triangles
                .extend([[corners[0], corners[1], corners[3]], [corners[0], corners[3], corners[2]]]);
            return;
        }
        let [us, vs] = inner.map(|l| spacing.places(more_than_one(spacing, l)));
        let (columns, rows) = (us.len() - 2, vs.len() - 2);
        let mut grid = Vec::new();
        for v in &vs[1..=rows] {
            for u in &us[1..=columns] {
                grid.push(self.add([*u, *v, 0.0]));
            }
        }
        let at = |c: usize, r: usize| grid[r * columns + c];
        for r in 0..rows - 1 {
            for c in 0..columns - 1 {
                let (a, b, c, d) = (at(c, r), at(c + 1, r), at(c, r + 1), at(c + 1, r + 1));
                self.triangles.extend([[a, b, d], [a, d, c]]);
            }
        }
        // The sides with u = 0, v = 0, u = 1 and v = 1.
        for (side, level) in outer.into_iter().enumerate() {
            let places = spacing.places(level);
            let last = places.len() - 1;
            let (upright, far) = (side % 2 == 0, side >= 2);
            let end = |late: bool| {
                let (u, v) = if upright { (far, late) } else { (late, far) };
                corners[usize::from(u) + 2 * usize::from(v)]
            };
            let mut outside = Side::new();
            for (i, t) in places.iter().enumerate() {
                let edge = if far { 1.0 } else { 0.0 };
                let number = match i {
                    0 => end(false),
                    _ if i == last => end(true),
                    _ => self.add(if upright { [edge, *t, 0.0] } else { [*t, edge, 0.0] }),
                };
                outside.push((*t, number));
            }
            let inside: Side = if upright {
                let c = if far { columns - 1 } else { 0 };
                (0..rows).map(|r| (vs[r + 1], at(c, r))).collect()
            } else {
                let r = if far { rows - 1 } else { 0 };
                (0..columns).map(|c| (us[c + 1], at(c, r))).collect()
            };
            self.join(&outside, &inside);
        }
    }
}

/// A level for an inside that has to have one.
fn more_than_one(spacing: Spacing, level: f32) -> f32 {
    if spacing.rounded(level).1 == 1 { 1.0 + 1e-3 } else { level }
}

/// Twice the area of a triangle, positive when it goes around to the left.
fn turn(kind: Primitive, [a, b, c]: [[f32; 3]; 3]) -> f32 {
    let flat = |p: [f32; 3]| {
        // The corners of a triangle for a patch with three sides.
        if kind == Primitive::Triangles { [p[1] + p[2] * 0.5, p[2]] } else { [p[0], p[1]] }
    };
    let (a, b, c) = (flat(a), flat(b), flat(c));
    (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])
}

/// Cuts one patch. Nothing is left of a patch with an outer level that is not above zero.
pub fn cut(t: &Tessellation, outer: [f32; 4], inner: [f32; 2]) -> Cut {
    let kind = t.primitive.unwrap_or(Primitive::Triangles);
    let spacing = match t.spacing {
        Some(1) => Spacing::Even,
        Some(2) => Spacing::Odd,
        _ => Spacing::Equal,
    };
    let sides = match kind {
        Primitive::Triangles => 3,
        Primitive::Isolines => 2,
        _ => 4,
    };
    let corners = match kind {
        _ if t.point_mode => 1,
        Primitive::Isolines => 2,
        _ => 3,
    };
    // This is also false for what is no number.
    if !outer[..sides].iter().all(|l| *l > 0.0) {
        return Cut { corners, ..Cut::default() };
    }
    let mut cutter = Cutter { places: Vec::new(), triangles: Vec::new() };
    let mut order = Vec::new();
    match kind {
        Primitive::Isolines => {
            let (lines, places) = (Spacing::Equal.places(outer[0]), spacing.places(outer[1]));
            // There is no line at the upper end.
            for v in &lines[..lines.len() - 1] {
                let all: Vec<u32> = places.iter().map(|u| cutter.add([*u, *v, 0.0])).collect();
                order.extend(all.windows(2).flatten());
            }
        }
        Primitive::Triangles => cutter.triangle(spacing, outer, inner[0]),
        _ => cutter.square(spacing, outer, inner),
    }
    let clockwise = t.clockwise == Some(true);
    for [a, b, c] in &cutter.triangles {
        let around = turn(kind, [a, b, c].map(|i| cutter.places[*i as usize]));
        if around != 0.0 {
            order.extend(if (around < 0.0) == clockwise { [*a, *b, *c] } else { [*a, *c, *b] });
        }
    }
    if t.point_mode {
        order = (0..cutter.places.len() as u32).collect();
    }
    Cut { places: cutter.places, order, corners }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(kind: Primitive, spacing: u32) -> Tessellation {
        Tessellation { primitive: Some(kind), spacing: Some(spacing), ..Tessellation::default() }
    }

    /// The area of all triangles together, when none of them goes the wrong way.
    fn area(t: &Tessellation, c: &Cut) -> f32 {
        let kind = t.primitive.unwrap();
        let areas = c.order.as_chunks::<3>().0.iter().map(|o| turn(kind, o.map(|i| c.places[i as usize])));
        areas.inspect(|a| assert!(*a > 0.0)).sum()
    }

    #[test]
    fn patches_are_filled_without_gaps() {
        for spacing in 0..3 {
            for (outer, inner) in [
                ([1.0; 4], [1.0; 2]),
                ([3.0, 1.0, 4.5, 2.0], [1.0, 1.0]),
                ([1.0; 4], [2.0, 5.0]),
                ([7.3, 2.0, 9.0, 64.0], [5.5, 3.2]),
            ] {
                for kind in [Primitive::Triangles, Primitive::Quads] {
                    let t = all(kind, spacing);
                    let c = cut(&t, outer, inner);
                    let whole = if kind == Primitive::Triangles { 1.0 } else { 2.0 };
                    let own = area(&t, &c);
                    assert!((own - whole).abs() < 1e-3, "{kind:?} {spacing} {outer:?} {inner:?}: {own}");
                    if kind == Primitive::Triangles {
                        assert!(c.places.iter().all(|p| (p.iter().sum::<f32>() - 1.0).abs() < 1e-5));
                    }
                }
            }
        }
    }

    #[test]
    fn the_smallest_patches() {
        assert_eq!(cut(&all(Primitive::Triangles, 0), [1.0; 4], [1.0; 2]).order.len(), 3);
        assert_eq!(cut(&all(Primitive::Quads, 0), [1.0; 4], [1.0; 2]).order.len(), 6);
        assert!(cut(&all(Primitive::Quads, 0), [1.0, 0.0, 1.0, 1.0], [1.0; 2]).order.is_empty());
        assert!(cut(&all(Primitive::Triangles, 0), [f32::NAN; 4], [1.0; 2]).places.is_empty());
        let lines = cut(&all(Primitive::Isolines, 0), [2.0, 3.0, 0.0, 0.0], [0.0; 2]);
        assert_eq!((lines.corners, lines.order.len(), lines.places.len()), (2, 12, 8));
        let points = Tessellation { point_mode: true, ..all(Primitive::Quads, 0) };
        let points = cut(&points, [2.0; 4], [2.0; 2]);
        assert_eq!((points.corners, points.order.len()), (1, 9));
    }

    #[test]
    fn sides_are_mirrors() {
        for spacing in [Spacing::Equal, Spacing::Even, Spacing::Odd] {
            for level in [1.0, 1.7, 2.0, 5.3, 8.0, 63.5, 100.0] {
                let places = spacing.places(level);
                assert!(places.windows(2).all(|p| p[0] < p[1]), "{spacing:?} {level}: {places:?}");
                let count = places.len();
                assert!((0..count / 2).all(|i| places[count - 1 - i] == 1.0 - places[i]));
            }
        }
        assert_eq!(Spacing::Odd.places(3.0).len(), 4);
        assert_eq!(Spacing::Even.places(2.5).len(), 5);
    }
}
