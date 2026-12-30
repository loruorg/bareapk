//! Fingers, wheel, keys and text of a controller, as events for the windows of the app.

use std::collections::HashMap;
use std::sync::Arc;

use bareapk_control::{Failure, FailureKind, KeyAction, PointerAction};
use parking_lot::Mutex;

use super::{Runtime, editor};
use crate::natives::view::input::{Channel, InputEvent, Key};
use crate::natives::view::keys;
use crate::natives::view::motion::{Coords, Motion, Pointer, Sample, axis};
use crate::services::window::{self, Touched};

/// `InputDevice.SOURCE_TOUCHSCREEN` and `SOURCE_MOUSE`.
const TOUCH: i32 = 0x1002;
const MOUSE: i32 = 0x2002;
/// `MotionEvent.ACTION_*`.
const DOWN: i32 = 0;
const UP: i32 = 1;
const MOVE: i32 = 2;
const CANCEL: i32 = 3;
const OUTSIDE: i32 = 4;
const POINTER_DOWN: i32 = 5;
const POINTER_UP: i32 = 6;
const HOVER_MOVE: i32 = 7;
const SCROLL: i32 = 8;
const HOVER_ENTER: i32 = 9;
const HOVER_EXIT: i32 = 10;
const INDEX_SHIFT: i32 = 8;
/// `MotionEvent.TOOL_TYPE_*`.
const FINGER: i32 = 1;
const WHEEL: i32 = 3;
/// `KeyEvent.META_*`.
const SHIFT_ON: i32 = 0x1;
const ALT_ON: i32 = 0x2;
const CTRL_ON: i32 = 0x1000;
const META_ON: i32 = 0x1_0000;
/// `KeyEvent.KEYCODE_*`.
const ENTER: i32 = 66;
const NUMPAD_ENTER: i32 = 160;
/// Number of the touch screen, as the input service has it.
const DEVICE: i32 = 1;

#[derive(Clone, Copy)]
struct Finger {
    id: i32,
    x: f32,
    y: f32,
    pressure: f32,
}

/// Keys that are down: when they went down in milliseconds, and how often they have repeated.
pub(super) type Held = Mutex<HashMap<i32, (i64, i32)>>;

/// The window that the mouse is above, and the last place.
pub(super) type Hover = Mutex<Option<(Touched, (f32, f32))>>;

/// The fingers on the screen. From the first down to the last up, one window gets them all.
#[derive(Default)]
pub(super) struct Fingers(Mutex<Gesture>);

#[derive(Default)]
struct Gesture {
    fingers: Vec<Finger>,
    window: Option<Touched>,
    down_time: i64,
}

fn motion(
    to: &Touched,
    action: i32,
    source: i32,
    times: (i64, i64),
    fingers: &[Finger],
    tool: i32,
) -> Motion {
    let mut out = Motion {
        device: DEVICE,
        source,
        action,
        down_time: times.0,
        pointers: fingers.iter().map(|f| Pointer { id: f.id, tool }).collect(),
        samples: vec![Sample {
            time: times.1,
            coords: fingers.iter().map(|f| Coords::at(f.x, f.y, f.pressure)).collect(),
        }],
        ..Motion::default()
    };
    (out.transform[2], out.transform[5]) = (-to.left as f32, -to.top as f32);
    out
}

impl Gesture {
    fn send(&self, action: i32, now: i64) {
        if let Some(window) = &self.window {
            let event = motion(window, action, TOUCH, (self.down_time, now), &self.fingers, FINGER);
            window.channel.send(InputEvent::Motion(event));
        }
    }
}

impl Runtime {
    fn now(&self) -> i64 {
        self.vm.os().monotonic_nanos()
    }

    pub(super) fn pointer(
        &self,
        action: PointerAction,
        finger: u32,
        at: (f32, f32),
        pressure: f32,
    ) -> Result<(), Failure> {
        let id = i32::try_from(finger).ok().filter(|id| *id < 32);
        let id =
            id.ok_or_else(|| Failure::new(FailureKind::InvalidRequest, "a finger has a number below 32"))?;
        let new = Finger { id, x: at.0, y: at.1, pressure };
        let now = self.now();
        let mut gesture = self.fingers.0.lock();
        let index = gesture.fingers.iter().position(|f| f.id == id);
        match (action, index) {
            (PointerAction::Down, None) => {
                gesture.fingers.push(new);
                let index = gesture.fingers.len() as i32 - 1;
                if index > 0 {
                    gesture.send(POINTER_DOWN | index << INDEX_SHIFT, now);
                    return Ok(());
                }
                let (window, outside) = window::windows_of(&self.vm)
                    .ok_or_else(|| Failure::new(FailureKind::Unsupported, "the app shows no window yet"))?
                    .touched(at.0, at.1);
                gesture.down_time = now;
                gesture.window = window;
                for other in outside {
                    let event = motion(&other, OUTSIDE, TOUCH, (now, now), &[new], FINGER);
                    other.channel.send(InputEvent::Motion(event));
                }
                gesture.send(DOWN, now);
            }
            (PointerAction::Down | PointerAction::Move, Some(index)) => {
                gesture.fingers[index] = new;
                gesture.send(MOVE, now);
            }
            (PointerAction::Up, Some(index)) => {
                gesture.fingers[index] = new;
                let last = gesture.fingers.len() == 1;
                gesture.send(if last { UP } else { POINTER_UP | (index as i32) << INDEX_SHIFT }, now);
                gesture.fingers.remove(index);
                if last {
                    gesture.window = None;
                }
            }
            (PointerAction::Cancel, _) => {
                if !gesture.fingers.is_empty() {
                    gesture.send(CANCEL, now);
                }
                *gesture = Gesture::default();
            }
            // A finger that is not on the screen can neither move nor leave it.
            (PointerAction::Move | PointerAction::Up, None) => {}
        }
        Ok(())
    }

    pub(super) fn scroll(&self, at: (f32, f32), steps: (f32, f32)) -> Result<(), Failure> {
        let windows = window::windows_of(&self.vm)
            .ok_or_else(|| Failure::new(FailureKind::Unsupported, "the app shows no window yet"))?;
        if let (Some(window), _) = windows.touched(at.0, at.1) {
            let now = self.now();
            let place = Finger { id: 0, x: at.0, y: at.1, pressure: 0.0 };
            let mut event = motion(&window, SCROLL, MOUSE, (now, now), &[place], WHEEL);
            let coords = &mut event.samples[0].coords[0];
            coords.set(axis::HSCROLL, steps.0);
            coords.set(axis::VSCROLL, steps.1);
            window.channel.send(InputEvent::Motion(event));
        }
        Ok(())
    }

    fn focused(&self) -> Result<Arc<Channel>, Failure> {
        let channel = window::windows_of(&self.vm).and_then(|w| w.focused());
        channel.ok_or_else(|| Failure::new(FailureKind::Unsupported, "no window of the app takes keys now"))
    }

    pub(super) fn key(&self, action: KeyAction, code: i32, meta: i32) -> Result<(), Failure> {
        let to = self.focused()?;
        if action != KeyAction::Up {
            self.press(&to, code, meta);
        }
        if action != KeyAction::Down {
            self.release(&to, code, meta);
        }
        Ok(())
    }

    /// A key that is down already repeats.
    fn press(&self, to: &Channel, code: i32, meta: i32) {
        let now = self.now() / 1_000_000;
        let mut held = self.held.lock();
        let (down_time, repeat) =
            *held.entry(code).and_modify(|(_, repeat)| *repeat += 1).or_insert((now, 0));
        to.send(InputEvent::Key(Key { action: DOWN, code, meta, repeat, down_time, event_time: now }));
    }

    fn release(&self, to: &Channel, code: i32, meta: i32) {
        let now = self.now() / 1_000_000;
        let down_time = self.held.lock().remove(&code).map_or(now, |(since, _)| since);
        to.send(InputEvent::Key(Key { action: UP, code, meta, repeat: 0, down_time, event_time: now }));
    }

    /// A key of the host. What it writes goes to a text field that has the focus, and then no key is pressed.
    pub(super) fn keyboard(
        &self,
        down: bool,
        code: i32,
        meta: i32,
        text: Option<String>,
    ) -> Result<(), Failure> {
        if !down {
            // The app has not seen the key when a text field took it.
            if self.held.lock().contains_key(&code) {
                self.release(&*self.focused()?, code, meta);
            }
            return Ok(());
        }
        if let Some(text) = text.clone()
            && self.on_main(move |env| editor::commit(env, &text))?
        {
            return Ok(());
        }
        let plain = meta & (ALT_ON | CTRL_ON | SHIFT_ON | META_ON) == 0;
        if matches!(code, ENTER | NUMPAD_ENTER) && plain && self.on_main(editor::enter)? {
            return Ok(());
        }
        match (code, text) {
            (0, Some(text)) => self.text(text),
            (0, None) => Ok(()),
            _ => {
                self.press(&*self.focused()?, code, meta);
                Ok(())
            }
        }
    }

    /// The mouse without a button. Windows below it hear when it comes, moves and leaves.
    pub(super) fn hover(&self, at: Option<(f32, f32)>) {
        let now = self.now();
        let mut hover = self.hover.lock();
        let target = at.and_then(|(x, y)| window::windows_of(&self.vm)?.touched(x, y).0);
        let send = |to: &Touched, action: i32, (x, y): (f32, f32)| {
            let place = Finger { id: 0, x, y, pressure: 0.0 };
            to.channel.send(InputEvent::Motion(motion(to, action, MOUSE, (now, now), &[place], WHEEL)));
        };
        let same = |a: &Touched, b: &Touched| Arc::ptr_eq(&a.channel, &b.channel);
        if let Some((old, place)) =
            hover.take_if(|(old, _)| !target.as_ref().is_some_and(|new| same(old, new)))
        {
            send(&old, HOVER_EXIT, place);
        }
        if let (Some(target), Some(at)) = (target, at) {
            if hover.is_none() {
                send(&target, HOVER_ENTER, at);
            }
            send(&target, HOVER_MOVE, at);
            *hover = Some((target, at));
        }
    }

    /// Text goes to the editor that has the focus, as from an input method. Without an editor, keys are pressed.
    pub(super) fn text(&self, text: String) -> Result<(), Failure> {
        let strokes = {
            let text = text.clone();
            self.on_main(move |env| {
                if editor::commit(env, &text)? {
                    return Ok(Some(Vec::new()));
                }
                Ok(keys::virtual_map(env).strokes(&text.encode_utf16().collect::<Vec<_>>()))
            })?
        };
        let Some(strokes) = strokes else {
            let text = "no text field has the focus, and the text has characters that no key gives";
            return Err(Failure::new(FailureKind::Unsupported, text));
        };
        if strokes.is_empty() {
            return Ok(());
        }
        let to = self.focused()?;
        let now = self.now() / 1_000_000;
        for stroke in strokes {
            let action = if stroke.down { DOWN } else { UP };
            let (code, meta) = (stroke.code, stroke.meta);
            to.send(InputEvent::Key(Key { action, code, meta, repeat: 0, down_time: now, event_time: now }));
        }
        Ok(())
    }
}
