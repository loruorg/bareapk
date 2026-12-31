//! The mouse of an app that has it alone: movements without a place, buttons and wheel.

use std::sync::Arc;

use bareapk_control::{Failure, FailureKind};

use super::Runtime;
use crate::natives::view::input::{Channel, InputEvent};
use crate::natives::view::motion::{Coords, Motion, Pointer, Sample, axis};
use crate::services::{activity, window};

/// `InputDevice.SOURCE_MOUSE_RELATIVE`.
const SOURCE: i32 = 0x2_0004;
/// `MotionEvent.TOOL_TYPE_MOUSE`.
const TOOL: i32 = 3;
/// `MotionEvent.ACTION_*`.
const DOWN: i32 = 0;
const UP: i32 = 1;
const MOVE: i32 = 2;
const SCROLL: i32 = 8;
const BUTTON_PRESS: i32 = 11;
const BUTTON_RELEASE: i32 = 12;
/// `MotionEvent.BUTTON_*`: primary, secondary and tertiary. The pointer is down while one of them is.
const POINTER: i32 = 0b111;
const ALL: i32 = 0b1_1111;

/// What the mouse did last.
#[derive(Default)]
pub(super) struct Captured {
    window: Option<Arc<Channel>>,
    state: State,
}

#[derive(Default)]
struct State {
    buttons: i32,
    down_time: i64,
}

fn each(buttons: i32) -> impl Iterator<Item = i32> {
    (0..5).map(|n| 1 << n).filter(move |button| buttons & button != 0)
}

impl State {
    /// The events for a change, in the order of a phone.
    fn events(&mut self, by: (f32, f32), buttons: i32, scroll: f32, now: i64) -> Vec<Motion> {
        let new = buttons & ALL;
        let old = std::mem::replace(&mut self.buttons, new);
        let (was_down, is_down) = (old & POINTER != 0, new & POINTER != 0);
        if is_down && !was_down {
            self.down_time = now;
        }
        let event = |action: i32, action_button: i32, buttons: i32, values: [(usize, f32); 4]| {
            let mut coords = Coords::default();
            let pressure = if buttons & POINTER == 0 { 0.0 } else { 1.0 };
            for (axis, value) in values.into_iter().chain([(axis::PRESSURE, pressure)]) {
                coords.set(axis, value);
            }
            Motion {
                device: super::input::DEVICE,
                source: SOURCE,
                action,
                action_button,
                buttons,
                down_time: self.down_time,
                pointers: vec![Pointer { id: 0, tool: TOOL }],
                samples: vec![Sample { time: now, coords: vec![coords] }],
                ..Motion::default()
            }
        };
        let still = [(axis::X, 0.0); 4];
        let moved = [(axis::X, by.0), (axis::Y, by.1), (axis::RELATIVE_X, by.0), (axis::RELATIVE_Y, by.1)];
        let mut out = Vec::new();
        let mut held = old;
        for button in each(old & !new) {
            held &= !button;
            out.push(event(BUTTON_RELEASE, button, held, still));
        }
        let action = match (was_down, is_down) {
            (false, true) => DOWN,
            (true, false) => UP,
            _ => MOVE,
        };
        if action != MOVE || by != (0.0, 0.0) {
            out.push(event(action, 0, new, moved));
        }
        for button in each(new & !old) {
            held |= button;
            out.push(event(BUTTON_PRESS, button, held, still));
        }
        if scroll != 0.0 {
            let turned = [(axis::VSCROLL, scroll), (axis::X, 0.0), (axis::X, 0.0), (axis::X, 0.0)];
            out.push(event(SCROLL, 0, new, turned));
        }
        out
    }
}

impl Runtime {
    pub(super) fn captured_mouse(&self, by: (f32, f32), buttons: i32, scroll: f32) -> Result<(), Failure> {
        let window = window::windows_of(&self.vm).and_then(|w| w.captor()).ok_or_else(|| {
            Failure::new(FailureKind::Unsupported, "no window of the app has captured the mouse")
        })?;
        activity::touched(&self.vm);
        self.hover(None);
        let mut captured = self.fingers.captured.lock();
        if !captured.window.as_ref().is_some_and(|old| Arc::ptr_eq(old, &window)) {
            *captured = Captured { window: Some(window.clone()), state: State::default() };
        }
        for event in captured.state.events(by, buttons, scroll, self.now()) {
            window.send(InputEvent::Motion(event));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_come_and_go_in_the_order_of_a_phone() {
        let mut state = State::default();
        let mut tell = |by, buttons, scroll, now| -> Vec<_> {
            let events = state.events(by, buttons, scroll, now);
            events.iter().map(|e| (e.action, e.action_button, e.buttons, e.down_time)).collect()
        };
        assert_eq!(tell((3.0, -4.0), 0, 0.0, 1), [(MOVE, 0, 0, 0)]);
        assert_eq!(tell((0.0, 0.0), 1, 0.0, 2), [(DOWN, 0, 1, 2), (BUTTON_PRESS, 1, 1, 2)]);
        assert_eq!(tell((1.0, 0.0), 3, 0.0, 3), [(MOVE, 0, 3, 2), (BUTTON_PRESS, 2, 3, 2)]);
        assert_eq!(tell((0.0, 0.0), 2, 0.0, 4), [(BUTTON_RELEASE, 1, 2, 2)]);
        assert_eq!(
            tell((0.0, 0.0), 0, 1.0, 5),
            [(BUTTON_RELEASE, 2, 0, 2), (UP, 0, 0, 2), (SCROLL, 0, 0, 2)]
        );
        assert_eq!(tell((0.0, 0.0), 8, 0.0, 6), [(BUTTON_PRESS, 8, 8, 2)]);
        assert_eq!(tell((0.0, 0.0), 8, 0.0, 7), []);
    }

    #[test]
    fn a_movement_has_its_steps_as_place_and_as_difference() {
        let [event] = &State::default().events((3.0, -4.0), 0, 0.0, 9)[..] else { panic!("one event") };
        let read = |axis| event.axis(axis, 0, crate::natives::view::motion::CURRENT, false);
        assert_eq!([read(axis::X), read(axis::Y)], [Some(3.0), Some(-4.0)]);
        assert_eq!([read(axis::RELATIVE_X), read(axis::RELATIVE_Y)], [Some(3.0), Some(-4.0)]);
        assert_eq!(event.source, SOURCE);
    }
}
