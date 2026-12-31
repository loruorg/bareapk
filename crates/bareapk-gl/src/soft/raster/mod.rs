//! Turns triangles, lines and points into groups of four pixels.
//!
//! Pixels are counted from the lowest row up. Edges are whole numbers with 8 bits behind the point, so two triangles with a
//! common edge never draw a pixel twice and never leave one out.

mod clip;
pub mod pixel;
mod shape;

pub use clip::{Corner, clip, is_inside, is_outside};
pub use shape::{Edge, Plane, Shape, line, point, triangle};

use super::shader::code::{Lanes, TRUE};
use crate::device::Rect;

/// Steps between two pixels.
pub const STEPS: i64 = 256;
/// Pixels along one side of a block that is tested as a whole.
const BLOCK: i32 = 8;

/// The places of the samples in a pixel, in steps.
pub const ONE_SAMPLE: [(i64, i64); 1] = [(128, 128)];
pub const FOUR_SAMPLES: [(i64, i64); 4] = [(96, 32), (224, 96), (32, 160), (160, 224)];

/// Which of the four pixels each sample covers.
pub type Coverage = [Lanes; 4];

pub fn is_empty(coverage: &Coverage) -> bool {
    coverage.iter().flatten().all(|v| *v == 0)
}

/// Calls a function for each group of four pixels that a shape covers inside of an area. The place is that of the pixel at the
/// lower left, and is always even.
#[inline(always)]
pub fn cover(shape: &Shape, area: &Rect, samples: &[(i64, i64)], mut draw: impl FnMut(i32, i32, &Coverage)) {
    let area = area.intersect(&shape.bounds);
    if area.is_empty() {
        return;
    }
    let (right, top) = (area.x + area.width, area.y + area.height);
    let floor = |v: i32| v & !(BLOCK - 1);
    let edges = &shape.edges;
    // The lowest and the highest place of a sample.
    let low = samples.iter().fold((STEPS, STEPS), |l, s| (l.0.min(s.0), l.1.min(s.1)));
    let high = samples.iter().fold((0, 0), |h, s| (h.0.max(s.0), h.1.max(s.1)));
    let far = i64::from(BLOCK - 1) * STEPS;
    for by in (floor(area.y)..top).step_by(BLOCK as usize) {
        for bx in (floor(area.x)..right).step_by(BLOCK as usize) {
            let (x, y) = (i64::from(bx) * STEPS, i64::from(by) * STEPS);
            let (mut outside, mut inside) = (false, true);
            for e in edges {
                let end = |c: i64, least: i64, most: i64| {
                    if c > 0 { (c * least, c * most) } else { (c * most, c * least) }
                };
                let (ax, bx) = end(e.a, low.0, high.0 + far);
                let (ay, by) = end(e.b, low.1, high.1 + far);
                let start = e.at(x, y);
                outside |= start + bx + by < 0;
                inside &= start + ax + ay >= 0;
            }
            if outside {
                continue;
            }
            let whole = inside && bx >= area.x && by >= area.y && bx + BLOCK <= right && by + BLOCK <= top;
            if whole {
                for qy in (by..by + BLOCK).step_by(2) {
                    for qx in (bx..bx + BLOCK).step_by(2) {
                        draw(qx, qy, &[[TRUE; 4]; 4]);
                    }
                }
                continue;
            }
            // Small shapes fill only a part of a block.
            let (from, to) =
                ((bx.max(area.x) & !1, by.max(area.y) & !1), (right.min(bx + BLOCK), top.min(by + BLOCK)));
            for qy in (from.1..to.1).step_by(2) {
                for qx in (from.0..to.0).step_by(2) {
                    let there: [bool; 4] = std::array::from_fn(|i| {
                        let (px, py) = (qx + (i as i32 & 1), qy + (i as i32 >> 1));
                        px >= area.x && py >= area.y && px < right && py < top
                    });
                    let mut coverage = [[0; 4]; 4];
                    let mut any = 0;
                    for (c, (sx, sy)) in coverage.iter_mut().zip(samples) {
                        let (x, y) = (i64::from(qx) * STEPS + sx, i64::from(qy) * STEPS + sy);
                        // The lowest number of all edges decides, so its sign is enough.
                        let mut sign = [0i64; 4];
                        for e in edges {
                            let (start, right, up) = (e.at(x, y), e.a * STEPS, e.b * STEPS);
                            let four = [start, start + right, start + up, start + right + up];
                            sign.iter_mut().zip(four).for_each(|(s, v)| *s |= v);
                        }
                        *c = std::array::from_fn(|i| if there[i] && sign[i] >= 0 { TRUE } else { 0 });
                        any |= c.iter().fold(0, |all, v| all | v);
                    }
                    if any != 0 {
                        draw(qx, qy, &coverage);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect::new(0, 0, 32, 32);

    fn count(corners: &[[f32; 2]], seen: &mut [u8; 1024]) {
        let made = |c: &[f32; 2]| [c[0], c[1], 0.0, 1.0];
        let mut planes = Vec::new();
        for c in corners.chunks(3) {
            let shape = triangle([made(&c[0]), made(&c[1]), made(&c[2])], [&[], &[], &[]], &[], &mut planes);
            let Some(shape) = shape else { continue };
            cover(&shape, &SCREEN, &ONE_SAMPLE, |x, y, c| {
                assert!(x % 2 == 0 && y % 2 == 0);
                for i in (0..4).filter(|i| c[0][*i] == TRUE) {
                    seen[((y + i as i32 / 2) * 32 + x + i as i32 % 2) as usize] += 1;
                }
            });
        }
    }

    #[test]
    fn common_edges_are_drawn_once() {
        let corner = |i: usize| {
            let angle = i as f32 * std::f32::consts::TAU / 7.0;
            [15.3 + 90.0 * angle.cos(), 14.7 + 90.0 * angle.sin()]
        };
        let fan: Vec<_> = (0..7).flat_map(|i| [[15.3, 14.7], corner(i), corner(i + 1)]).collect();
        let mut seen = [0; 1024];
        count(&fan, &mut seen);
        assert!(seen.iter().all(|s| *s == 1), "{seen:?}");
        // Both ways around, and corners in the middle of pixels.
        let square = [[0.5, 0.5], [0.5, 8.5], [8.5, 0.5], [8.5, 0.5], [0.5, 8.5], [8.5, 8.5]];
        let mut seen = [0; 1024];
        count(&square, &mut seen);
        assert_eq!(seen.iter().map(|s| u32::from(*s)).sum::<u32>(), 64);
        assert!(seen.iter().all(|s| *s < 2));
    }

    #[test]
    fn four_samples_soften_an_edge() {
        let mut planes = Vec::new();
        let corners = [[0.0, 0.0, 0.0, 1.0], [32.0, 0.0, 0.0, 1.0], [0.0, 32.0, 0.0, 1.0]];
        let shape = triangle(corners, [&[], &[], &[]], &[], &mut planes).unwrap();
        let mut partial = 0;
        cover(&shape, &SCREEN, &FOUR_SAMPLES, |_, _, c| {
            partial +=
                (0..4).filter(|i| c.iter().any(|s| s[*i] == 0) && c.iter().any(|s| s[*i] != 0)).count();
        });
        assert_eq!(partial, 32);
    }
}
