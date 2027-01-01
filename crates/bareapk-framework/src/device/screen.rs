//! What a phone says about its screen beside its size and density: real dots per inch, rates, the hole for the camera, bars,
//! corners and colours.

use super::Frame;

/// Lengths are pixels of the phone while it is held upright. What is absent is as on a screen without a phone around it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Screen {
    /// Real dots per inch, across and down.
    pub dots: Option<(f32, f32)>,
    /// The rate of the screen while no app wants another one. Without it, the computer decides.
    pub rate: Option<f32>,
    /// All rates that the screen can have. Empty for the one that it has.
    pub rates: Vec<f32>,
    /// The rectangle around the camera.
    pub hole: Option<Frame>,
    pub status_bar: Option<i32>,
    pub navigation_bar: Option<i32>,
    /// The same for all four.
    pub corner_radius: i32,
    /// `Display.HdrCapabilities.HDR_TYPE_*`.
    pub hdr: Vec<i32>,
    pub is_wide_color: bool,
}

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

impl Screen {
    /// Whether anything is said about the screen.
    pub fn is_given(&self) -> bool {
        *self != Self::default()
    }

    /// The rates of the screen, with the one that it has now if no others are known.
    pub fn all_rates(&self, now: f32) -> Vec<f32> {
        if self.rates.is_empty() { vec![now] } else { self.rates.clone() }
    }

    /// The rate that a window gets which asks for a mode by its number, or for a rate. Neither is 0.
    pub fn wanted_rate(&self, mode: i32, rate: f32) -> Option<f32> {
        /// Two numbers of a rate, such as 59.94 and 60.
        const NEAR: f32 = 1.0;
        let by_number = usize::try_from(mode).ok().and_then(|m| self.rates.get(m.checked_sub(1)?));
        let near = || self.rates.get(self.place_of_rate(rate)).filter(|r| (**r - rate).abs() < NEAR);
        by_number.or_else(near).copied()
    }

    /// The number of a rate in that list, counted from 0. Small errors of the numbers do not count.
    pub fn place_of_rate(&self, rate: f32) -> usize {
        let far = |at: &usize| (self.rates[*at] - rate).abs();
        (0..self.rates.len()).min_by(|a, b| far(a).total_cmp(&far(b))).unwrap_or(0)
    }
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
        let screen = Screen { rates: vec![60.0, 90.0, 120.0], ..Screen::default() };
        assert_eq!([60.0, 90.0, 119.88].map(|r| screen.place_of_rate(r)), [0, 1, 2]);
        assert_eq!((screen.wanted_rate(3, 0.0), screen.wanted_rate(4, 0.0)), (Some(120.0), None));
        assert_eq!((screen.wanted_rate(0, 59.94), screen.wanted_rate(0, 75.0)), (Some(60.0), None));
        let none = Screen::default();
        assert_eq!((none.place_of_rate(60.0), none.all_rates(75.0)), (0, vec![75.0]));
        assert!(!none.is_given() && screen.is_given());
    }
}
