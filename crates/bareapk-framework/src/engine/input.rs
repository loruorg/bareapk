//! Fingers, wheel, keys and text of a controller, as events for the windows of the app.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bareapk_control::{Failure, FailureKind, KeyAction, PointerAction};
use bareapk_vm::{Env, Thrown};
use parking_lot::Mutex;

use super::{Runtime, captured::Captured, editor};
use crate::bars::Button;
use crate::motion::Tilt;
use crate::natives::view::input::{InputEvent, Key};
use crate::natives::view::keys;
use crate::natives::view::motion::{Coords, Motion, Pointer, Sample, axis};
use crate::services::accessibility;
use crate::services::activity::{self, sleep, stack};
use crate::services::window::{self, Step, Touched};
use crate::{screen, sensors};

/// `InputDevice.SOURCE_TOUCHSCREEN` and `SOURCE_MOUSE`.
const TOUCH: i32 = 0x1002;
const MOUSE: i32 = 0x2002;
/// The wheel belongs to a device that is used with touches. An event of a mouse alone ends the touch mode, and then some view
/// that nobody has chosen gets the focus.
const WHEEL_SOURCE: i32 = TOUCH | MOUSE;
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
const KEY_HOME: i32 = 3;
const KEY_BACK: i32 = 4;
const KEY_POWER: i32 = 26;
/// The arrows up, down, left and right.
const ARROWS: [i32; 4] = [19, 20, 21, 22];
const ENTER: i32 = 66;
const NUMPAD_ENTER: i32 = 160;
/// How long a pressed key is down. Games look at the keys once for each picture, and never see one that goes down and up between
/// two of them.
const PRESS: Duration = Duration::from_millis(40);
/// How long the text of a controller waits for a field. A page tells of its own some time after the touch on it.
const FIELD_PATIENCE: Duration = Duration::from_secs(2);
/// Number of the touch screen, as the input service has it.
pub(super) const DEVICE: i32 = 1;

/// Degrees by which an arrow tilts the device.
const KEY_TILT: f32 = 25.0;

#[derive(Clone, Copy)]
struct Finger {
    id: i32,
    x: f32,
    y: f32,
    pressure: f32,
}

/// What fingers, mouse and keys do now.
#[derive(Default)]
pub(super) struct Fingers {
    /// The fingers on the screen. From the first down to the last up, one window gets them all.
    gesture: Mutex<Gesture>,
    /// Keys that are down: when they went down in milliseconds, and how often they have repeated.
    held: Mutex<HashMap<i32, (i64, i32)>>,
    /// The arrows that tilt the device now.
    tilting: Mutex<[bool; 4]>,
    /// The window that the mouse is above, and the last place.
    hover: Mutex<Option<(Touched, (f32, f32))>>,
    /// The mouse of an app that has it alone.
    pub(super) captured: Mutex<Captured>,
}

#[derive(Default)]
struct Gesture {
    fingers: Vec<Finger>,
    window: Option<Touched>,
    /// The first finger went down on a bar of the system, maybe on a button of it.
    bar: Option<Option<Button>>,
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
    // A group of views gives events of a mouse to the child at this place.
    if let (MOUSE, [pointer, ..]) = (source & MOUSE, fingers) {
        out.cursor = (pointer.x, pointer.y);
    }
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
    pub(super) fn now(&self) -> i64 {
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
        if action == PointerAction::Down {
            if self.wakes()? {
                return Ok(());
            }
            activity::touched(&self.vm);
        }
        let new = Finger { id, x: at.0, y: at.1, pressure };
        let now = self.now();
        let mut gesture = self.fingers.gesture.lock();
        let index = gesture.fingers.iter().position(|f| f.id == id);
        let windows = window::windows_of(&self.vm);
        // The first finger of a drag does not touch its window any more.
        if let Some(windows) = windows.as_ref().filter(|w| w.is_dragging()) {
            if gesture.window.is_some() {
                gesture.send(CANCEL, now);
                gesture.window = None;
            }
            let step = match action {
                PointerAction::Down | PointerAction::Move => Step::Move,
                PointerAction::Up => Step::Up,
                PointerAction::Cancel => Step::Cancel,
            };
            if index == Some(0) || step == Step::Cancel {
                windows.drag_by(&self.vm, step, at);
            }
        }
        if let Some(windows) = &windows {
            windows.note_finger(match action {
                PointerAction::Down | PointerAction::Move => true,
                PointerAction::Up => gesture.fingers.len() > 1,
                PointerAction::Cancel => false,
            });
        }
        match (action, index) {
            (PointerAction::Down, None) => {
                gesture.fingers.push(new);
                let index = gesture.fingers.len() as i32 - 1;
                if index > 0 {
                    gesture.send(POINTER_DOWN | index << INDEX_SHIFT, now);
                    return Ok(());
                }
                gesture.bar = self.button(at);
                if gesture.bar.is_some() {
                    return Ok(());
                }
                let (window, outside) = windows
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
                    let pressed = gesture.bar.take().flatten();
                    drop(gesture);
                    // A finger that leaves the button changes its mind.
                    if let Some(button) = pressed.filter(|_| self.button(at) == Some(pressed)) {
                        return self.press(button);
                    }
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

    /// The bar of the system at a place, and the button of it.
    fn button(&self, (x, y): (f32, f32)) -> Option<Option<Button>> {
        screen::of(&self.vm).bars.touched(&self.session.device.state(), x, y)
    }

    fn press(&self, button: Button) -> Result<(), Failure> {
        self.key(KeyAction::Press, if button == Button::Back { KEY_BACK } else { KEY_HOME }, 0)
    }

    /// Sends a key to the window with the focus, or to a service that wants to see all keys first.
    fn send_key(&self, key: Key) -> Result<(), Failure> {
        match accessibility::of(&self.vm).filter(|a| a.runs()) {
            Some(services) => self.on_main(move |env| services.filter(env, key)),
            None => self.send_to_window(key),
        }
    }

    fn send_to_window(&self, key: Key) -> Result<(), Failure> {
        if window::windows_of(&self.vm).is_some_and(|w| w.send_key(key)) {
            return Ok(());
        }
        Err(Failure::new(FailureKind::Unsupported, "no window of the app takes keys now"))
    }

    pub(super) fn scroll(&self, at: (f32, f32), steps: (f32, f32)) -> Result<(), Failure> {
        activity::touched(&self.vm);
        let windows = window::windows_of(&self.vm)
            .ok_or_else(|| Failure::new(FailureKind::Unsupported, "the app shows no window yet"))?;
        if let (Some(window), _) = windows.touched(at.0, at.1) {
            let now = self.now();
            let place = Finger { id: 0, x: at.0, y: at.1, pressure: 0.0 };
            let mut event = motion(&window, SCROLL, WHEEL_SOURCE, (now, now), &[place], WHEEL);
            let coords = &mut event.samples[0].coords[0];
            coords.set(axis::HSCROLL, steps.0);
            coords.set(axis::VSCROLL, steps.1);
            window.channel.send(InputEvent::Motion(event));
        }
        Ok(())
    }

    /// A touch or a key turns a dark screen on, and does nothing else then.
    fn wakes(&self) -> Result<bool, Failure> {
        let is_asleep = sleep::is_asleep(&self.vm);
        if is_asleep {
            self.on_main(|env| sleep::wake(env, true))?;
        }
        Ok(is_asleep)
    }

    pub(super) fn key(&self, action: KeyAction, code: i32, meta: i32) -> Result<(), Failure> {
        if code == KEY_HOME {
            // The app never sees this key.
            return if action == KeyAction::Down {
                Ok(())
            } else {
                self.on_main(|env| stack(env).open_home(env))
            };
        }
        if code == KEY_POWER {
            return if action == KeyAction::Down { Ok(()) } else { self.on_main(sleep::press) };
        }
        if action != KeyAction::Up && self.wakes()? {
            return Ok(());
        }
        activity::touched(&self.vm);
        if action != KeyAction::Up {
            self.key_down(code, meta)?;
        }
        if action == KeyAction::Press {
            std::thread::sleep(PRESS);
        }
        if action != KeyAction::Down {
            self.key_up(code, meta)?;
        }
        Ok(())
    }

    /// A key that is down already repeats.
    fn key_down(&self, code: i32, meta: i32) -> Result<(), Failure> {
        let now = self.now() / 1_000_000;
        let (down_time, repeat) =
            *self.fingers.held.lock().entry(code).and_modify(|(_, repeat)| *repeat += 1).or_insert((now, 0));
        self.send_key(Key { action: DOWN, code, meta, repeat, down_time, event_time: now })
    }

    fn key_up(&self, code: i32, meta: i32) -> Result<(), Failure> {
        let now = self.now() / 1_000_000;
        let down_time = self.fingers.held.lock().remove(&code).map_or(now, |(since, _)| since);
        self.send_key(Key { action: UP, code, meta, repeat: 0, down_time, event_time: now })
    }

    /// Alt with an arrow tilts the device while the app listens to its sensors. All other apps get these keys as they are.
    fn steer(&self, down: bool, code: i32, meta: i32) -> bool {
        let Some(at) = ARROWS.iter().position(|arrow| *arrow == code) else { return false };
        let mut tilting = self.fingers.tilting.lock();
        if !tilting[at] {
            let alone = meta & (ALT_ON | CTRL_ON | SHIFT_ON | META_ON) == ALT_ON;
            if !down || !alone || !self.session.processes.runtimes().iter().any(|vm| sensors::are_heard(vm)) {
                return false;
            }
        }
        if tilting[at] != down {
            tilting[at] = down;
            let [up, lower, left, right] = tilting.map(|on| if on { KEY_TILT } else { 0.0 });
            self.tilt(Tilt { right: right - left, forward: up - lower });
        }
        true
    }

    /// Ends what keys have tilted. Nobody hears of a key that goes up after the window has lost the focus.
    pub(super) fn end_steering(&self) {
        let was = std::mem::take(&mut *self.fingers.tilting.lock());
        if was.contains(&true) {
            self.tilt(Tilt::default());
        }
    }

    /// A key of the host. What it writes goes to a text field that has the focus, and then no key is pressed.
    pub(super) fn keyboard(
        &self,
        down: bool,
        code: i32,
        meta: i32,
        text: Option<String>,
    ) -> Result<(), Failure> {
        if self.steer(down, code, meta) {
            return Ok(());
        }
        if !down {
            // The app has not seen the key when a text field took it.
            let pressed = self.fingers.held.lock().contains_key(&code);
            return if pressed { self.key_up(code, meta) } else { Ok(()) };
        }
        activity::touched(&self.vm);
        if let Some(text) = text.clone()
            && self.on_front(move |env| editor::commit(env, &text))?
        {
            return Ok(());
        }
        let plain = meta & (ALT_ON | CTRL_ON | SHIFT_ON | META_ON) == 0;
        if matches!(code, ENTER | NUMPAD_ENTER) && plain && self.on_front(editor::enter)? {
            return Ok(());
        }
        match (code, text) {
            (0, Some(text)) => self.write(&text, Duration::ZERO),
            (0, None) => Ok(()),
            _ => self.key_down(code, meta),
        }
    }

    /// The mouse without a button. Windows below it hear when it comes, moves and leaves.
    pub(super) fn hover(&self, at: Option<(f32, f32)>) {
        let now = self.now();
        let mut hover = self.fingers.hover.lock();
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

    /// Text goes to the editor that has the focus, as from a keyboard on the screen. Where the Enter key of that has an action,
    /// a new line does the action.
    pub(super) fn text(&self, text: &str) -> Result<(), Failure> {
        activity::touched(&self.vm);
        let mut rest = text;
        while let Some((line, next)) = rest.split_once('\n') {
            if !self.on_front(editor::has_action)? {
                break;
            }
            if !line.is_empty() {
                self.write(line, FIELD_PATIENCE)?;
            }
            // The app sees the text with its next frame, as between two keys of a person. One that always moves has seen it
            // after this time too.
            let _ = self.wait_for_idle(50, 500);
            self.on_front(editor::enter)?;
            rest = next;
            if rest.is_empty() {
                return Ok(());
            }
            let _ = self.wait_for_idle(50, 500);
        }
        self.write(rest, FIELD_PATIENCE)
    }

    /// Without an editor, keys are pressed. Text that no key gives waits for an editor.
    fn write(&self, text: &str, patience: Duration) -> Result<(), Failure> {
        let start = Instant::now();
        let strokes = loop {
            let text = text.to_owned();
            let strokes = self.on_front(move |env| {
                if editor::commit(env, &text)? {
                    return Ok(Some(Vec::new()));
                }
                Ok(keys::virtual_map(env).strokes(&text.encode_utf16().collect::<Vec<_>>()))
            })?;
            if strokes.is_some() || start.elapsed() >= patience {
                break strokes;
            }
            std::thread::sleep(PRESS);
        };
        let Some(strokes) = strokes else {
            let text = "no text field has the focus, and the text has characters that no key gives";
            return Err(Failure::new(FailureKind::Unsupported, text));
        };
        if strokes.is_empty() {
            return Ok(());
        }
        let now = self.now() / 1_000_000;
        for stroke in strokes {
            let action = if stroke.down { DOWN } else { UP };
            let (code, meta) = (stroke.code, stroke.meta);
            self.send_to_window(Key { action, code, meta, repeat: 0, down_time: now, event_time: now })?;
        }
        Ok(())
    }
}

/// Presses a key for code of the device itself.
pub(crate) fn press_key(env: &Env, code: i32) -> Result<(), Thrown> {
    if code == KEY_HOME {
        return stack(env).open_home(env);
    }
    if let Some(windows) = window::windows_of(env.vm()) {
        let now = env.vm().os().monotonic_nanos() / 1_000_000;
        for action in [DOWN, UP] {
            windows.send_key(Key { action, code, meta: 0, repeat: 0, down_time: now, event_time: now });
        }
    }
    Ok(())
}
