//! The sensors of the device, and the thread that reads them for those who listen.
//!
//! Java code and machine code have their own queues, and both get their values from here. They come as often as the app has asked
//! for while somebody tilts the device, and in the first moment of each listener, because games take some values for the position
//! in which they are held. A device that lies still says the same again and again on a phone. Here it says nothing then, so that
//! an app with nothing to do can rest.

use std::sync::{Arc, Weak};
use std::time::Duration;

use bareapk_os::Os;
use bareapk_vm::Vm;
use parking_lot::{Condvar, Mutex};

use crate::motion::GRAVITY;
use crate::session::Session;

/// One sensor, as both sides describe it.
pub(crate) struct Sensor {
    pub name: &'static str,
    /// `Sensor.TYPE_*`.
    pub kind: i32,
    pub string_kind: &'static str,
    pub range: f32,
    pub resolution: f32,
    /// Milliamperes.
    pub power: f32,
}

pub(crate) const VENDOR: &str = "BareAPK";
/// Microseconds between two values, at most and at least.
pub(crate) const LEAST_DELAY: i32 = 10_000;
pub(crate) const MOST_DELAY: i32 = 1_000_000;

/// The handle of a sensor is its place, counted from 1.
pub(crate) const ALL: [Sensor; 3] = [
    Sensor {
        name: "Accelerometer",
        kind: 1,
        string_kind: "android.sensor.accelerometer",
        range: 4.0 * GRAVITY,
        resolution: 0.001,
        power: 0.1,
    },
    Sensor {
        name: "Gyroscope",
        kind: 4,
        string_kind: "android.sensor.gyroscope",
        range: 34.9,
        resolution: 0.001,
        power: 0.1,
    },
    Sensor {
        name: "Gravity",
        kind: 9,
        string_kind: "android.sensor.gravity",
        range: GRAVITY,
        resolution: 0.001,
        power: 0.1,
    },
];

pub(crate) fn sensor(handle: i32) -> Option<&'static Sensor> {
    usize::try_from(handle).ok().and_then(|h| ALL.get(h.checked_sub(1)?))
}

/// The handle of the first sensor of a kind.
pub(crate) fn handle_of(kind: i32) -> Option<i32> {
    ALL.iter().position(|s| s.kind == kind).map(|at| at as i32 + 1)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Event {
    pub handle: i32,
    /// Time of the clock of the system in nanoseconds.
    pub time: i64,
    pub values: [f32; 3],
}

/// A queue of the app. It gets its events on the thread of the sensors and must not wait.
pub(crate) trait Listener: Send + Sync {
    fn hear(&self, event: Event);
}

struct Wish {
    listener: Weak<dyn Listener>,
    handle: i32,
    began: i64,
    /// Nanoseconds between two values.
    period: i64,
    next: i64,
    /// The time of the last value, or that of the begin.
    last: i64,
    /// Pages do not say whether they want to know.
    is_page: bool,
}

#[derive(Default)]
struct Wishes {
    all: Vec<Wish>,
    has_thread: bool,
    has_ended: bool,
}

struct Hub {
    os: Arc<Os>,
    session: Arc<Session>,
    wishes: Mutex<Wishes>,
    changed: Condvar,
}

/// Ends the thread together with the runtime.
struct Slot(Option<Arc<Hub>>);

impl Drop for Slot {
    fn drop(&mut self) {
        if let Some(hub) = &self.0 {
            hub.wishes.lock().has_ended = true;
            hub.changed.notify_all();
        }
    }
}

/// Nanoseconds after its start in which a listener gets values from a device that lies still.
const BEGIN: i64 = 500_000_000;

/// The hub of a runtime. That of a test has no device.
fn hub(vm: &Vm) -> Option<Arc<Hub>> {
    let make = || {
        Slot(crate::session::of(vm).map(|session| {
            let os = vm.os().clone();
            Arc::new(Hub { os, session, wishes: Mutex::default(), changed: Condvar::new() })
        }))
    };
    vm.extension_or(make).0.clone()
}

fn is_same(a: &Weak<dyn Listener>, b: &Arc<dyn Listener>) -> bool {
    std::ptr::addr_eq(a.as_ptr(), Arc::as_ptr(b))
}

/// Turns a sensor on for a queue, or changes its speed. False when there is no such sensor.
pub(crate) fn listen(vm: &Vm, listener: &Arc<dyn Listener>, handle: i32, period_us: i32) -> bool {
    let (Some(hub), Some(_)) = (hub(vm), sensor(handle)) else { return false };
    let period = i64::from(period_us.clamp(LEAST_DELAY, MOST_DELAY)) * 1000;
    let mut wishes = hub.wishes.lock();
    wishes.all.retain(|w| w.handle != handle || !is_same(&w.listener, listener));
    // The first value comes at once.
    let began = hub.os.monotonic_nanos();
    let listener = Arc::downgrade(listener);
    wishes.all.push(Wish { listener, handle, began, period, next: 0, last: began, is_page: false });
    hub.start(&mut wishes);
    hub.changed.notify_all();
    wishes.has_thread
}

/// Turns one sensor off for a queue, or all of them.
pub(crate) fn forget(vm: &Vm, listener: &Arc<dyn Listener>, handle: Option<i32>) {
    if let Some(hub) = hub(vm) {
        let fits = |w: &Wish| handle.is_none_or(|h| h == w.handle) && is_same(&w.listener, listener);
        hub.wishes.lock().all.retain(|w| !fits(w));
    }
}

/// True while the app listens to any sensor.
pub(crate) fn are_heard(vm: &Vm) -> bool {
    hub(vm)
        .is_some_and(|hub| hub.wishes.lock().all.iter().any(|w| !w.is_page && w.listener.strong_count() > 0))
}

/// Tells a listener of web pages about each movement, by all sensors one after the other. Most pages do not care, so there is
/// no thread for it before the first movement.
pub(crate) fn follow(vm: &Vm, listener: &Arc<dyn Listener>) {
    const PERIOD: i64 = 33_000_000;
    let Some(hub) = hub(vm) else { return };
    let mut wishes = hub.wishes.lock();
    for handle in 1..=ALL.len() as i32 {
        let listener = Arc::downgrade(listener);
        wishes.all.push(Wish {
            listener,
            handle,
            began: i64::MIN / 2,
            period: PERIOD,
            next: 0,
            last: 0,
            is_page: true,
        });
    }
}

/// Tells everybody at once that the device moves.
pub(crate) fn moved(vm: &Vm) {
    if let Some(hub) = hub(vm) {
        let mut wishes = hub.wishes.lock();
        wishes.all.iter_mut().for_each(|w| w.next = 0);
        if !wishes.all.is_empty() {
            hub.start(&mut wishes);
        }
        hub.changed.notify_all();
    }
}

impl Hub {
    fn start(self: &Arc<Self>, wishes: &mut Wishes) {
        if !wishes.has_thread {
            let own = self.clone();
            wishes.has_thread = bareapk_mem::spawn("sensors", bareapk_mem::STACK, move || own.run()).is_ok();
        }
    }

    fn run(&self) {
        let motion = &self.session.device.motion;
        let mut wishes = self.wishes.lock();
        while !wishes.has_ended {
            wishes.all.retain(|w| w.listener.strong_count() > 0);
            let now = self.os.monotonic_nanos();
            let is_used = motion.is_used(now);
            let hears = |w: &Wish| is_used || now - w.began < BEGIN;
            let Some(first) = wishes.all.iter().filter(|w| hears(w)).map(|w| w.next).min() else {
                self.changed.wait(&mut wishes);
                continue;
            };
            if first > now {
                self.changed.wait_for(&mut wishes, Duration::from_nanos((first - now) as u64));
                continue;
            }
            let mut due = vec![];
            for wish in wishes.all.iter_mut().filter(|w| hears(w) && w.next <= now) {
                // From the time that was meant, so that small delays do not add up. After a longer one it begins again.
                wish.next = if now - wish.next < wish.period { wish.next } else { now } + wish.period;
                let last = std::mem::replace(&mut wish.last, now);
                due.extend(wish.listener.upgrade().map(|l| (l, wish.handle, last)));
            }
            let rotation = self.session.device.state().rotation();
            // A listener can take a lock of the app, and somebody who has it can want to change the list.
            parking_lot::MutexGuard::unlocked(&mut wishes, || {
                for (listener, handle, last) in due {
                    let sample = motion.sample_since(last, now, rotation);
                    let values = match handle {
                        1 => sample.acceleration,
                        2 => sample.turning,
                        _ => sample.gravity,
                    };
                    listener.hear(Event { handle, time: now, values });
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_lead_to_sensors() {
        assert!(sensor(0).is_none() && sensor(4).is_none() && sensor(-1).is_none());
        for kind in [1, 4, 9] {
            let handle = handle_of(kind).unwrap();
            assert_eq!(sensor(handle).unwrap().kind, kind);
        }
        assert!(handle_of(2).is_none());
    }
}
