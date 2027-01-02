//! Sensors for machine code: `ASensorManager`, `ASensor` and `ASensorEventQueue`.

use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};

use bareapk_native::{Loan, Objects, Thread, user};
use bareapk_os::abi::{EFD_CLOEXEC, EFD_NONBLOCK};
use bareapk_os::{Fd, Os};
use parking_lot::Mutex;

use super::misc::manager;
use super::{Answer, FAILED, Guest, Library};
use crate::code::GuestWatch;
use crate::natives::os::looper::Looper;
use crate::sensors::{self, Event, Listener, Sensor};

const INVALID: u64 = -22i64 as u64;
/// `ALOOPER_EVENT_INPUT` and `ALOOPER_POLL_CALLBACK`.
const INPUT: i32 = 1;
const CALLBACK: i32 = -2;
/// `sizeof(ASensorEvent)`, which is the version of the structure too.
const EVENT: usize = 104;
/// The queue of an app that does not read keeps the newest events.
const MOST: usize = 64;
/// `ASENSOR_RESOLUTION_INVALID`.
const NO_RESOLUTION: f32 = f32::NAN;

#[derive(Default)]
pub(super) struct Tables {
    /// The sensors of the phone at the first use, each with its handle and its name. They stay the same to the end, because an app
    /// keeps their addresses.
    sensors: Objects<(i32, Sensor)>,
    names: OnceLock<Vec<u64>>,
    list: OnceLock<Loan>,
    queues: Objects<Queue>,
}

impl Tables {
    /// Ends the queues that the app has left.
    pub fn close(&self) {
        drop(self.queues.take_all());
    }
}

struct Queue {
    os: Arc<Os>,
    looper: Arc<Looper>,
    /// Can be read while there are events.
    ready: Fd,
    events: Mutex<VecDeque<Event>>,
}

impl Drop for Queue {
    fn drop(&mut self) {
        let _ = self.looper.forget(self.ready);
        let _ = self.os.close(self.ready);
    }
}

impl Listener for Queue {
    fn hear(&self, event: Event) {
        let mut events = self.events.lock();
        if events.len() == MOST {
            events.pop_front();
        }
        events.push_back(event);
        if events.len() == 1 {
            let _ = self.os.write(self.ready, &1u64.to_ne_bytes());
        }
    }
}

impl Queue {
    fn take(&self, count: usize) -> Vec<Event> {
        let mut events = self.events.lock();
        let count = count.min(events.len());
        let taken = events.drain(..count).collect();
        if events.is_empty() {
            let _ = self.os.read(self.ready, &mut [0; 8]);
        }
        taken
    }
}

fn names(g: &Guest) -> &[u64] {
    g.sensors.names.get_or_init(|| {
        let all = g.vm().map(|vm| sensors::all(&vm));
        let all = (1..).zip(all.iter().flat_map(|all| all.iter().cloned()));
        all.map(|sensor| g.sensors.sensors.lend(Arc::new(sensor))).collect()
    })
}

fn handle(g: &Guest, name: u64) -> Option<i32> {
    g.sensors.sensors.get(name).map(|sensor| sensor.0)
}

/// Answers a question about a sensor.
fn about<T>(g: &Guest, t: &Thread, absent: T, answer: impl FnOnce(&Sensor) -> T) -> T {
    g.sensors.sensors.get(t.argument(0)).map_or(absent, |sensor| answer(&sensor.1))
}

fn text(g: &Guest, t: &Thread, which: impl FnOnce(&Sensor) -> &str) -> Answer {
    Ok(about(g, t, 0, |sensor| g.constant(t, which(sensor))))
}

fn number(g: &Guest, t: &Thread, absent: i32, which: impl FnOnce(&Sensor) -> i32) -> Answer {
    Ok(about(g, t, absent, which) as u64)
}

fn list(g: &Guest, t: &mut Thread) -> Answer {
    let place = t.argument(1);
    if place != 0 {
        let known = match g.sensors.list.get() {
            Some(known) => known,
            None => {
                let words = t.abi().words(names(g));
                let Ok(made) = t.lend(words) else { return Ok(FAILED) };
                g.sensors.list.get_or_init(|| made)
            }
        };
        if t.write_address(place, known.address()).is_err() {
            return Ok(FAILED);
        }
    }
    Ok(names(g).len() as u64)
}

/// None of the sensors comes and goes.
fn no_list(g: &Guest, t: &mut Thread) -> Answer {
    if t.argument(1) != 0 {
        let empty = manager(g, t)?;
        let _ = t.write_address(t.argument(1), empty);
    }
    Ok(0)
}

fn default(g: &Guest, t: &Thread, wakes: Option<bool>) -> Answer {
    let all = g.vm().map(|vm| sensors::all(&vm));
    let handle = all.and_then(|all| sensors::handle_of(&all, t.argument(1) as i32, wakes));
    Ok(handle.and_then(|h| names(g).get(h as usize - 1).copied()).unwrap_or(0))
}

fn create(g: &Guest, t: &mut Thread) -> Answer {
    let Some(looper) = g.loopers.get(t.argument(1)) else { return Ok(0) };
    let (function, data) = (t.argument(3), t.argument(4));
    let ident = if function == 0 { t.argument(2) as i32 } else { CALLBACK };
    let os = t.os().clone();
    let Ok(ready) = os.eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC) else { return Ok(0) };
    let queue = Arc::new(Queue { os, looper, ready, events: Mutex::default() });
    let watch = GuestWatch { ident, events: INPUT, function, data };
    if queue.looper.watch_for_guest(ready, watch).is_err() {
        return Ok(0);
    }
    Ok(g.sensors.queues.lend(queue))
}

fn destroy(g: &Guest, t: &mut Thread) -> Answer {
    let Some(queue) = g.sensors.queues.remove(t.argument(1)) else { return Ok(INVALID) };
    if let Some(vm) = g.vm() {
        sensors::forget(&vm, &(queue as Arc<dyn Listener>), None);
    }
    Ok(0)
}

/// Turns a sensor on. Without a time between two values the app gets as many as there are.
fn listen(g: &Guest, t: &mut Thread, period_us: i32) -> Answer {
    let (queue, handle) = (g.sensors.queues.get(t.argument(0)), handle(g, t.argument(1)));
    let (Some(queue), Some(handle), Some(vm)) = (queue, handle, g.vm()) else { return Ok(INVALID) };
    let is_on = sensors::listen(&vm, &(queue as Arc<dyn Listener>), handle, period_us);
    Ok(if is_on { 0 } else { INVALID })
}

fn disable(g: &Guest, t: &mut Thread) -> Answer {
    let (queue, handle) = (g.sensors.queues.get(t.argument(0)), handle(g, t.argument(1)));
    let (Some(queue), Some(handle), Some(vm)) = (queue, handle, g.vm()) else { return Ok(INVALID) };
    sensors::forget(&vm, &(queue as Arc<dyn Listener>), Some(handle));
    Ok(0)
}

fn has_events(g: &Guest, t: &mut Thread) -> Answer {
    let queue = g.sensors.queues.get(t.argument(0));
    Ok(queue.map_or(INVALID, |q| u64::from(!q.events.lock().is_empty())))
}

fn bytes(event: &Event) -> [u8; EVENT] {
    let mut b = [0; EVENT];
    let words = b.as_chunks_mut::<4>().0;
    for (place, v) in words.iter_mut().zip([EVENT as i32, event.handle, event.kind]) {
        *place = v.to_le_bytes();
    }
    for (place, v) in words[6..].iter_mut().zip(event.values) {
        *place = v.to_le_bytes();
    }
    b[16..24].copy_from_slice(&event.time.to_le_bytes());
    b
}

fn events(g: &Guest, t: &mut Thread) -> Answer {
    let Some(queue) = g.sensors.queues.get(t.argument(0)) else { return Ok(INVALID) };
    let taken = queue.take(t.argument(2) as u32 as usize);
    let all: Vec<u8> = taken.iter().flat_map(bytes).collect();
    Ok(if user::write_bytes(t.argument(1), &all).is_ok() { taken.len() as u64 } else { INVALID })
}

pub(super) fn register(library: Library) -> Library {
    library
        .functions(&[
            ("ASensorManager_getInstance", manager),
            ("ASensorManager_getInstanceForPackage", manager),
            ("ASensorManager_getSensorList", list),
            ("ASensorManager_getDynamicSensorList", no_list),
            ("ASensorManager_getDefaultSensor", |g, t| default(g, t, None)),
            ("ASensorManager_getDefaultSensorEx", |g, t| default(g, t, Some(t.argument(2) as u8 != 0))),
            ("ASensorManager_createEventQueue", create),
            ("ASensorManager_destroyEventQueue", destroy),
            ("ASensorEventQueue_registerSensor", |g, t| listen(g, t, t.argument(2) as i32)),
            ("ASensorEventQueue_enableSensor", |g, t| listen(g, t, 0)),
            ("ASensorEventQueue_setEventRate", |g, t| listen(g, t, t.argument(2) as i32)),
            ("ASensorEventQueue_disableSensor", disable),
            ("ASensorEventQueue_hasEvents", has_events),
            ("ASensorEventQueue_getEvents", events),
            ("ASensorEventQueue_requestAdditionalInfoEvents", |_, _| Ok(0)),
            ("ASensor_getName", |g, t| text(g, t, |s| &s.name)),
            ("ASensor_getVendor", |g, t| text(g, t, |s| &s.vendor)),
            ("ASensor_getStringType", |g, t| text(g, t, |s| &s.string_kind)),
            ("ASensor_getType", |g, t| number(g, t, -1, |s| s.kind)),
            ("ASensor_getHandle", |g, t| Ok(handle(g, t.argument(0)).unwrap_or(0) as u64)),
            ("ASensor_getMinDelay", |g, t| number(g, t, -1, |s| s.delays.0)),
            ("ASensor_getFifoMaxEventCount", |_, _| Ok(0)),
            ("ASensor_getFifoReservedEventCount", |_, _| Ok(0)),
            ("ASensor_getReportingMode", |g, t| number(g, t, -1, |s| s.mode as i32)),
            ("ASensor_isWakeUpSensor", |g, t| number(g, t, 0, |s| s.wakes.into())),
            ("ASensor_isDirectChannelTypeSupported", |_, _| Ok(0)),
            ("ASensor_getHighestDirectReportRateLevel", |_, _| Ok(0)),
        ])
        .floats(&[("ASensor_getResolution", |g, t| about(g, t, NO_RESOLUTION, |s| s.resolution))])
}
