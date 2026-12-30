//! Cuts triangles and lines at the borders of what can be seen.

/// A corner: its place, and the numbers that go to the pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Corner {
    pub place: [f32; 4],
    pub numbers: Vec<f32>,
}

/// The corners of a shape, in their order.
pub type Corners = Vec<Corner>;

/// The distance to a border, which is negative outside.
fn distance(place: &[f32; 4], border: usize, guard: f32) -> f32 {
    let [x, y, z, w] = *place;
    match border {
        0 => z + w,
        1 => w - z,
        // Behind this lies the eye.
        2 => w - 1e-6,
        3 => guard * w + x,
        4 => guard * w - x,
        5 => guard * w + y,
        _ => guard * w - y,
    }
}

const BORDERS: usize = 7;

/// Whether nothing has to be cut.
pub fn is_inside(place: &[f32; 4], guard: f32) -> bool {
    (0..BORDERS).all(|b| distance(place, b, guard) >= 0.0)
}

/// Whether all corners lie behind one border, or one of them has no place.
pub fn is_outside(places: &[[f32; 4]], guard: f32) -> bool {
    (0..BORDERS).any(|b| places.iter().all(|p| distance(p, b, guard) < 0.0))
        || places.iter().flatten().any(|v| !v.is_finite())
}

/// Cuts a triangle, or a line with two corners. The numbers are mixed as straight lines through space do it.
pub fn clip(mut corners: Corners, guard: f32) -> Corners {
    let is_line = corners.len() == 2;
    for border in 0..BORDERS {
        if corners.is_empty() {
            return corners;
        }
        let from = std::mem::take(&mut corners);
        let count = from.len();
        let steps = if is_line { 1 } else { count };
        if is_line && distance(&from[0].place, border, guard) >= 0.0 {
            corners.push(from[0].clone());
        }
        for i in 0..steps {
            let (a, b) = (&from[i], &from[(i + 1) % count]);
            let (da, db) = (distance(&a.place, border, guard), distance(&b.place, border, guard));
            if (da < 0.0) != (db < 0.0) {
                let t = da / (da - db);
                let mix = |a: f32, b: f32| a + (b - a) * t;
                corners.push(Corner {
                    place: std::array::from_fn(|c| mix(a.place[c], b.place[c])),
                    numbers: a.numbers.iter().zip(&b.numbers).map(|(a, b)| mix(*a, *b)).collect(),
                });
            }
            if db >= 0.0 {
                corners.push(b.clone());
            }
        }
    }
    corners
}

#[cfg(test)]
mod tests {
    use super::*;

    fn corner(x: f32, y: f32, z: f32, n: f32) -> Corner {
        Corner { place: [x, y, z, 1.0], numbers: vec![n] }
    }

    #[test]
    fn a_corner_in_front_of_the_eye_is_cut() {
        let whole =
            vec![corner(-0.5, 0.0, 0.0, 0.0), corner(0.5, 0.0, 0.0, 0.0), corner(0.0, 0.5, -2.0, 4.0)];
        assert!(!is_inside(&whole[2].place, 4.0) && is_inside(&whole[0].place, 4.0));
        let cut = clip(whole, 4.0);
        assert_eq!(cut.len(), 4);
        let new: Vec<_> = cut.iter().filter(|c| c.numbers[0] != 0.0).collect();
        assert!(new.len() == 2 && new.iter().all(|c| c.numbers[0] == 2.0 && c.place[2] == -1.0));
    }

    #[test]
    fn lines_keep_two_ends() {
        let cut = clip(vec![corner(0.0, 0.0, 0.0, 0.0), corner(0.0, 0.0, 3.0, 3.0)], 4.0);
        assert_eq!(cut, [corner(0.0, 0.0, 0.0, 0.0), corner(0.0, 0.0, 1.0, 1.0)]);
        assert!(clip(vec![corner(0.0, 0.0, 2.0, 0.0), corner(0.0, 0.0, 3.0, 3.0)], 4.0).is_empty());
        assert!(is_outside(&[[0.0, 0.0, 2.0, 1.0], [0.0, 0.0, 3.0, 1.0]], 4.0));
        assert!(is_outside(&[[f32::NAN, 0.0, 0.0, 1.0]], 4.0));
    }
}
