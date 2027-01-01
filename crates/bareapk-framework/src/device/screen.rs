//! What follows from what a phone says about its screen: the sides that the hole for the camera takes, and the rates.

use bareapk_control::phone::Screen;

use super::Frame;

/// Left, top, right and bottom: what a window leaves free on each side.
pub(crate) type Insets = [i32; 4];

/// The side of the screen that the hole belongs to. Nothing is shown beside the hole there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    Left,
    Top,
    Right,
    Bottom,
}

/// The side of a hole on a screen of this size. Cameras are above or below, also in a corner, unless they are far from both.
pub(crate) fn side_of((left, top, right, bottom): Frame, (width, height): (i32, i32)) -> Side {
    let (x, y) = ((left + right) / 2, (top + bottom) / 2);
    if y < height / 4 {
        Side::Top
    } else if y >= height - height / 4 {
        Side::Bottom
    } else if x < width / 2 {
        Side::Left
    } else {
        Side::Right
    }
}

/// How much the hole takes on its side of a screen of this size, both for the phone held upright.
pub(crate) fn insets_of(hole: Frame, size: (i32, i32)) -> Insets {
    let (left, top, right, bottom) = hole;
    match side_of(hole, size) {
        Side::Left => [right, 0, 0, 0],
        Side::Top => [0, bottom, 0, 0],
        Side::Right => [0, 0, size.0 - left, 0],
        Side::Bottom => [0, 0, 0, size.1 - top],
    }
}

/// The same on a screen with one of `Surface.ROTATION_*`.
pub(crate) fn turned([left, top, right, bottom]: Insets, rotation: i32) -> Insets {
    match rotation {
        1 => [top, right, bottom, left],
        2 => [right, bottom, left, top],
        3 => [bottom, left, top, right],
        _ => [left, top, right, bottom],
    }
}

/// The rates of a screen, with the one that it has now if no others are known.
pub(crate) fn rates(screen: &Screen, now: f32) -> Vec<f32> {
    match &screen.refresh_rates {
        Some(all) if !all.is_empty() => all.iter().map(|rate| *rate as f32).collect(),
        _ => vec![now],
    }
}

/// The place of a rate in that list. Small errors of the numbers do not count.
pub(crate) fn place_of(rate: f32, rates: &[f32]) -> usize {
    let far = |at: &usize| (rates[*at] - rate).abs();
    (0..rates.len()).min_by(|a, b| far(a).total_cmp(&far(b))).unwrap_or(0)
}

/// The rate for a window that asks for a mode by its number, which counts from 1, or for a rate. Neither is 0.
pub(crate) fn wanted(rates: &[f32], mode: i32, rate: f32) -> Option<f32> {
    /// Two numbers of a rate, such as 59.94 and 60.
    const NEAR: f32 = 1.0;
    let by_number = usize::try_from(mode).ok().and_then(|m| rates.get(m.checked_sub(1)?));
    let near = || rates.get(place_of(rate, rates)).filter(|r| (**r - rate).abs() < NEAR);
    by_number.or_else(near).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHONE: (i32, i32) = (1080, 2400);

    #[test]
    fn a_hole_belongs_to_a_side() {
        // In the middle, and in both corners.
        for (left, right) in [(489, 591), (40, 140), (940, 1040)] {
            assert_eq!(insets_of((left, 30, right, 132), PHONE), [0, 132, 0, 0]);
        }
        assert_eq!(insets_of((500, 2300, 580, 2400), PHONE), [0, 0, 0, 100]);
        assert_eq!(insets_of((0, 1100, 90, 1200), PHONE), [90, 0, 0, 0]);
        assert_eq!(insets_of((1000, 1100, 1080, 1200), PHONE), [0, 0, 80, 0]);
    }

    #[test]
    fn a_turned_phone_has_the_hole_at_another_side() {
        let above = [0, 132, 0, 0];
        assert_eq!(turned(above, 0), above);
        assert_eq!(turned(above, 1), [132, 0, 0, 0]);
        assert_eq!(turned(above, 2), [0, 0, 0, 132]);
        assert_eq!(turned(above, 3), [0, 0, 132, 0]);
        // Four quarters are the beginning.
        let any = [1, 2, 3, 4];
        assert_eq!((0..4).fold(any, |insets, _| turned(insets, 1)), any);
        assert_eq!((turned(turned(any, 1), 1), turned(turned(any, 1), 2)), (turned(any, 2), turned(any, 3)));
    }

    #[test]
    fn rates_have_places() {
        let screen = Screen { refresh_rates: Some(vec![60.0, 90.0, 120.0]), ..Screen::default() };
        let all = rates(&screen, 90.0);
        assert_eq!([60.0, 90.0, 119.88].map(|r| place_of(r, &all)), [0, 1, 2]);
        assert_eq!((wanted(&all, 3, 0.0), wanted(&all, 4, 0.0)), (Some(120.0), None));
        assert_eq!((wanted(&all, 0, 59.94), wanted(&all, 0, 75.0)), (Some(60.0), None));
        assert_eq!(rates(&Screen::default(), 75.0), [75.0]);
    }
}
