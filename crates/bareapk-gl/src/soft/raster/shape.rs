//! Shapes with straight edges, and planes for the numbers of their pixels.

use super::STEPS;
use crate::device::Rect;

/// Whole numbers that are not negative on the inside: `a * x + b * y + c`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Edge {
    pub a: i64,
    pub b: i64,
    pub c: i64,
}

impl Edge {
    pub fn at(&self, x: i64, y: i64) -> i64 {
        self.a * x + self.b * y + self.c
    }

    /// The edge from one corner to another, with the inside on its left.
    fn between(from: [i64; 2], to: [i64; 2]) -> Self {
        let (a, b) = (from[1] - to[1], to[0] - from[0]);
        // A pixel right on an edge belongs to one of the two triangles there: the one that has it at its left or its top.
        let is_own = a > 0 || (a == 0 && b < 0);
        Self { a, b, c: -(a * from[0] + b * from[1]) - i64::from(!is_own) }
    }
}

/// A number at the origin of a shape, and what it gains for each pixel to the right and up.
pub type Plane = [f32; 3];

/// A shape on the screen.
#[derive(Clone, Debug)]
pub struct Shape {
    /// A triangle has a last one that everything is inside of.
    pub edges: [Edge; 4],
    pub bounds: Rect,
    /// The pixel that all planes count from.
    pub origin: (i32, i32),
    pub z: Plane,
    /// One divided by the distance.
    pub w: Plane,
    /// The place of the first of its planes for the numbers of the shader. Smooth ones are divided by the distance.
    pub planes: usize,
    pub front: bool,
    /// For points: the plane of the place inside of them.
    pub sprite: Option<[Plane; 2]>,
    pub primitive: u32,
}

/// The place in steps.
fn steps(v: f32) -> i64 {
    (v * STEPS as f32).round_ties_even() as i64
}

/// The pixels whose middle can lie between two places in steps.
fn pixels(least: i64, most: i64) -> (i32, i32) {
    (least.div_euclid(STEPS) as i32, most.div_euclid(STEPS) as i32 + 1)
}

fn bounds(points: &[[i64; 2]]) -> Rect {
    let range = |c: usize| {
        let all = points.iter().map(|p| p[c]);
        pixels(all.clone().min().unwrap_or(0), all.max().unwrap_or(0))
    };
    let ((x, right), (y, top)) = (range(0), range(1));
    Rect::new(x, y, right - x, top - y)
}

/// Makes a triangle. Each corner has its place on the screen, its depth, and one divided by its distance. `flat` says which
/// numbers all pixels take from the last corner. None when no pixel can lie in it.
pub fn triangle(
    corners: [[f32; 4]; 3],
    numbers: [&[f32]; 3],
    flat: &[bool],
    planes: &mut Vec<Plane>,
) -> Option<Shape> {
    let points = corners.map(|c| [steps(c[0]), steps(c[1])]);
    let [p, q, r] = points;
    let area = (q[0] - p[0]) * (r[1] - p[1]) - (r[0] - p[0]) * (q[1] - p[1]);
    if area == 0 {
        return None;
    }
    // The inside is always on the left of the edges.
    let edges = if area > 0 {
        [Edge::between(p, q), Edge::between(q, r), Edge::between(r, p), Edge::default()]
    } else {
        [Edge::between(q, p), Edge::between(r, q), Edge::between(p, r), Edge::default()]
    };
    let bounds = bounds(&points);
    let origin = (bounds.x, bounds.y);
    // How much of the second and of the third corner is in a pixel.
    let scale = 1.0 / area as f64;
    let part = |from: [i64; 2], to: [i64; 2]| -> [f64; 3] {
        let (a, b) = (from[1] - to[1], to[0] - from[0]);
        let middle = [i64::from(origin.0) * STEPS + STEPS / 2, i64::from(origin.1) * STEPS + STEPS / 2];
        let start = a * (middle[0] - from[0]) + b * (middle[1] - from[1]);
        [start as f64 * scale, (a * STEPS) as f64 * scale, (b * STEPS) as f64 * scale]
    };
    let (second, third) = (part(r, p), part(p, q));
    let plane = |v: [f32; 3]| -> Plane {
        let [v0, v1, v2] = v.map(f64::from);
        let (d1, d2) = (v1 - v0, v2 - v0);
        [
            (v0 + second[0] * d1 + third[0] * d2) as f32,
            (second[1] * d1 + third[1] * d2) as f32,
            (second[2] * d1 + third[2] * d2) as f32,
        ]
    };
    let first = planes.len();
    for (i, is_flat) in flat.iter().enumerate() {
        planes.push(if *is_flat {
            [numbers[2][i], 0.0, 0.0]
        } else {
            plane([0, 1, 2].map(|c| numbers[c][i] * corners[c][3]))
        });
    }
    Some(Shape {
        edges,
        bounds,
        origin,
        z: plane(corners.map(|c| c[2])),
        w: plane(corners.map(|c| c[3])),
        planes: first,
        front: area > 0,
        sprite: None,
        primitive: 0,
    })
}

/// Makes a line. It covers one pixel for each step along its longer side, or `width` pixels.
pub fn line(
    corners: [[f32; 4]; 2],
    numbers: [&[f32]; 2],
    flat: &[bool],
    width: f32,
    planes: &mut Vec<Plane>,
) -> Option<Shape> {
    let [a, b] = corners;
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let along = usize::from(dx.abs() < dy.abs());
    let length = if along == 0 { dx } else { dy };
    if length == 0.0 {
        return None;
    }
    // A shape with four corners, whose short sides go straight up or to the side.
    let half = width.max(1.0).round() / 2.0;
    let moved = |c: &[f32; 4], by: f32| {
        let mut p = [c[0], c[1]];
        p[1 - along] += by;
        p.map(steps)
    };
    let (mut points, forward) =
        ([moved(&a, -half), moved(&b, -half), moved(&b, half), moved(&a, half)], length > 0.0);
    if forward == (along == 1) {
        points.reverse();
    }
    let edges = [0, 1, 2, 3].map(|i| Edge::between(points[i], points[(i + 1) % 4]));
    let bounds = bounds(&points);
    let origin = (bounds.x, bounds.y);
    let start = [origin.0 as f32, origin.1 as f32][along] + 0.5;
    let plane = |v0: f32, v1: f32| -> Plane {
        let step = (v1 - v0) / length;
        let mut p = [v0 + (start - a[along]) * step, 0.0, 0.0];
        p[1 + along] = step;
        p
    };
    let first = planes.len();
    for (i, is_flat) in flat.iter().enumerate() {
        planes.push(if *is_flat {
            [numbers[1][i], 0.0, 0.0]
        } else {
            plane(numbers[0][i] * a[3], numbers[1][i] * b[3])
        });
    }
    Some(Shape {
        edges,
        bounds,
        origin,
        z: plane(a[2], b[2]),
        w: plane(a[3], b[3]),
        planes: first,
        front: true,
        sprite: None,
        primitive: 0,
    })
}

/// Makes a point: a square around its place.
pub fn point(corner: [f32; 4], numbers: &[f32], flat: &[bool], size: f32, planes: &mut Vec<Plane>) -> Shape {
    let size = size.max(1.0);
    let (left, low) = (corner[0] - size / 2.0, corner[1] - size / 2.0);
    let (x0, y0, x1, y1) = (steps(left), steps(low), steps(left + size), steps(low + size));
    let points = [[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
    let bounds = bounds(&points);
    let first = planes.len();
    let same = |v: f32| -> Plane { [v, 0.0, 0.0] };
    let smooth = |n: &f32, flat: &bool| same(if *flat { *n } else { n * corner[3] });
    planes.extend(numbers.iter().zip(flat).map(|(n, flat)| smooth(n, flat)));
    let (sx, sy) = (bounds.x as f32 + 0.5 - left, bounds.y as f32 + 0.5 - low);
    Shape {
        edges: [0, 1, 2, 3].map(|i| Edge::between(points[i], points[(i + 1) % 4])),
        bounds,
        origin: (bounds.x, bounds.y),
        z: same(corner[2]),
        w: same(corner[3]),
        planes: first,
        front: true,
        // The place in a point is counted from its upper left corner.
        sprite: Some([[sx / size, 1.0 / size, 0.0], [1.0 - sy / size, 0.0, -1.0 / size]]),
        primitive: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ONE_SAMPLE, cover};
    use super::*;
    use crate::soft::shader::code::TRUE;

    fn pixels_of(shape: &Shape) -> Vec<(i32, i32)> {
        let mut out = Vec::new();
        cover(shape, &Rect::new(0, 0, 64, 64), &ONE_SAMPLE, |x, y, c| {
            out.extend((0..4).filter(|i| c[0][*i] == TRUE).map(|i| (x + i as i32 % 2, y + i as i32 / 2)));
        });
        out.sort_unstable();
        out
    }

    fn at(plane: &Plane, shape: &Shape, x: i32, y: i32) -> f32 {
        plane[0] + plane[1] * (x - shape.origin.0) as f32 + plane[2] * (y - shape.origin.1) as f32
    }

    #[test]
    fn numbers_are_right_in_the_middle_of_pixels() {
        let mut planes = Vec::new();
        let corners = [[2.0, 2.0, 0.0, 1.0], [10.0, 2.0, 1.0, 1.0], [2.0, 10.0, 0.0, 1.0]];
        let numbers: [&[f32]; 3] = [&[0.0, 5.0], &[8.0, 6.0], &[0.0, 7.0]];
        for order in [[0, 1, 2], [2, 1, 0]] {
            planes.clear();
            let shape =
                triangle(order.map(|i| corners[i]), order.map(|i| numbers[i]), &[false, true], &mut planes);
            let shape = shape.unwrap();
            assert_eq!(shape.front, order[0] == 0);
            assert!((at(&planes[0], &shape, 4, 3) - 2.5).abs() < 1e-5);
            assert!((at(&shape.z, &shape, 9, 2) - 7.5 / 8.0).abs() < 1e-5);
            assert_eq!(planes[1][0], if order[0] == 0 { 7.0 } else { 5.0 });
        }
    }

    #[test]
    fn lines_have_one_pixel_for_each_step() {
        let mut planes = Vec::new();
        let ends = [[1.5, 1.5, 0.0, 1.0], [7.5, 4.5, 0.0, 1.0]];
        for ends in [ends, [ends[1], ends[0]]] {
            planes.clear();
            let shape = line(ends, [&[0.0], &[6.0]], &[false], 1.0, &mut planes).unwrap();
            let seen = pixels_of(&shape);
            let columns: Vec<_> = seen.iter().map(|p| p.0).collect();
            assert!(columns == [1, 2, 3, 4, 5, 6] || columns == [2, 3, 4, 5, 6, 7], "{seen:?}");
            assert!((at(&planes[0], &shape, 4, 0) - 3.0).abs() < 1e-5);
        }
        let straight = line([[3.5, 1.0, 0.0, 1.0], [3.5, 5.0, 0.0, 1.0]], [&[], &[]], &[], 3.0, &mut planes);
        assert_eq!(pixels_of(&straight.unwrap()).len(), 12);
    }

    #[test]
    fn points_are_squares() {
        let mut planes = Vec::new();
        let shape = point([5.0, 5.0, 0.0, 1.0], &[2.0], &[false], 4.0, &mut planes);
        let seen = pixels_of(&shape);
        assert_eq!((seen.len(), seen[0], seen[15]), (16, (3, 3), (6, 6)));
        let [s, t] = shape.sprite.unwrap();
        assert_eq!((at(&s, &shape, 3, 6), at(&t, &shape, 3, 6), at(&t, &shape, 3, 3)), (0.125, 0.125, 0.875));
        assert_eq!(pixels_of(&point([9.5, 9.5, 0.0, 1.0], &[], &[], 1.0, &mut planes)), [(9, 9)]);
    }
}
