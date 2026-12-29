use std::time::{Duration, Instant};

use bareapk_control::{PointerAction, Request};

use crate::{App, Result};

/// A point on the screen in pixels.
type Point = (f32, f32);

/// Time between two positions of a moving finger.
const STEP: Duration = Duration::from_millis(8);
const LONG_PRESS: Duration = Duration::from_millis(700);

impl App {
    /// One finger does something. Gestures below are made of this.
    pub fn pointer(&self, action: PointerAction, id: u32, x: f32, y: f32) -> Result<()> {
        self.order(Request::Pointer {
            action,
            id,
            x,
            y,
            pressure: if action == PointerAction::Up { 0.0 } else { 1.0 },
        })
    }

    /// Taps a point.
    pub fn tap(&self, x: f32, y: f32) -> Result<()> {
        self.hold(x, y, Duration::from_millis(40))
    }

    /// Holds a finger on a point until the app sees a long press.
    pub fn long_press(&self, x: f32, y: f32) -> Result<()> {
        self.hold(x, y, LONG_PRESS)
    }

    /// Holds a finger on a point.
    pub fn hold(&self, x: f32, y: f32, time: Duration) -> Result<()> {
        self.pointer(PointerAction::Down, 0, x, y)?;
        std::thread::sleep(time);
        self.pointer(PointerAction::Up, 0, x, y)
    }

    /// Moves a finger in a straight line at an even speed.
    pub fn swipe(&self, from: Point, to: Point, time: Duration) -> Result<()> {
        self.fingers(&[(from, to)], time)
    }

    /// Moves two fingers on a horizontal line around a point. The distance goes from `start` to `end` pixels.
    pub fn pinch(&self, center: Point, start: f32, end: f32, time: Duration) -> Result<()> {
        let (x, y) = center;
        let left = ((x - start / 2.0, y), (x - end / 2.0, y));
        let right = ((x + start / 2.0, y), (x + end / 2.0, y));
        self.fingers(&[left, right], time)
    }

    /// Moves several fingers at the same time, each from its first point to its second.
    pub fn fingers(&self, lines: &[(Point, Point)], time: Duration) -> Result<()> {
        for (id, (from, _)) in (0..).zip(lines) {
            self.pointer(PointerAction::Down, id, from.0, from.1)?;
        }
        let begin = Instant::now();
        loop {
            std::thread::sleep(STEP);
            let part = if time.is_zero() {
                1.0
            } else {
                (begin.elapsed().as_secs_f32() / time.as_secs_f32()).min(1.0)
            };
            for (id, (from, to)) in (0..).zip(lines) {
                let (x, y) = (from.0 + (to.0 - from.0) * part, from.1 + (to.1 - from.1) * part);
                self.pointer(PointerAction::Move, id, x, y)?;
            }
            if part >= 1.0 {
                break;
            }
        }
        for (id, (_, to)) in (0..).zip(lines) {
            self.pointer(PointerAction::Up, id, to.0, to.1)?;
        }
        Ok(())
    }
}
