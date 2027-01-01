//! Events that Java code sends to the screen itself: tests, and tools that control an app.

use std::sync::Arc;
use std::sync::mpsc::sync_channel;
use std::time::Duration;

use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::Mutex;

use super::activity::{self, stack};
use super::window::{Step, Touched, windows_of};
use crate::natives::view::input::{Channel, InputEvent, key_of};
use crate::natives::view::motion::{self, CURRENT, Motion, axis};

/// `InputEventInjectionSync.WAIT_FOR_FINISHED`.
pub(crate) const WAIT_FOR_FINISH: i32 = 2;
/// After this time an event counts as not handled, as on a device.
const PATIENCE: Duration = Duration::from_secs(5);

/// `InputDevice.SOURCE_CLASS_POINTER`.
const POINTER: i32 = 0x2;
/// `MotionEvent.ACTION_*`.
const ACTION_MASK: i32 = 0xff;
const DOWN: i32 = 0;
const UP: i32 = 1;
const MOVE: i32 = 2;
const CANCEL: i32 = 3;
const OUTSIDE: i32 = 4;
const POINTER_DOWN: i32 = 5;
const POINTER_UP: i32 = 6;
/// `KeyEvent.KEYCODE_HOME`.
const KEY_HOME: i32 = 3;

/// The window that the present gesture belongs to. From the first finger down to the last one up, it gets all events.
#[derive(Default)]
struct Gesture(Mutex<Option<Touched>>);

/// Sends a `MotionEvent` or `KeyEvent` as if it came from the device. Gives false if no window takes it, or if it does not
/// answer in time.
pub(crate) fn inject(env: &Env, event: Ref, mode: i32) -> Result<bool, Thrown> {
    if event.is_null() {
        return Err(env.throw_argument("event must not be null"));
    }
    let is_key = env.is_instance(event, env.find_class("android/view/KeyEvent")?);
    let (to, event) = if is_key {
        let key = key_of(env, event)?;
        if key.code == KEY_HOME {
            // The app never sees this key.
            if key.action == UP {
                stack(env).open_home(env)?;
            }
            return Ok(true);
        }
        activity::touched(env.vm());
        let Some(windows) = windows_of(env.vm()) else { return Ok(false) };
        // Without a window the key waits for the one that comes.
        let Some(to) = windows.focused() else { return Ok(windows.send_key(key)) };
        (to, InputEvent::Key(key))
    } else {
        let event = motion::of_object(env, event)?;
        let gesture = env.vm().extension::<Gesture>();
        let mut held = gesture.0.lock();
        let action = event.action & ACTION_MASK;
        if action == DOWN {
            activity::touched(env.vm());
        }
        let is_later =
            event.source & POINTER != 0 && [MOVE, UP, CANCEL, POINTER_DOWN, POINTER_UP].contains(&action);
        if let Some(windows) = windows_of(env.vm()) {
            if is_later && windows.is_dragging() {
                // The finger does not touch its window any more.
                if let Some(old) = held.take() {
                    let gone = Motion { action: CANCEL, ..event.clone() };
                    old.channel.send(InputEvent::Motion(gone.for_window((old.left, old.top))));
                }
                let step = match action {
                    UP => Step::Up,
                    CANCEL => Step::Cancel,
                    _ => Step::Move,
                };
                let at = |axis| event.axis(axis, 0, CURRENT, true).unwrap_or_default();
                windows.drag_by(env.vm(), step, (at(axis::X), at(axis::Y)));
                return Ok(true);
            }
            if is_later || action == DOWN {
                windows.note_finger(!matches!(action, UP | CANCEL));
            }
        }
        let found = if is_later {
            held.clone()
        } else {
            let at = |axis| event.axis(axis, 0, CURRENT, false).unwrap_or_default();
            let touched = windows_of(env.vm()).map(|w| w.touched(at(axis::X), at(axis::Y)));
            let (window, outside) = touched.unwrap_or_default();
            for other in outside.into_iter().filter(|_| action == DOWN) {
                let event = Motion { action: OUTSIDE, ..event.clone() };
                other.channel.send(InputEvent::Motion(event.for_window((other.left, other.top))));
            }
            window
        };
        if action == DOWN {
            held.clone_from(&found);
        } else if matches!(action, UP | CANCEL) {
            *held = None;
        }
        let Some(to) = found else { return Ok(false) };
        (to.channel, InputEvent::Motion(event.for_window((to.left, to.top))))
    };
    send(env, &to, event, mode)
}

fn send(env: &Env, to: &Arc<Channel>, event: InputEvent, mode: i32) -> Result<bool, Thrown> {
    // The thread of the window cannot wait for itself.
    if mode != WAIT_FOR_FINISH || to.is_here(env) {
        to.send(event);
        return Ok(true);
    }
    let (tell, told) = sync_channel(1);
    to.send_and_tell(event, tell);
    let answer = env.blocking(|| told.recv_timeout(PATIENCE));
    // Without an answer the window went away, and with it the reason to wait.
    Ok(answer != Err(std::sync::mpsc::RecvTimeoutError::Timeout))
}
