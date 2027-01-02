//! The sensors of the device, and the thread that reads them for those who listen.
//!
//! Java code and machine code have their own queues, and both get their values from here. They come as often as the app has asked
//! for while somebody tilts the device, and in the first moment of each listener, because games take some values for the position
//! in which they are held. A device that lies still says the same again and again on a phone. Here it says nothing then, so that
//! an app with nothing to do can rest.

mod kinds;
mod values;

use std::sync::{Arc, Weak};
use std::time::Duration;

use bareapk_control::{Phone, phone};
use bareapk_os::Os;
use bareapk_vm::Vm;
use parking_lot::{Condvar, Mutex};

use crate::motion::Sample;
use crate::session::Session;
pub(crate) use kinds::Mode;
use kinds::{KINDS, Kind, OF_MAKERS};
pub(crate) use values::MOST as MOST_VALUES;

/// One sensor, as both sides describe it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Sensor {
    pub name: String,
    pub vendor: String,
    pub version: i32,
    /// `Sensor.TYPE_*`.
    pub kind: i32,
    pub string_kind: String,
    pub mode: Mode,
    pub wakes: bool,
    pub range: f32,
    pub resolution: f32,
    /// Milliamperes.
    pub power: f32,
    /// Microseconds between two values, at least and at most.
    pub delays: (i32, i32),
    pub permission: Option<&'static str>,
    /// How many values an event has.
    count: usize,
    /// What it says while nobody moves the phone. None for what follows from that.
    rest: Option<Vec<f32>>,
    /// The size of small changes at rest.
    noise: f32,
}

const VENDOR: &str = "BareAPK";
/// Microseconds between two values, at least and at most.
const LEAST_DELAY: i32 = 10_000;
const MOST_DELAY: i32 = 1_000_000;

impl Sensor {
    /// The same for a controller.
    fn to_phone(&self) -> phone::Sensor {
        phone::Sensor {
            kind: self.string_kind.clone(),
            name: self.name.clone(),
            vendor: Some(self.vendor.clone()),
            version: u64::try_from(self.version).ok(),
            range: Some(self.range.into()),
            resolution: Some(self.resolution.into()),
            power_ma: Some(self.power.into()),
            min_delay_us: u64::try_from(self.delays.0).ok(),
            max_delay_us: u64::try_from(self.delays.1).ok(),
            is_wake_up: Some(self.wakes),
            values: self.rest.as_ref().map(|all| all.iter().map(|v| f64::from(*v)).collect()),
            noise: Some(self.noise.into()),
        }
    }

    /// One of the three that a device has when nobody says anything about its sensors.
    fn usual(name: &str, kind: &Kind, vendor: &str) -> Self {
        Self {
            name: name.to_owned(),
            vendor: vendor.to_owned(),
            version: 1,
            kind: kind.number,
            string_kind: kind.full_name(),
            mode: kind.mode,
            wakes: kind.wakes,
            range: kind.range,
            resolution: kind.resolution,
            power: 0.1,
            delays: (LEAST_DELAY, MOST_DELAY),
            permission: kind.permission(),
            count: kind.count,
            rest: None,
            noise: 0.0,
        }
    }

    /// A sensor of a phone. `at` is its place, which gives a kind of the maker its number.
    fn of_phone(own: &phone::Sensor, at: usize, maker: &str) -> Self {
        let kind = kinds::by_name(&own.kind);
        let mode = kind.map_or(Mode::OnChange, |k| k.mode);
        // One that speaks only when something changes has no speed of its own.
        let usual = if mode == Mode::Continuous { (LEAST_DELAY, MOST_DELAY) } else { (0, 0) };
        let delay =
            |own: Option<u64>, usual: i32| own.map_or(usual, |v| i32::try_from(v).unwrap_or(i32::MAX));
        let number = |own: Option<f64>, usual: f32| own.map_or(usual, |v| v as f32);
        let given = own.values.as_ref().map(|all| all.iter().map(|v| *v as f32).collect::<Vec<_>>());
        let usual_rest = || kind.filter(|k| !k.rest.is_empty()).map(|k| k.rest.to_vec());
        let rest = given.or_else(usual_rest).or_else(|| kind.is_none().then(|| vec![0.0]));
        Self {
            name: own.name.clone(),
            vendor: own.vendor.clone().unwrap_or_else(|| maker.to_owned()),
            version: own.version.map_or(1, |v| i32::try_from(v).unwrap_or(i32::MAX)),
            kind: kind.map_or(OF_MAKERS + at as i32, |k| k.number),
            string_kind: own.kind.clone(),
            mode,
            wakes: own.is_wake_up.unwrap_or(kind.is_some_and(|k| k.wakes)),
            range: number(own.range, kind.map_or(1.0, |k| k.range)),
            resolution: number(own.resolution, kind.map_or(1.0, |k| k.resolution)),
            power: number(own.power_ma, 0.1),
            delays: (delay(own.min_delay_us, usual.0), delay(own.max_delay_us, usual.1)),
            permission: kind.and_then(Kind::permission),
            count: kind.map_or(rest.as_ref().map_or(1, Vec::len), |k| k.count),
            rest,
            noise: number(own.noise, 0.0),
        }
    }

    /// `Sensor.mFlags`: whether it wakes the phone, and when it speaks.
    pub fn flags(&self) -> i32 {
        i32::from(self.wakes) | (self.mode as i32) << 1
    }

    /// If it never stops, as on a phone where no value stays the same.
    fn is_restless(&self) -> bool {
        self.mode == Mode::Continuous && self.noise > 0.0
    }

    /// Its values at one moment. `chance` gives numbers from -1 to 1.
    fn values(&self, sample: &Sample, is_moved: bool, mut chance: impl FnMut() -> f32) -> [f32; MOST_VALUES] {
        let felt = values::felt(self.kind, sample);
        // Somebody who moves the phone wins over what it says at rest. Nobody can move the light.
        let rest = self.rest.as_ref().filter(|_| !is_moved || felt.is_none());
        let mut all = match (rest, felt) {
            (Some(rest), _) => {
                let mut all = [0.0; MOST_VALUES];
                all.iter_mut().zip(rest).take(self.count).for_each(|(to, from)| *to = *from);
                all
            }
            (None, felt) => felt.unwrap_or_default(),
        };
        if self.noise > 0.0 {
            // What comes after the three directions says how good they are.
            all.iter_mut().take(self.count.min(3)).for_each(|v| *v += self.noise * chance());
        }
        all
    }
}

/// What apps ask `PackageManager` for, by the kind of the sensor that gives it.
const FEATURES: [(i32, &str); 12] = [
    (1, "accelerometer"),
    (2, "compass"),
    (4, "gyroscope"),
    (5, "light"),
    (6, "barometer"),
    (8, "proximity"),
    (12, "relative_humidity"),
    (13, "ambient_temperature"),
    (18, "stepdetector"),
    (19, "stepcounter"),
    (21, "heartrate"),
    (36, "hinge_angle"),
];

/// The names of what the sensors can do, such as `android.hardware.sensor.compass`.
pub(crate) fn features(all: &[Sensor]) -> impl Iterator<Item = String> {
    let has = |kind: i32| all.iter().any(|sensor| sensor.kind == kind);
    let own = FEATURES.into_iter().filter(move |(kind, _)| has(*kind));
    own.map(|(_, name)| feature_of(name)).collect::<Vec<_>>().into_iter()
}

fn feature_of(name: &str) -> String {
    format!("android.hardware.sensor.{name}")
}

/// The names for all kinds of sensors that have one.
pub(crate) fn feature_names() -> impl Iterator<Item = String> {
    FEATURES.into_iter().map(|(_, name)| feature_of(name))
}

/// The sensors of a device, in the order of their handles, which count from 1.
pub(crate) type Sensors = Arc<[Sensor]>;

/// The sensors of a phone.
pub(crate) fn make(phone: &Phone) -> Sensors {
    let maker = phone.identity.manufacturer.as_deref().or(phone.identity.brand.as_deref());
    let maker = maker.unwrap_or(if *phone == Phone::default() { VENDOR } else { "AOSP" });
    if let Some(own) = &phone.sensors {
        return own.iter().enumerate().map(|(at, sensor)| Sensor::of_phone(sensor, at, maker)).collect();
    }
    [("Accelerometer", 1), ("Gyroscope", 4), ("Gravity", 9)]
        .into_iter()
        .filter_map(|(name, number)| Some((name, KINDS.iter().find(|k| k.number == number)?)))
        .map(|(name, kind)| Sensor::usual(name, kind, maker))
        .collect()
}

/// The sensors that the app sees now.
pub(crate) fn all(vm: &Vm) -> Sensors {
    hub(vm).map_or_else(|| make(&Phone::default()), |hub| hub.sensors())
}

/// The same as the option `device` has them.
pub(crate) fn of_phone(vm: &Vm) -> Vec<phone::Sensor> {
    all(vm).iter().map(Sensor::to_phone).collect()
}

pub(crate) fn at(all: &[Sensor], handle: i32) -> Option<&Sensor> {
    usize::try_from(handle).ok().and_then(|h| all.get(h.checked_sub(1)?))
}

/// The handle of the sensor that an app gets for a kind: the first one that fits.
pub(crate) fn handle_of(all: &[Sensor], kind: i32, wakes: Option<bool>) -> Option<i32> {
    let usually_wakes = KINDS.iter().find(|k| k.number == kind).is_some_and(|k| k.wakes);
    let wakes = wakes.unwrap_or(usually_wakes);
    all.iter().position(|s| s.kind == kind && s.wakes == wakes).map(|at| at as i32 + 1)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Event {
    pub handle: i32,
    /// `Sensor.TYPE_*`.
    pub kind: i32,
    /// Time of the clock of the system in nanoseconds.
    pub time: i64,
    pub values: [f32; MOST_VALUES],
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
    /// The sensors of a phone, which stay the same until somebody changes it.
    known: Mutex<Option<(Arc<Phone>, Sensors)>>,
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

/// No app gets values more often, in microseconds.
const LEAST_PERIOD: i32 = 1000;
/// Nanoseconds after its start in which a listener gets values from a device that lies still.
const BEGIN: i64 = 500_000_000;

/// The hub of a runtime. That of a test has no device.
fn hub(vm: &Vm) -> Option<Arc<Hub>> {
    let make = || {
        Slot(crate::session::of(vm).map(|session| {
            let os = vm.os().clone();
            Arc::new(Hub {
                os,
                session,
                wishes: Mutex::default(),
                changed: Condvar::new(),
                known: Mutex::default(),
            })
        }))
    };
    vm.extension_or(make).0.clone()
}

fn is_same(a: &Weak<dyn Listener>, b: &Arc<dyn Listener>) -> bool {
    std::ptr::addr_eq(a.as_ptr(), Arc::as_ptr(b))
}

/// Turns a sensor on for a queue, or changes its speed. False when there is no such sensor, and when the app may not hear it.
pub(crate) fn listen(vm: &Vm, listener: &Arc<dyn Listener>, handle: i32, period_us: i32) -> bool {
    let Some(hub) = hub(vm) else { return false };
    let all = hub.sensors();
    let Some(sensor) = at(&all, handle) else { return false };
    if sensor.permission.is_some_and(|permission| !hub.session.may(permission)) {
        return false;
    }
    let least = sensor.delays.0.max(LEAST_PERIOD);
    let period = i64::from(period_us.min(MOST_DELAY).max(least)) * 1000;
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

/// Tells a listener of web pages about each movement: by the accelerometer, the gyroscope and the sensor for gravity, one after the
/// other. Most pages do not care, so there is no thread for it before the first movement. Gives the kinds of those that the phone has.
pub(crate) fn follow(vm: &Vm, listener: &Arc<dyn Listener>) -> Vec<i32> {
    const PERIOD: i64 = 33_000_000;
    let Some(hub) = hub(vm) else { return Vec::new() };
    let sensors = hub.sensors();
    let mut kinds = Vec::new();
    let mut wishes = hub.wishes.lock();
    let now = hub.os.monotonic_nanos();
    for kind in [1, 4, 9] {
        let Some(handle) = handle_of(&sensors, kind, None) else { continue };
        kinds.push(kind);
        let listener = Arc::downgrade(listener);
        wishes.all.push(Wish {
            listener,
            handle,
            began: i64::MIN / 2,
            period: PERIOD,
            next: 0,
            last: now,
            is_page: true,
        });
    }
    kinds
}

/// Tells everybody at once that the device moves.
pub(crate) fn moved(vm: &Vm) {
    wake(vm, |sensor| sensor.mode == Mode::Continuous);
}

/// The sensors of the phone say something else.
pub(crate) fn changed(vm: &Vm) {
    wake(vm, |_| true);
}

fn wake(vm: &Vm, which: impl Fn(&Sensor) -> bool) {
    let Some(hub) = hub(vm) else { return };
    let sensors = hub.sensors();
    let mut wishes = hub.wishes.lock();
    wishes.all.iter_mut().filter(|w| at(&sensors, w.handle).is_some_and(&which)).for_each(|w| w.next = 0);
    if !wishes.all.is_empty() {
        hub.start(&mut wishes);
    }
    hub.changed.notify_all();
}

/// Numbers from -1 to 1 that nobody foresees. They need no better source.
struct Chance(u32);

impl Chance {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / (u32::MAX / 2) as f32 - 1.0
    }
}

impl Hub {
    fn start(self: &Arc<Self>, wishes: &mut Wishes) {
        if !wishes.has_thread {
            let own = self.clone();
            wishes.has_thread = bareapk_mem::spawn("sensors", bareapk_mem::STACK, move || own.run()).is_ok();
        }
    }

    fn sensors(&self) -> Sensors {
        let phone = self.session.device.phone();
        let mut known = self.known.lock();
        match &*known {
            Some((of, sensors)) if Arc::ptr_eq(of, &phone) => sensors.clone(),
            _ => {
                let sensors = make(&phone);
                *known = Some((phone, sensors.clone()));
                sensors
            }
        }
    }

    fn run(&self) {
        let motion = &self.session.device.motion;
        let mut chance = Chance(self.os.monotonic_nanos() as u32 | 1);
        let mut wishes = self.wishes.lock();
        while !wishes.has_ended {
            wishes.all.retain(|w| w.listener.strong_count() > 0);
            let (now, sensors) = (self.os.monotonic_nanos(), self.sensors());
            let is_used = motion.is_used(now);
            let hears = |w: &Wish| match at(&sensors, w.handle) {
                Some(s) if s.mode == Mode::Continuous => {
                    is_used || (s.is_restless() && !w.is_page) || now - w.began < BEGIN
                }
                // It has said its value, until there is another one.
                Some(s) => s.mode == Mode::OnChange && w.next == 0,
                None => false,
            };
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
                    let Some(sensor) = at(&sensors, handle) else { continue };
                    let sample = motion.sample_since(last, now, rotation);
                    let values = sensor.values(&sample, is_used, || chance.next());
                    listener.hear(Event { handle, kind: sensor.kind, time: now, values });
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::motion::{GRAVITY, Motion, Tilt};

    fn of(json: serde_json::Value) -> Sensors {
        make(&Phone::read(&json).unwrap())
    }

    #[test]
    fn a_device_has_three_sensors() {
        let all = make(&Phone::default());
        assert!(at(&all, 0).is_none() && at(&all, 4).is_none() && at(&all, -1).is_none());
        for kind in [1, 4, 9] {
            let handle = handle_of(&all, kind, None).unwrap();
            assert_eq!(at(&all, handle).unwrap().kind, kind);
        }
        assert!(handle_of(&all, 2, None).is_none());
        assert!(all.iter().all(|s| s.vendor == VENDOR && s.delays == (LEAST_DELAY, MOST_DELAY)));
        // The phone of somebody else has no name of this program in it.
        let named = of(json!({ "identity": { "manufacturer": "Example" } }));
        assert!(named.len() == 3 && named.iter().all(|s| s.vendor == "Example"));
    }

    #[test]
    fn a_phone_has_its_own() {
        let all = of(json!({ "sensors": [
            { "type": "android.sensor.proximity", "name": "Near", "vendor": "A", "values": [0] },
            { "type": "android.sensor.accelerometer", "name": "Fast", "min_delay_us": 2000, "noise": 0.02, "values": [0.1, 0.2, 9.7] },
            { "type": "com.example.sensor.tap", "name": "Tap" },
            { "type": "android.sensor.step_counter", "name": "Steps", "is_wake_up": true }
        ] }));
        assert_eq!(all.iter().map(|s| s.kind).collect::<Vec<_>>(), [8, 1, OF_MAKERS + 2, 19]);
        assert_eq!((all[0].flags(), all[1].flags(), all[3].flags()), (3, 0, 3));
        assert_eq!((all[1].delays, all[0].delays), ((2000, MOST_DELAY), (0, 0)));
        // Without a word the app gets the one that wakes the phone for proximity, and the other one for steps.
        assert_eq!((handle_of(&all, 8, None), handle_of(&all, 19, None)), (Some(1), None));
        assert_eq!(handle_of(&all, 19, Some(true)), Some(4));
        assert!(all[3].permission.is_some() && all[1].is_restless() && !all[0].is_restless());
    }

    #[test]
    fn values_come_from_the_phone_until_somebody_moves_it() {
        let all = of(json!({ "sensors": [
            { "type": "android.sensor.accelerometer", "name": "a", "values": [0.1, 0.2, 9.7] },
            { "type": "android.sensor.light", "name": "l" }
        ] }));
        let motion = Motion::default();
        let value = |at: usize, sample: &Sample, moved| all[at].values(sample, moved, || 0.0)[..3].to_vec();
        let still = motion.sample(5, 0);
        assert_eq!(
            (value(0, &still, false), value(1, &still, false)),
            (vec![0.1, 0.2, 9.7], vec![200.0, 0.0, 0.0])
        );
        motion.tilt(Tilt { right: 90.0, forward: 0.0 }, 1);
        let moved = motion.sample(10_000_000_000, 0);
        assert!((value(0, &moved, true)[0] + GRAVITY).abs() < 1e-3);
        assert_eq!(value(1, &moved, true)[0], 200.0);
    }

    #[test]
    fn small_changes_stay_small() {
        let mut chance = Chance(7);
        let all: Vec<f32> = (0..1000).map(|_| chance.next()).collect();
        assert!(all.iter().all(|v| (-1.0..=1.0).contains(v)));
        assert!(all.iter().sum::<f32>().abs() < 100.0 && all.iter().any(|v| *v > 0.9));
    }
}
