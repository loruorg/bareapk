//! Fingers, wheel, keys and text of a controller, as events for the windows of the app.

use std::sync::Arc;

use bareapk_control::{Failure, FailureKind, KeyAction, PointerAction};
use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::Mutex;

use super::Runtime;
use crate::bars::Button;
use crate::natives::view::input::{Channel, InputEvent, Key};
use crate::natives::view::keys;
use crate::natives::view::motion::{Coords, Motion, Pointer, Sample, axis};
use crate::screen;
use crate::services::accessibility;
use crate::services::activity::stack;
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
const SCROLL: i32 = 8;
const INDEX_SHIFT: i32 = 8;
/// `MotionEvent.TOOL_TYPE_*`.
const FINGER: i32 = 1;
const WHEEL: i32 = 3;
/// `KeyEvent.KEYCODE_*`.
const KEY_HOME: i32 = 3;
const KEY_BACK: i32 = 4;
/// Number of the touch screen, as the input service has it.
const DEVICE: i32 = 1;

#[derive(Clone, Copy)]
struct Finger {
    id: i32,
    x: f32,
    y: f32,
    pressure: f32,
}

/// The fingers on the screen. From the first down to the last up, one window gets them all.
#[derive(Default)]
pub(super) struct Fingers(Mutex<Gesture>);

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
                gesture.bar = self.button(at);
                if gesture.bar.is_some() {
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
    fn send_key(&self, to: Option<Arc<Channel>>, key: Key) -> Result<(), Failure> {
        let filters = accessibility::of(&self.vm).filter(|a| a.runs());
        match (filters, to) {
            (Some(services), to) => self.on_main(move |env| services.filter(env, key, to)),
            (None, Some(to)) => {
                to.send(InputEvent::Key(key));
                Ok(())
            }
            (None, None) => {
                Err(Failure::new(FailureKind::Unsupported, "no window of the app takes keys now"))
            }
        }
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
        let now = self.now() / 1_000_000;
        let actions: &[i32] = match action {
            KeyAction::Press => &[DOWN, UP],
            KeyAction::Down => &[DOWN],
            KeyAction::Up => &[UP],
        };
        if code == KEY_HOME {
            // The app never sees this key.
            return if action == KeyAction::Down {
                Ok(())
            } else {
                self.on_main(|env| stack(env).open_home(env))
            };
        }
        let to = window::windows_of(&self.vm).and_then(|w| w.focused());
        for action in actions {
            let key = Key { action: *action, code, meta, repeat: 0, down_time: now, event_time: now };
            self.send_key(to.clone(), key)?;
        }
        Ok(())
    }

    /// Text goes to the editor that has the focus, as from an input method. Without an editor, keys are pressed.
    pub(super) fn text(&self, text: String) -> Result<(), Failure> {
        let strokes = {
            let text = text.clone();
            self.on_main(move |env| {
                if commit(env, &text)? {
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

/// Presses a key for code of the device itself.
pub(crate) fn press_key(env: &Env, code: i32) -> Result<(), Thrown> {
    if code == KEY_HOME {
        return stack(env).open_home(env);
    }
    if let Some(to) = window::windows_of(env.vm()).and_then(|w| w.focused()) {
        let now = env.vm().os().monotonic_nanos() / 1_000_000;
        for action in [DOWN, UP] {
            to.send(InputEvent::Key(Key {
                action,
                code,
                meta: 0,
                repeat: 0,
                down_time: now,
                event_time: now,
            }));
        }
    }
    Ok(())
}

/// Gives a text to the view that has the focus. False if it edits no text.
fn commit(env: &Env, text: &str) -> Result<bool, Thrown> {
    let mut done = false;
    super::views::each_root(env, |root| {
        if done || !env.call::<bool>(root, "hasWindowFocus", "()Z", ())? {
            return Ok(());
        }
        let view: Ref = env.call(root, "findFocus", "()Landroid/view/View;", ())?;
        if view.is_null() || !env.call::<bool>(view, "onCheckIsTextEditor", "()Z", ())? {
            return Ok(());
        }
        let info = env.new_object("android/view/inputmethod/EditorInfo", "()V", ())?;
        let descriptor = "(Landroid/view/inputmethod/EditorInfo;)Landroid/view/inputmethod/InputConnection;";
        let connection: Ref = env.call(view, "onCreateInputConnection", descriptor, (info,))?;
        if !connection.is_null() {
            let text = env.new_string(text)?;
            done = env.call(connection, "commitText", "(Ljava/lang/CharSequence;I)Z", (text, 1))?;
        }
        Ok(())
    })?;
    Ok(done)
}
