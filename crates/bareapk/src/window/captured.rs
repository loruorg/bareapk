//! The mouse while the app has it alone: it stays in the window, nobody sees it, and the app gets its movements.

use bareapk_control::Request;
use winit::event::{MouseButton, MouseScrollDelta};
use winit::window::{CursorGrabMode, Window};

/// Movement of a trackpad that counts as one step of the wheel, in pixels.
const STEP: f64 = 60.0;

#[derive(Default)]
pub struct Captured {
    /// The app wants the mouse.
    wanted: bool,
    /// The app has it. A window behind others never takes the mouse from them.
    on: bool,
    buttons: i32,
    /// The app shows no pointer, also without the capture.
    hidden: bool,
}

impl Captured {
    pub fn is_on(&self) -> bool {
        self.on
    }

    /// The app wants the mouse or gives it back.
    pub fn want(&mut self, window: &Window, wanted: bool) {
        self.wanted = wanted;
        self.follow(window, window.has_focus());
    }

    /// Takes or frees the mouse, after the window got or lost the focus.
    pub fn follow(&mut self, window: &Window, focused: bool) {
        let on = self.wanted && focused;
        if std::mem::replace(&mut self.on, on) == on {
            return;
        }
        self.buttons = 0;
        window.set_cursor_visible(!on && !self.hidden);
        if on {
            // Some systems have only one of them. Without both, the movements still come while the mouse is above the window.
            let modes = [CursorGrabMode::Locked, CursorGrabMode::Confined];
            let _ = modes.into_iter().any(|mode| window.set_cursor_grab(mode).is_ok());
        } else {
            // A mouse that nobody holds needs no freedom.
            let _ = window.set_cursor_grab(CursorGrabMode::None);
        }
    }

    /// The app shows its pointer, or hides it.
    pub fn show(&mut self, window: &Window, visible: bool) {
        self.hidden = !visible;
        window.set_cursor_visible(visible && !self.on);
    }

    fn order(&self, (dx, dy): (f64, f64), scroll: f64) -> Request {
        Request::CapturedMouse {
            dx: dx as f32,
            dy: dy as f32,
            buttons: self.buttons,
            scroll: scroll as f32,
        }
    }

    pub fn moved(&self, by: (f64, f64)) -> Option<Request> {
        self.on.then(|| self.order(by, 0.0))
    }

    pub fn button(&mut self, button: MouseButton, down: bool) -> Request {
        let bit = match button {
            MouseButton::Left => 1,
            MouseButton::Right => 2,
            MouseButton::Middle => 4,
            MouseButton::Back => 8,
            MouseButton::Forward => 16,
            MouseButton::Other(_) => 0,
        };
        self.buttons = if down { self.buttons | bit } else { self.buttons & !bit };
        self.order((0.0, 0.0), 0.0)
    }

    pub fn wheel(&self, delta: MouseScrollDelta) -> Request {
        let steps = match delta {
            MouseScrollDelta::LineDelta(_, y) => f64::from(y),
            MouseScrollDelta::PixelDelta(by) => by.y / STEP,
        };
        self.order((0.0, 0.0), steps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_are_held_together_and_a_free_mouse_says_nothing() {
        let mut mouse = Captured::default();
        assert_eq!(mouse.moved((1.0, 2.0)), None);
        mouse.on = true;
        let order = |dx, dy, buttons, scroll| Request::CapturedMouse { dx, dy, buttons, scroll };
        assert_eq!(mouse.button(MouseButton::Left, true), order(0.0, 0.0, 1, 0.0));
        assert_eq!(mouse.button(MouseButton::Right, true), order(0.0, 0.0, 3, 0.0));
        assert_eq!(mouse.moved((1.5, -2.0)), Some(order(1.5, -2.0, 3, 0.0)));
        assert_eq!(mouse.button(MouseButton::Left, false), order(0.0, 0.0, 2, 0.0));
        assert_eq!(mouse.wheel(MouseScrollDelta::LineDelta(0.0, -1.0)), order(0.0, 0.0, 2, -1.0));
    }
}
