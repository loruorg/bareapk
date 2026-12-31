//! Mouse, trackpad and touch screen of the host as fingers, wheel and hover of the app.

use bareapk_control::{PointerAction, Request};

use super::view::View;

/// The finger that the mouse button puts down. Fingers of a touch screen come after it.
const MOUSE: u32 = 0;
const FIRST_TOUCH: u32 = 1;
/// The two fingers of a pinch.
const PINCH: [u32; 2] = [20, 21];
/// Android moves by this many units for one step of the wheel.
const UNITS_PER_STEP: f64 = 64.0;
/// Distance of the fingers of a pinch from its middle, in units. The platform wants 170 between both fingers at least.
const SPREAD: f64 = 110.0;
/// The factors after which the fingers start again at the first distance.
const SPREAD_LIMITS: std::ops::RangeInclusive<f64> = 0.8..=2.5;

#[derive(Default)]
pub struct Pointers {
    /// Last place of the mouse, in pixels of the window.
    at: (f64, f64),
    pressed: bool,
    hovers: bool,
    /// Numbers of the host for each finger on the touch screen.
    touches: Vec<Option<u64>>,
    pinch: Option<Pinch>,
    /// What is left of a pixel after the last scroll.
    rest: (f64, f64),
}

struct Pinch {
    middle: (f32, f32),
    factor: f64,
}

fn finger(action: PointerAction, id: u32, (x, y): (f32, f32), pressure: f32) -> Request {
    Request::Pointer { action, id, x, y, pressure }
}

impl Pointers {
    pub fn moved(&mut self, view: &View, x: f64, y: f64, give: &mut impl FnMut(Request)) {
        self.at = (x, y);
        if self.pressed {
            give(finger(PointerAction::Move, MOUSE, view.on_screen(x, y), 1.0));
        } else if view.shows(x, y) {
            self.hovers = true;
            give(Request::Hover { at: Some(view.on_screen(x, y)) });
        } else {
            self.left(give);
        }
    }

    /// The mouse is no longer above the window.
    pub fn left(&mut self, give: &mut impl FnMut(Request)) {
        if std::mem::take(&mut self.hovers) {
            give(Request::Hover { at: None });
        }
    }

    pub fn button(&mut self, view: &View, down: bool, give: &mut impl FnMut(Request)) {
        let (x, y) = self.at;
        if down && !self.pressed && view.shows(x, y) {
            self.left(give);
            self.pressed = true;
            give(finger(PointerAction::Down, MOUSE, view.on_screen(x, y), 1.0));
        } else if !down && std::mem::take(&mut self.pressed) {
            give(finger(PointerAction::Up, MOUSE, view.on_screen(x, y), 1.0));
        }
    }

    /// The window gets no input any more, so nothing touches the screen.
    pub fn cancel(&mut self, give: &mut impl FnMut(Request)) {
        self.left(give);
        let touches = self.touches.iter().any(Option::is_some);
        if std::mem::take(&mut self.pressed) || touches || self.pinch.take().is_some() {
            give(finger(PointerAction::Cancel, MOUSE, (0.0, 0.0), 0.0));
        }
        self.touches.clear();
    }

    /// Steps of a wheel. The host counts them positive when the content goes right and down.
    pub fn wheel(&mut self, view: &View, steps: (f64, f64), give: &mut impl FnMut(Request)) {
        let (x, y) = self.at;
        if view.shows(x, y) {
            let (x, y) = view.on_screen(x, y);
            give(Request::Scroll { x, y, dx: -steps.0 as f32, dy: steps.1 as f32 });
        }
    }

    /// Movement of a trackpad in pixels of the window. The content follows it exactly, so only whole pixels of the app
    /// count now and the rest waits.
    pub fn glide(&mut self, view: &View, density: u32, by: (f64, f64), give: &mut impl FnMut(Request)) {
        let ratio = view.ratio();
        self.rest = (self.rest.0 + by.0 * ratio, self.rest.1 + by.1 * ratio);
        let whole = (self.rest.0.trunc(), self.rest.1.trunc());
        if whole == (0.0, 0.0) {
            return;
        }
        self.rest = (self.rest.0 - whole.0, self.rest.1 - whole.1);
        // The app multiplies and drops the fraction, so a little more keeps the last pixel.
        let step = UNITS_PER_STEP * f64::from(density) / 160.0;
        let steps = |pixels: f64| if pixels == 0.0 { 0.0 } else { (pixels + pixels.signum() * 0.01) / step };
        self.wheel(view, (steps(whole.0), steps(whole.1)), give);
    }

    /// A finger on a touch screen, with the number that the host has for it.
    pub fn touch(
        &mut self,
        view: &View,
        action: PointerAction,
        number: u64,
        (x, y): (f64, f64),
        pressure: f64,
        give: &mut impl FnMut(Request),
    ) {
        let known = self.touches.iter().position(|t| *t == Some(number));
        let place = match (known, action) {
            (Some(place), _) => place,
            (None, PointerAction::Down) => {
                let free = self.touches.iter().position(Option::is_none);
                let place = free.unwrap_or(self.touches.len());
                if place == self.touches.len() {
                    self.touches.push(None);
                }
                self.touches[place] = Some(number);
                place
            }
            (None, _) => return,
        };
        give(finger(action, FIRST_TOUCH + place as u32, view.on_screen(x, y), pressure as f32));
        match action {
            PointerAction::Up => self.touches[place] = None,
            PointerAction::Cancel => self.touches.clear(),
            PointerAction::Down | PointerAction::Move => {}
        }
    }

    /// Two fingers move apart or together around the mouse: `by` is the change of the size, for example 0.1.
    pub fn pinch(&mut self, view: &View, density: u32, by: f64, give: &mut impl FnMut(Request)) {
        if !by.is_finite() || by == 0.0 || self.pressed {
            return;
        }
        let spread = SPREAD * f64::from(density) / 160.0;
        let next = self.pinch.as_ref().map(|p| p.factor * (1.0 + by).max(0.1));
        if next.is_some_and(|factor| !SPREAD_LIMITS.contains(&factor)) {
            self.end_pinch(density, give);
        }
        let pinch = match &mut self.pinch {
            Some(pinch) => pinch,
            None => {
                self.left(give);
                let middle = view.on_screen(self.at.0, self.at.1);
                // Fingers that come together start far from each other.
                let factor = if by > 0.0 { 1.0 } else { *SPREAD_LIMITS.end() };
                let pinch = self.pinch.insert(Pinch { middle, factor });
                pinch.fingers(PointerAction::Down, spread, give);
                pinch
            }
        };
        pinch.factor *= (1.0 + by).max(0.1);
        pinch.fingers(PointerAction::Move, spread, give);
    }

    pub fn end_pinch(&mut self, density: u32, give: &mut impl FnMut(Request)) {
        if let Some(pinch) = self.pinch.take() {
            pinch.fingers(PointerAction::Up, SPREAD * f64::from(density) / 160.0, give);
        }
    }
}

impl Pinch {
    fn fingers(&self, action: PointerAction, spread: f64, give: &mut impl FnMut(Request)) {
        let away = (spread * self.factor) as f32;
        for (id, side) in PINCH.into_iter().zip([-1.0, 1.0]) {
            give(finger(action, id, (self.middle.0 + side * away, self.middle.1), 1.0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: View =
        View { window: (400, 800), scale: 1.0, hint: None, zoom: 1.0, fixed: false, screen: (400, 800) };

    fn collect(work: impl FnOnce(&mut dyn FnMut(Request))) -> Vec<Request> {
        let mut out = Vec::new();
        work(&mut |request| out.push(request));
        out
    }

    #[test]
    fn the_mouse_hovers_and_drags() {
        let mut pointers = Pointers::default();
        let got = collect(|mut give| {
            pointers.moved(&VIEW, 10.0, 20.0, &mut give);
            pointers.button(&VIEW, true, &mut give);
            pointers.moved(&VIEW, 500.0, 20.0, &mut give);
            pointers.button(&VIEW, false, &mut give);
            pointers.moved(&VIEW, 500.0, 20.0, &mut give);
        });
        assert_eq!(
            got,
            [
                Request::Hover { at: Some((10.0, 20.0)) },
                Request::Hover { at: None },
                finger(PointerAction::Down, 0, (10.0, 20.0), 1.0),
                finger(PointerAction::Move, 0, (500.0, 20.0), 1.0),
                finger(PointerAction::Up, 0, (500.0, 20.0), 1.0),
            ]
        );
    }

    #[test]
    fn a_trackpad_moves_by_whole_pixels() {
        let mut pointers = Pointers::default();
        let got = collect(|mut give| {
            for _ in 0..3 {
                pointers.glide(&VIEW, 160, (0.0, -0.5), &mut give);
            }
        });
        let [Request::Scroll { dx, dy, .. }] = got[..] else { panic!("{got:?}") };
        assert_eq!((dx, (dy * 64.0) as i32), (0.0, -1));
    }

    #[test]
    fn touches_get_the_lowest_free_number() {
        let mut pointers = Pointers::default();
        let ids: Vec<_> = collect(|mut give| {
            use PointerAction::{Down, Move, Up};
            for (action, number) in [(Down, 70), (Down, 99), (Up, 70), (Move, 99), (Down, 5), (Move, 1)] {
                pointers.touch(&VIEW, action, number, (0.0, 0.0), 1.0, &mut give);
            }
        });
        let ids: Vec<_> = ids
            .iter()
            .map(|r| match r {
                Request::Pointer { id, .. } => *id,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(ids, [1, 2, 1, 2, 1]);
    }

    #[test]
    fn a_long_pinch_starts_again() {
        let mut pointers = Pointers::default();
        let got = collect(|mut give| {
            for _ in 0..40 {
                pointers.pinch(&VIEW, 160, 0.05, &mut give);
            }
            pointers.end_pinch(160, &mut give);
        });
        let count = |wanted| {
            got.iter().filter(|r| matches!(r, Request::Pointer { action, .. } if *action == wanted)).count()
        };
        assert_eq!(count(PointerAction::Down), count(PointerAction::Up));
        assert!(count(PointerAction::Down) > 2);
    }
}
