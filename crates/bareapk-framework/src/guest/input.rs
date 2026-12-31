//! `AInputQueue`, `AInputEvent`: touches and keys for guest code, and the natives of `android.view.InputQueue`.

use std::collections::VecDeque;
use std::sync::Arc;

use bareapk_native::{Objects, Thread};
use bareapk_os::abi::{EFD_CLOEXEC, EFD_NONBLOCK};
use bareapk_os::{Fd, Os};
use bareapk_vm::{Env, Global, Peer, Ref, Registry, Thrown, Vm};
use parking_lot::Mutex;

use super::{Answer, FAILED, Guest, Library};
use crate::code::GuestWatch;
use crate::natives::os::looper::{self, Looper};
use crate::natives::view::motion::{self, CURRENT, Motion, axis};

/// `AKEY_EVENT_FLAG_PREDISPATCH`: the key comes before the input method has seen it.
const BEFORE_INPUT_METHOD: i32 = 0x2000_0000;
const TYPE_KEY: u64 = 1;
const TYPE_MOTION: u64 = 2;
/// `ALOOPER_EVENT_INPUT`.
const READABLE: i32 = 1;
const NANOS_PER_MS: i64 = 1_000_000;

pub(super) struct Key {
    action: i32,
    flags: i32,
    code: i32,
    scan: i32,
    meta: i32,
    repeat: i32,
    down_time: i64,
    time: i64,
    device: i32,
    source: i32,
}

pub(super) enum Event {
    Key(Key),
    Motion(Motion),
}

/// Events on their way to guest code, with the numbers of the Java side.
///
/// After a key, the next event only comes when the Java side knows that guest code is done with it. A game that looks at the
/// state of the keys once for each picture would never see a key that is up again in the same look.
struct Line<E> {
    events: VecDeque<(i64, E)>,
    /// The key that guest code has.
    key: Option<i64>,
}

impl<E> Default for Line<E> {
    fn default() -> Self {
        Self { events: VecDeque::new(), key: None }
    }
}

impl<E> Line<E> {
    fn is_ready(&self) -> bool {
        self.key.is_none() && !self.events.is_empty()
    }

    fn take(&mut self, is_key: impl Fn(&E) -> bool) -> Option<(i64, E)> {
        let next = if self.key.is_none() { self.events.pop_front() } else { None };
        self.key = self.key.or(next.as_ref().filter(|(_, event)| is_key(event)).map(|(number, _)| *number));
        next
    }

    /// True when another event can be taken now.
    fn is_done(&mut self, number: i64) -> bool {
        let waited = self.key == Some(number);
        if waited {
            self.key = None;
        }
        waited && self.is_ready()
    }
}

/// The Rust side of an `InputQueue`.
pub(crate) struct InputQueue {
    os: Arc<Os>,
    /// The thread of the Java object, and a weak reference to it.
    looper: Arc<Looper>,
    object: Global,
    line: Mutex<Line<Arc<Event>>>,
    /// Can be read while an event can be taken.
    signal: Fd,
    next: std::sync::atomic::AtomicI64,
}

impl Drop for InputQueue {
    fn drop(&mut self) {
        // Nobody else closes it.
        let _ = self.os.close(self.signal);
    }
}

/// Events that guest code works on, by their names, with the numbers of the Java side.
#[derive(Default)]
pub(super) struct Tables {
    events: Objects<Event>,
    numbers: Mutex<Vec<(u64, i64)>>,
}

impl InputQueue {
    fn new(env: &Env, object: Ref, queue: Ref) -> Result<Self, Thrown> {
        let os = env.vm().os().clone();
        let signal = os.eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC);
        let signal = signal.map_err(|e| env.throw_state(&format!("no input queue: {}", e.message())))?;
        Ok(Self {
            looper: looper::of_queue(env, queue)?,
            object: env.global(object),
            line: Mutex::default(),
            next: 1.into(),
            signal,
            os,
        })
    }

    fn send(&self, event: Event) -> i64 {
        let number = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut line = self.line.lock();
        line.events.push_back((number, Arc::new(event)));
        if line.is_ready() {
            self.show();
        }
        number
    }

    fn show(&self) {
        // The only failure is a full counter, and then it can be read anyway.
        let _ = self.os.write(self.signal, &1u64.to_ne_bytes());
    }

    fn take(&self) -> Option<(i64, Arc<Event>)> {
        let mut line = self.line.lock();
        let event = line.take(|event| matches!(**event, Event::Key(_)));
        if !line.is_ready() {
            // Fails when it is empty already.
            let _ = self.os.read(self.signal, &mut [0; 8]);
        }
        event
    }

    /// Tells the Java side that guest code is done with an event.
    fn finish(self: &Arc<Self>, number: i64, handled: bool) {
        let own = self.clone();
        self.looper.post(move |env| {
            {
                let mut line = own.line.lock();
                if line.is_done(number) {
                    own.show();
                }
            }
            let queue: Ref = env.call(own.object.get(env), "get", "()Ljava/lang/Object;", ())?;
            if queue.is_null() {
                return Ok(());
            }
            env.call(queue, "finishInputEvent", "(JZ)V", (number, handled))
        });
    }
}

fn queue(g: &Guest, t: &Thread, name: u64) -> Option<Arc<InputQueue>> {
    Some(Peer::<Arc<InputQueue>>::from_raw_in(&*g.vm()?, g.number_of(t, name))?.clone())
}

fn key_of(env: &Env, event: Ref) -> Result<Key, Thrown> {
    let get = |name: &str| env.field::<i32>(event, name);
    Ok(Key {
        action: get("mAction")?,
        flags: get("mFlags")?,
        code: get("mKeyCode")?,
        scan: get("mScanCode")?,
        meta: get("mMetaState")?,
        repeat: get("mRepeatCount")?,
        device: get("mDeviceId")?,
        source: get("mSource")?,
        down_time: env.call::<i64>(event, "getDownTime", "()J", ())? * NANOS_PER_MS,
        time: env.call::<i64>(event, "getEventTime", "()J", ())? * NANOS_PER_MS,
    })
}

type Q = Peer<Arc<InputQueue>>;

pub(crate) fn register_natives(reg: &mut Registry) {
    reg.class("android/view/InputQueue")
        .method(
            "nativeInit",
            "(Ljava/lang/ref/WeakReference;Landroid/os/MessageQueue;)J",
            |env: &Env, object: Ref, queue: Ref| {
                Ok::<_, Thrown>(Peer::new(env, Arc::new(InputQueue::new(env, object, queue)?)))
            },
        )
        .method("nativeDispose", "(J)V", |_: &Env, queue: Q| queue.free())
        .method(
            "nativeSendKeyEvent",
            "(JLandroid/view/KeyEvent;Z)J",
            |env: &Env, queue: Q, event: Ref, early: bool| {
                let mut key = key_of(env, event)?;
                if early {
                    key.flags |= BEFORE_INPUT_METHOD;
                }
                Ok::<i64, Thrown>(queue.send(Event::Key(key)))
            },
        )
        .method(
            "nativeSendMotionEvent",
            "(JLandroid/view/MotionEvent;)J",
            |env: &Env, queue: Q, event: Ref| {
                Ok::<i64, Thrown>(queue.send(Event::Motion(motion::of_object(env, event)?)))
            },
        );
}

fn attach(g: &Guest, t: &mut Thread) -> Answer {
    let (Some(queue), Some(looper)) = (queue(g, t, t.argument(0)), g.loopers.get(t.argument(1))) else {
        return Ok(0);
    };
    let (function, data) = (t.argument(3), t.argument(4));
    let ident = if function == 0 { t.argument(2) as i32 } else { -2 };
    let watch = GuestWatch { ident, events: READABLE, function, data };
    if let Err(e) = looper.watch_for_guest(queue.signal, watch) {
        t.process().note_missing(format!("AInputQueue_attachLooper: {}", e.message()));
    }
    looper.wake();
    Ok(0)
}

fn detach(g: &Guest, t: &mut Thread) -> Answer {
    let Some(queue) = queue(g, t, t.argument(0)) else { return Ok(0) };
    // The call does not name the looper. A descriptor is only in one.
    let looper = g.vm().and_then(|vm: Arc<Vm>| Looper::of_this_thread(&vm));
    if let Some(looper) = looper {
        let _ = looper.forget(queue.signal);
    }
    Ok(0)
}

fn get_event(g: &Guest, t: &mut Thread) -> Answer {
    let Some((number, event)) = queue(g, t, t.argument(0)).and_then(|q| q.take()) else { return Ok(FAILED) };
    let name = g.input.events.lend(event);
    g.input.numbers.lock().push((name, number));
    Ok(if t.write_address(t.argument(1), name).is_ok() { 0 } else { FAILED })
}

fn finish(g: &Guest, t: &Thread, queue_name: u64, name: u64, handled: bool) {
    let number = {
        let mut numbers = g.input.numbers.lock();
        let at = numbers.iter().position(|(n, _)| *n == name);
        at.map(|at| numbers.swap_remove(at).1)
    };
    g.input.events.release(name);
    if let (Some(number), Some(queue)) = (number, queue(g, t, queue_name)) {
        queue.finish(number, handled);
    }
}

fn before_input_method(g: &Guest, t: &mut Thread) -> Answer {
    let (queue, name) = (t.argument(0), t.argument(1));
    let early = g
        .input
        .events
        .get(name)
        .is_some_and(|e| matches!(&*e, Event::Key(k) if k.flags & BEFORE_INPUT_METHOD != 0));
    if early {
        // The input method gets it now, and then it comes a second time.
        finish(g, t, queue, name, false);
    }
    Ok(early as u64)
}

fn event_from_java(g: &Guest, t: &mut Thread, is_key: bool) -> Answer {
    let handle = t.argument(1);
    let event = g.java(t, |java| {
        let object = java.object(handle).unwrap_or_default();
        if object.is_null() {
            return Ok(None);
        }
        Ok(Some(if is_key {
            Event::Key(key_of(java.env, object)?)
        } else {
            Event::Motion(motion::of_object(java.env, object)?)
        }))
    });
    Ok(event.flatten().map_or(0, |e| g.input.events.lend(Arc::new(e))))
}

fn key(g: &Guest, t: &Thread, f: impl FnOnce(&Key) -> i64) -> Answer {
    Ok(match g.input.events.get(t.argument(0)).as_deref() {
        Some(Event::Key(k)) => f(k) as u64,
        _ => 0,
    })
}

fn motion(g: &Guest, t: &Thread, f: impl FnOnce(&Motion) -> i64) -> Answer {
    Ok(match g.input.events.get(t.argument(0)).as_deref() {
        Some(Event::Motion(m)) => f(m) as u64,
        _ => 0,
    })
}

fn float(g: &Guest, t: &Thread, f: impl FnOnce(&Motion) -> f32) -> f32 {
    match g.input.events.get(t.argument(0)).as_deref() {
        Some(Event::Motion(m)) => f(m),
        _ => 0.0,
    }
}

/// An axis of the pointer in the second argument, now.
fn now(g: &Guest, t: &Thread, axis: usize, raw: bool) -> f32 {
    let pointer = t.argument(1) as usize;
    float(g, t, |m| m.axis(axis, pointer, CURRENT, raw).unwrap_or(0.0))
}

/// The same for an older sample, whose number is the third argument.
fn before(g: &Guest, t: &Thread, axis: usize, raw: bool) -> f32 {
    let (pointer, history) = (t.argument(1) as usize, t.argument(2) as i32);
    float(g, t, |m| m.axis(axis, pointer, history, raw).unwrap_or(0.0))
}

fn register_motion(library: Library) -> Library {
    library
        .functions(&[
            ("AMotionEvent_getAction", |g, t| motion(g, t, |m| m.action.into())),
            ("AMotionEvent_getFlags", |g, t| motion(g, t, |m| m.flags.into())),
            ("AMotionEvent_getMetaState", |g, t| motion(g, t, |m| m.meta.into())),
            ("AMotionEvent_getButtonState", |g, t| motion(g, t, |m| m.buttons.into())),
            ("AMotionEvent_getActionButton", |g, t| motion(g, t, |m| m.action_button.into())),
            ("AMotionEvent_getClassification", |g, t| motion(g, t, |m| m.classification.into())),
            ("AMotionEvent_getEdgeFlags", |g, t| motion(g, t, |m| m.edge_flags.into())),
            ("AMotionEvent_getDownTime", |g, t| motion(g, t, |m| m.down_time)),
            ("AMotionEvent_getEventTime", |g, t| motion(g, t, |m| m.samples.last().map_or(0, |s| s.time))),
            ("AMotionEvent_getPointerCount", |g, t| motion(g, t, |m| m.pointers.len() as i64)),
            ("AMotionEvent_getPointerId", |g, t| {
                let i = t.argument(1) as usize;
                motion(g, t, |m| m.pointers.get(i).map_or(0, |p| p.id.into()))
            }),
            ("AMotionEvent_getToolType", |g, t| {
                let i = t.argument(1) as usize;
                motion(g, t, |m| m.pointers.get(i).map_or(0, |p| p.tool.into()))
            }),
            ("AMotionEvent_getHistorySize", |g, t| {
                motion(g, t, |m| m.samples.len().saturating_sub(1) as i64)
            }),
            ("AMotionEvent_getHistoricalEventTime", |g, t| {
                let i = t.argument(1) as usize;
                motion(g, t, |m| m.samples.get(i).map_or(0, |s| s.time))
            }),
        ])
        .floats(&[
            ("AMotionEvent_getXOffset", |g, t| float(g, t, |m| m.transform[2])),
            ("AMotionEvent_getYOffset", |g, t| float(g, t, |m| m.transform[5])),
            ("AMotionEvent_getXPrecision", |g, t| float(g, t, |m| m.precision.0)),
            ("AMotionEvent_getYPrecision", |g, t| float(g, t, |m| m.precision.1)),
            ("AMotionEvent_getAxisValue", |g, t| {
                let (axis, pointer) = (t.argument(1) as usize, t.argument(2) as usize);
                float(g, t, |m| m.axis(axis, pointer, CURRENT, false).unwrap_or(0.0))
            }),
            ("AMotionEvent_getHistoricalAxisValue", |g, t| {
                let (axis, pointer) = (t.argument(1) as usize, t.argument(2) as usize);
                let history = t.argument(3) as i32;
                float(g, t, |m| m.axis(axis, pointer, history, false).unwrap_or(0.0))
            }),
            ("AMotionEvent_getX", |g, t| now(g, t, axis::X, false)),
            ("AMotionEvent_getY", |g, t| now(g, t, axis::Y, false)),
            ("AMotionEvent_getRawX", |g, t| now(g, t, axis::X, true)),
            ("AMotionEvent_getRawY", |g, t| now(g, t, axis::Y, true)),
            ("AMotionEvent_getPressure", |g, t| now(g, t, axis::PRESSURE, false)),
            ("AMotionEvent_getSize", |g, t| now(g, t, axis::SIZE, false)),
            ("AMotionEvent_getTouchMajor", |g, t| now(g, t, axis::TOUCH_MAJOR, false)),
            ("AMotionEvent_getTouchMinor", |g, t| now(g, t, axis::TOUCH_MINOR, false)),
            ("AMotionEvent_getToolMajor", |g, t| now(g, t, axis::TOOL_MAJOR, false)),
            ("AMotionEvent_getToolMinor", |g, t| now(g, t, axis::TOOL_MINOR, false)),
            ("AMotionEvent_getOrientation", |g, t| now(g, t, axis::ORIENTATION, false)),
            ("AMotionEvent_getHistoricalX", |g, t| before(g, t, axis::X, false)),
            ("AMotionEvent_getHistoricalY", |g, t| before(g, t, axis::Y, false)),
            ("AMotionEvent_getHistoricalRawX", |g, t| before(g, t, axis::X, true)),
            ("AMotionEvent_getHistoricalRawY", |g, t| before(g, t, axis::Y, true)),
            ("AMotionEvent_getHistoricalPressure", |g, t| before(g, t, axis::PRESSURE, false)),
            ("AMotionEvent_getHistoricalSize", |g, t| before(g, t, axis::SIZE, false)),
            ("AMotionEvent_getHistoricalTouchMajor", |g, t| before(g, t, axis::TOUCH_MAJOR, false)),
            ("AMotionEvent_getHistoricalTouchMinor", |g, t| before(g, t, axis::TOUCH_MINOR, false)),
            ("AMotionEvent_getHistoricalToolMajor", |g, t| before(g, t, axis::TOOL_MAJOR, false)),
            ("AMotionEvent_getHistoricalToolMinor", |g, t| before(g, t, axis::TOOL_MINOR, false)),
            ("AMotionEvent_getHistoricalOrientation", |g, t| before(g, t, axis::ORIENTATION, false)),
        ])
}

pub(super) fn register(library: Library) -> Library {
    register_motion(library).functions(&[
        ("AInputQueue_attachLooper", attach),
        ("AInputQueue_detachLooper", detach),
        ("AInputQueue_hasEvents", |g, t| {
            Ok(queue(g, t, t.argument(0)).map_or(FAILED, |q| q.line.lock().is_ready() as u64))
        }),
        ("AInputQueue_getEvent", get_event),
        ("AInputQueue_preDispatchEvent", before_input_method),
        ("AInputQueue_finishEvent", |g, t| {
            finish(g, t, t.argument(0), t.argument(1), t.argument(2) as i32 != 0);
            Ok(0)
        }),
        ("AInputQueue_fromJava", |g, t| {
            let handle = t.argument(1);
            let raw = g.java(t, |java| {
                let object = java.object(handle).unwrap_or_default();
                java.env.field::<i64>(object, "mPtr")
            });
            Ok(g.name_of(t.abi().is_wide(), raw.unwrap_or(0)))
        }),
        ("AInputEvent_getType", |g, t| {
            Ok(match g.input.events.get(t.argument(0)).as_deref() {
                Some(Event::Key(_)) => TYPE_KEY,
                Some(Event::Motion(_)) => TYPE_MOTION,
                None => 0,
            })
        }),
        ("AInputEvent_getDeviceId", |g, t| {
            Ok(match g.input.events.get(t.argument(0)).as_deref() {
                Some(Event::Key(k)) => k.device as u64,
                Some(Event::Motion(m)) => m.device as u64,
                None => 0,
            })
        }),
        ("AInputEvent_getSource", |g, t| {
            Ok(match g.input.events.get(t.argument(0)).as_deref() {
                Some(Event::Key(k)) => k.source as u64,
                Some(Event::Motion(m)) => m.source as u64,
                None => 0,
            })
        }),
        ("AInputEvent_release", |g, t| Ok(g.input.events.release(t.argument(0)) as u64)),
        ("AKeyEvent_fromJava", |g, t| event_from_java(g, t, true)),
        ("AMotionEvent_fromJava", |g, t| event_from_java(g, t, false)),
        ("AKeyEvent_getAction", |g, t| key(g, t, |k| k.action.into())),
        ("AKeyEvent_getFlags", |g, t| key(g, t, |k| (k.flags & !BEFORE_INPUT_METHOD).into())),
        ("AKeyEvent_getKeyCode", |g, t| key(g, t, |k| k.code.into())),
        ("AKeyEvent_getScanCode", |g, t| key(g, t, |k| k.scan.into())),
        ("AKeyEvent_getMetaState", |g, t| key(g, t, |k| k.meta.into())),
        ("AKeyEvent_getRepeatCount", |g, t| key(g, t, |k| k.repeat.into())),
        ("AKeyEvent_getDownTime", |g, t| key(g, t, |k| k.down_time)),
        ("AKeyEvent_getEventTime", |g, t| key(g, t, |k| k.time)),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_stays_down_until_guest_code_is_done_with_it() {
        let mut line = Line::default();
        line.events.extend([(1, "down"), (2, "up"), (3, "touch"), (4, "touch")]);
        let is_key = |event: &&str| *event != "touch";
        assert_eq!(line.take(is_key), Some((1, "down")));
        assert!(!line.is_ready());
        assert_eq!(line.take(is_key), None);
        // The end of another event changes nothing.
        assert!(!line.is_done(7));
        assert!(line.is_done(1));
        assert_eq!(line.take(is_key), Some((2, "up")));
        assert_eq!(line.take(is_key), None);
        assert!(line.is_done(2));
        // Touches do not wait for each other.
        assert_eq!(line.take(is_key), Some((3, "touch")));
        assert_eq!(line.take(is_key), Some((4, "touch")));
        assert_eq!(line.take(is_key), None);
        assert!(!line.is_done(4));
    }
}
