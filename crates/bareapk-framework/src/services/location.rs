//! `ILocationManager`: the position that a controller sets, for everything that an app can ask for it.
//!
//! As in an emulator, the satellites that the receiver sees fit to the position. Before a controller has set one, the
//! receiver runs and finds nothing.

mod fences;

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use bareapk_control::{Failure, FailureKind};
use bareapk_os::abi::CLOCK_BOOTTIME;
use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::activity::pending::fire;
use super::given::{Audience, Given, unless_gone};
use super::{Context, alarm, satellites};
use crate::java;
use crate::phone::place;
use crate::session::{Session, app_user};

/// The providers of a phone with satellites and a network.
const PASSIVE: &str = "passive";
const NETWORK: &str = "network";
const GPS: &str = "gps";
const FUSED: &str = "fused";
const PROVIDERS: [&str; 4] = [PASSIVE, NETWORK, GPS, FUSED];

const FINE: &str = "android.permission.ACCESS_FINE_LOCATION";
const COARSE: &str = "android.permission.ACCESS_COARSE_LOCATION";

/// The receiver measures once in a second at most.
const FASTEST_MS: i64 = 1000;
/// Whoever asks this soon after a measurement gets it again. Timers of a second can be a little early.
const FRESH_NS: i64 = 500_000_000;
/// `LocationRequest.PASSIVE_INTERVAL`.
const NEVER_MS: i64 = i64::MAX;
/// Meters per second.
const SPEED_ACCURACY: f32 = 0.5;
/// How long `getCurrentLocation` waits for a position.
const PATIENCE_MS: i64 = 30_000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Position {
    pub latitude: f64,
    pub longitude: f64,
    pub altitude: f64,
    /// Radius of the error in metres.
    pub accuracy: f32,
    pub vertical_accuracy: f32,
    /// Metres in a second.
    pub speed: f32,
    /// Degrees from north, when somebody has said it.
    pub bearing: Option<f32>,
}

impl Position {
    /// A phone that stands still.
    pub fn new(latitude: f64, longitude: f64, altitude: f64, accuracy: f32) -> Self {
        // A height is less exact than a place.
        let vertical_accuracy = accuracy * 1.5;
        Self { latitude, longitude, altitude, accuracy, vertical_accuracy, speed: 0.0, bearing: None }
    }

    pub fn check(&self) -> Result<(), Failure> {
        let fits = self.latitude.abs() <= 90.0
            && self.longitude.abs() <= 180.0
            && self.altitude.is_finite()
            && self.accuracy >= 0.0;
        let text = "a position has a latitude from -90 to 90 and a longitude from -180 to 180";
        if fits { Ok(()) } else { Err(Failure::new(FailureKind::InvalidRequest, text)) }
    }

    fn distance(&self, other: &Self) -> f64 {
        meters((self.latitude, self.longitude), (other.latitude, other.longitude))
    }
}

/// Distance between two pairs of latitude and longitude, on a sphere of the size of the earth.
pub(crate) fn meters(from: (f64, f64), to: (f64, f64)) -> f64 {
    const EARTH: f64 = 6_371_008.8;
    let (a, b) = (from.0.to_radians(), to.0.to_radians());
    let half = |angle: f64| (angle / 2.0).sin().powi(2);
    let over = half(b - a) + a.cos() * b.cos() * half((to.1 - from.1).to_radians());
    2.0 * EARTH * over.sqrt().min(1.0).asin()
}

/// Who gets positions.
#[derive(Clone)]
enum Receiver {
    /// `ILocationListener`.
    Listener(Given),
    /// `PendingIntent`.
    Intent(Arc<Global>),
    /// `ILocationCallback`, which wants one position.
    Once(Given),
}

impl Receiver {
    fn get(&self, env: &Env) -> Ref {
        match self {
            Self::Listener(listener) | Self::Once(listener) => listener.get(env),
            Self::Intent(intent) => intent.get(env),
        }
    }

    /// An intent is another object each time, and its class knows which ones are equal.
    fn is(&self, env: &Env, other: &Self) -> Result<bool, Thrown> {
        match (self, other) {
            (Self::Listener(own) | Self::Once(own), Self::Listener(other) | Self::Once(other)) => {
                Ok(own.is(env, other))
            }
            (Self::Intent(own), Self::Intent(other)) => {
                env.call(own.get(env), "equals", "(Ljava/lang/Object;)Z", (other.get(env),))
            }
            _ => Ok(false),
        }
    }
}

#[derive(Clone)]
struct Request {
    /// Timers of a request that is gone find it no more by this.
    number: u64,
    provider: &'static str,
    receiver: Receiver,
    interval_ms: i64,
    distance: f32,
    left: i32,
    /// What it got last, and when by the clock that counts from the start.
    last: Option<(Position, i64)>,
    /// Only the newest timer counts.
    turn: u64,
}

/// One measurement of the receiver. All who listen get the same one, with the same time: apps divide the way between two
/// positions by the time between them.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Fix {
    position: Position,
    /// Milliseconds since 1970.
    time: i64,
    /// Nanoseconds since the start of the device.
    since_start: i64,
    /// When the phone has set out, if it is on its way.
    departure: Option<Instant>,
}

#[derive(Default)]
struct State {
    next: u64,
    fix: Option<Fix>,
    requests: Vec<Request>,
    receiver_runs: bool,
    fences: Vec<fences::Fence>,
    /// A timer looks at the fences of a phone that is on its way.
    follows: bool,
    /// Providers whose positions come from an app that tests with them.
    tested: Vec<String>,
}

impl State {
    /// What the receiver has measured last. It measures again when that is old or somebody has moved.
    fn measure(&mut self, now: Fix) -> Fix {
        let is_same =
            |f: &Fix| f.position == now.position || f.departure.is_some() && f.departure == now.departure;
        let is_fresh = |f: &Fix| is_same(f) && now.since_start - f.since_start < FRESH_NS;
        let fix = self.fix.filter(is_fresh).unwrap_or(now);
        self.fix = Some(fix);
        fix
    }
}

pub(crate) struct Locations {
    session: Arc<Session>,
    state: Mutex<State>,
    /// `IGnssStatusListener`s, and whether each one knows of the first fix.
    watchers: Audience<Arc<AtomicBool>>,
    /// `IGnssNmeaListener`s.
    readers: Audience,
}

#[derive(Default)]
struct Slot(OnceLock<Arc<Locations>>);

fn locations(env: &Env) -> Arc<Locations> {
    let make = || {
        Arc::new(Locations {
            session: crate::session::session(env),
            state: Mutex::default(),
            watchers: Audience::default(),
            readers: Audience::default(),
        })
    };
    env.vm().extension::<Slot>().0.get_or_init(make).clone()
}

/// Tells everybody that a controller has set another position.
pub(crate) fn changed(env: &Env) -> Result<(), Thrown> {
    let all = locations(env);
    let turns: Vec<(u64, u64)> = {
        let mut state = all.state.lock();
        // The next position comes after a whole interval. Two that lie next to each other in time look like a jump.
        state.requests.iter_mut().for_each(|r| r.turn += 1);
        state.requests.iter().map(|r| (r.number, r.turn)).collect()
    };
    turns.into_iter().try_for_each(|(number, turn)| all.tick(env, number, turn))?;
    all.look_at_fences(env)?;
    crate::web::moved(env);
    all.tell_watchers(env)
}

/// Lets an app set the position, if a person has chosen it for that in the options for developers.
fn check_mock(env: &Env) -> Result<(), Thrown> {
    if super::app_ops::app_ops(env).allows(env, "android:mock_location")? {
        return Ok(());
    }
    let (session, uid) = (crate::session::session(env), app_user(env));
    let text = format!("{} from uid {uid} not allowed to perform MOCK_LOCATION", session.app.package());
    Err(env.throw("java/lang/SecurityException", &text))
}

/// The position of a `Location`.
fn read(env: &Env, location: Ref) -> Result<Position, Thrown> {
    let number = |name: &str| env.call::<f64>(location, name, "()D", ());
    let accuracy = env.call(location, "getAccuracy", "()F", ())?;
    Ok(Position::new(number("getLatitude")?, number("getLongitude")?, number("getAltitude")?, accuracy))
}

/// Tells those who wait for positions that a person has switched the location on or off.
pub(crate) fn switched(env: &Env) -> Result<(), Thrown> {
    let all = locations(env);
    let requests = all.state.lock().requests.clone();
    for request in requests {
        let Receiver::Listener(listener) = &request.receiver else { continue };
        let is_on = all.is_enabled(request.provider);
        let name = env.new_string(request.provider)?;
        let text = "(Ljava/lang/String;Z)V";
        unless_gone(env, env.call(listener.get(env), "onProviderEnabledChanged", text, (name, is_on)))?;
    }
    Ok(())
}

fn nobody(_: &Arc<Locations>, _: &Env) {}

/// Names of places come from a server that this device does not have. The app waits for the answer.
fn no_places(env: &Env, listener: Ref) -> Result<(), Thrown> {
    let none = java::list(env, [(); 0], |()| Ok(Ref::NULL))?;
    env.call(listener, "onResults", "(Ljava/lang/String;Ljava/util/List;)V", (Ref::NULL, none))
}

impl Locations {
    fn position(&self) -> Option<Position> {
        place::position(&self.session.device)
    }

    fn is_enabled(&self, provider: &str) -> bool {
        place::is_on(&self.session.device) && place::has_provider(&self.session.device, provider)
    }

    /// The name of a way to find the place. Throws when the phone does not have it.
    fn provider(&self, env: &Env, name: &str) -> Result<&'static str, Thrown> {
        let known = PROVIDERS.into_iter().find(|p| *p == name);
        known
            .filter(|name| place::has_provider(&self.session.device, name) || self.is_tested(name))
            .ok_or_else(|| env.throw_argument(&format!("provider \"{name}\" does not exist")))
    }

    /// In the order in which a phone starts them.
    fn names(&self, env: &Env, only_enabled: bool) -> Result<Ref, Thrown> {
        let device = &self.session.device;
        let fits = |name: &&str| place::has_provider(device, name) && (!only_enabled || place::is_on(device));
        java::list(env, [PASSIVE, NETWORK, FUSED, GPS].into_iter().filter(fits), |name| env.new_string(name))
    }

    fn is_tested(&self, provider: &str) -> bool {
        self.state.lock().tested.iter().any(|t| t == provider)
    }

    /// An app says where the device is.
    fn test(&self, env: &Env, provider: &str, location: Ref) -> Result<(), Thrown> {
        check_mock(env)?;
        if !self.is_tested(provider) {
            return Err(env.throw_argument(&format!("{provider} provider is not a test provider")));
        }
        let position = read(env, location)?;
        // An app that gives a place outside of the earth changes nothing.
        if let Ok(change) = self.session.device.change_phone(&place::simple(&position)) {
            alarm::after(env, 0, move |env| crate::phone::heard(env, &change));
        }
        Ok(())
    }

    /// The exact place or the rough one. A person can take the permission back while the app waits for places.
    fn may_know_a_place(&self) -> bool {
        self.session.may(FINE) || self.session.may(COARSE)
    }

    /// Whether the app may know the exact place. Throws when it may know none.
    fn check_permission(&self, env: &Env) -> Result<(), Thrown> {
        if self.may_know_a_place() {
            return Ok(());
        }
        let uid = app_user(env);
        let text = format!("uid {uid} does not have {COARSE} or {FINE}.");
        Err(env.throw("java/lang/SecurityException", &text))
    }

    /// What the receiver knows now.
    fn fix(&self, env: &Env) -> Result<Option<Fix>, Thrown> {
        let Some(position) = self.position() else { return Ok(None) };
        let time: i64 = env.call_static("java/lang/System", "currentTimeMillis", "()J", ())?;
        let since_start = env.vm().os().clock_gettime(CLOCK_BOOTTIME).unwrap_or_default();
        let departure = place::departure(&self.session.device);
        Ok(Some(self.state.lock().measure(Fix { position, time, since_start, departure })))
    }

    /// A `Location`, or null while there is none.
    fn location(&self, env: &Env, provider: &str) -> Result<Ref, Thrown> {
        let Some(fix) = self.fix(env)? else { return Ok(Ref::NULL) };
        let mut at = fix.position;
        if !self.session.may(FINE) {
            // About 2 km, as a phone does it for an app that may know only the rough place.
            const STEP: f64 = 0.02;
            at.latitude = (at.latitude / STEP).round() * STEP;
            at.longitude = (at.longitude / STEP).round() * STEP;
            at.accuracy = at.accuracy.max(2000.0);
            at.vertical_accuracy = at.accuracy * 1.5;
        }
        let out = env.new_object(
            "android/location/Location",
            "(Ljava/lang/String;)V",
            (env.new_string(provider)?,),
        )?;
        env.call::<()>(out, "setLatitude", "(D)V", (at.latitude,))?;
        env.call::<()>(out, "setLongitude", "(D)V", (at.longitude,))?;
        env.call::<()>(out, "setAltitude", "(D)V", (at.altitude,))?;
        env.call::<()>(out, "setAccuracy", "(F)V", (at.accuracy,))?;
        // A receiver gives these with each position.
        env.call::<()>(out, "setSpeed", "(F)V", (at.speed,))?;
        if let Some(bearing) = at.bearing {
            env.call::<()>(out, "setBearing", "(F)V", (bearing,))?;
        }
        env.call::<()>(out, "setSpeedAccuracyMetersPerSecond", "(F)V", (SPEED_ACCURACY,))?;
        env.call::<()>(out, "setVerticalAccuracyMeters", "(F)V", (at.vertical_accuracy,))?;
        env.call::<()>(out, "setTime", "(J)V", (fix.time,))?;
        env.call::<()>(out, "setElapsedRealtimeNanos", "(J)V", (fix.since_start,))?;
        env.call::<()>(out, "setMock", "(Z)V", (self.is_tested(provider),))?;
        Ok(out)
    }

    fn request(&self, env: &Env, name: &str, request: Ref, receiver: Receiver) -> Result<(), Thrown> {
        self.check_permission(env)?;
        let provider = self.provider(env, name)?;
        let once = matches!(receiver, Receiver::Once(_));
        let interval: i64 = env.call(request, "getIntervalMillis", "()J", ())?;
        // One listener can hear of several providers. The same one for the same provider takes the place of its last request.
        self.remove(env, &receiver, Some(provider))?;
        let number = {
            let mut state = self.state.lock();
            state.next += 1;
            let number = state.next;
            state.requests.push(Request {
                number,
                provider,
                receiver,
                interval_ms: if interval == NEVER_MS { NEVER_MS } else { interval.max(FASTEST_MS) },
                distance: env.call(request, "getMinUpdateDistanceMeters", "()F", ())?,
                left: if once { 1 } else { env.call(request, "getMaxUpdates", "()I", ())? },
                last: None,
                turn: 0,
            });
            number
        };
        self.receiver_changed(env)?;
        if once && self.position().is_none() {
            alarm::after(env, PATIENCE_MS, move |env| locations(env).give_up(env, number));
            return Ok(());
        }
        // A phone never calls a listener before the method that adds it has returned.
        alarm::after(env, 0, move |env| {
            let locations = locations(env);
            locations.tick(env, number, 0)?;
            locations.tell_watchers(env)
        });
        Ok(())
    }

    /// Delivers a position and asks for the next time.
    fn tick(&self, env: &Env, number: u64, turn: u64) -> Result<(), Thrown> {
        let interval = {
            let state = self.state.lock();
            let request = state.requests.iter().find(|r| r.number == number && r.turn == turn);
            let Some(request) = request else { return Ok(()) };
            request.interval_ms
        };
        self.deliver(env, number)?;
        if interval != NEVER_MS {
            alarm::after(env, interval, move |env| {
                let locations = locations(env);
                locations.tick(env, number, turn)?;
                locations.tell_watchers(env)
            });
        }
        Ok(())
    }

    fn deliver(&self, env: &Env, number: u64) -> Result<(), Thrown> {
        let Some(position) = self.position().filter(|_| self.may_know_a_place()) else { return Ok(()) };
        let now = env.vm().os().clock_gettime(CLOCK_BOOTTIME).unwrap_or_default() / 1_000_000;
        let request = {
            let mut state = self.state.lock();
            let Some(at) = state.requests.iter().position(|r| r.number == number) else { return Ok(()) };
            let request = &mut state.requests[at];
            if let Some((last, time)) = request.last {
                // The news of a new place can come after the first look at it. As on a phone, a tenth of the interval may miss.
                let is_too_soon = last == position && now - time < request.interval_ms / 10 * 9;
                if is_too_soon || last.distance(&position) < f64::from(request.distance) {
                    return Ok(());
                }
            }
            request.last = Some((position, now));
            request.left = request.left.saturating_sub(1);
            if request.left == 0 { state.requests.remove(at) } else { request.clone() }
        };
        let location = self.location(env, request.provider)?;
        match &request.receiver {
            Receiver::Listener(listener) => {
                let list = java::list(env, [location], Ok)?;
                let text = "(Ljava/util/List;Landroid/os/IRemoteCallback;)V";
                let result = env.call(listener.get(env), "onLocationChanged", text, (list, Ref::NULL));
                unless_gone(env, result)?;
            }
            Receiver::Once(callback) => {
                let text = "(Landroid/location/Location;)V";
                unless_gone(env, env.call(callback.get(env), "onLocation", text, (location,)))?;
            }
            Receiver::Intent(intent) => fire(env, intent.get(env), |extras| {
                let types = "(Ljava/lang/String;Landroid/os/Parcelable;)Landroid/content/Intent;";
                // `LocationManager.KEY_LOCATION_CHANGED`.
                env.call::<Ref>(extras, "putExtra", types, (env.new_string("location")?, location)).map(drop)
            })?,
        }
        if request.left == 0 { self.receiver_changed(env) } else { Ok(()) }
    }

    /// Ends the wait of `getCurrentLocation` without a position.
    fn give_up(&self, env: &Env, number: u64) -> Result<(), Thrown> {
        let request = {
            let mut state = self.state.lock();
            let Some(at) = state.requests.iter().position(|r| r.number == number) else { return Ok(()) };
            state.requests.remove(at)
        };
        let text = "(Landroid/location/Location;)V";
        unless_gone(env, env.call(request.receiver.get(env), "onLocation", text, (Ref::NULL,)))?;
        self.receiver_changed(env)
    }

    /// Forgets the requests of a receiver, all of them or those to one provider.
    fn remove(&self, env: &Env, receiver: &Receiver, only: Option<&str>) -> Result<(), Thrown> {
        let requests = self.state.lock().requests.clone();
        for request in requests.into_iter().filter(|r| only.is_none_or(|provider| r.provider == provider)) {
            if request.receiver.is(env, receiver)? {
                self.state.lock().requests.retain(|r| r.number != request.number);
            }
        }
        self.receiver_changed(env)
    }

    /// Starts the receiver for satellites when somebody needs it, and stops it after the last one.
    fn receiver_changed(&self, env: &Env) -> Result<(), Thrown> {
        let needed = {
            let mut state = self.state.lock();
            let needed = state.requests.iter().any(|r| matches!(r.provider, GPS | FUSED));
            if state.receiver_runs == needed {
                return Ok(());
            }
            state.receiver_runs = needed;
            needed
        };
        let name = if needed { "onGnssStarted" } else { "onGnssStopped" };
        self.watchers.with(|_| true).iter().try_for_each(|(watcher, knows)| {
            knows.store(false, Relaxed);
            watcher.tell(env, |watcher| env.call(watcher, name, "()V", ()))
        })
    }

    /// Only an app that may know the exact place gets anything from the receiver itself.
    fn check_receiver(&self, env: &Env) -> Result<(), Thrown> {
        if self.session.may(FINE) {
            return Ok(());
        }
        let uid = app_user(env);
        Err(env.throw("java/lang/SecurityException", &format!("uid {uid} does not have {FINE}.")))
    }

    fn read(&self, env: &Env, reader: Ref) -> Result<(), Thrown> {
        self.check_receiver(env)?;
        self.readers.add(env, reader, ())
    }

    fn stop_reading(&self, env: &Env, reader: Ref) {
        self.readers.remove(env, reader);
    }

    fn watch(&self, env: &Env, watcher: Ref) -> Result<(), Thrown> {
        self.check_receiver(env)?;
        self.watchers.add(env, watcher, Arc::default())?;
        let runs = self.state.lock().receiver_runs;
        if runs { env.call(watcher, "onGnssStarted", "()V", ()) } else { Ok(()) }
    }

    fn unwatch(&self, env: &Env, watcher: Ref) {
        self.watchers.remove(env, watcher);
    }

    /// Tells about the first fix once, and about the satellites and in the words of the receiver each time.
    fn tell_watchers(&self, env: &Env) -> Result<(), Thrown> {
        let nobody_listens = self.watchers.is_empty() && self.readers.is_empty();
        if nobody_listens || !self.session.may(FINE) || !self.state.lock().receiver_runs {
            return Ok(());
        }
        let Some(fix) = self.fix(env)? else { return Ok(()) };
        let count = place::satellites(&self.session.device);
        if !self.watchers.is_empty() {
            let status = satellites::status(env, count)?;
            for (watcher, knows) in self.watchers.with(|_| true) {
                watcher.tell(env, |watcher| {
                    if !knows.swap(true, Relaxed) {
                        env.call::<()>(watcher, "onFirstFix", "(I)V", (0,))?;
                    }
                    env.call(watcher, "onSvStatusChanged", "(Landroid/location/GnssStatus;)V", (status,))
                })?;
            }
        }
        if !self.readers.is_empty() {
            for text in satellites::sentences(&fix.position, fix.time, count) {
                let text = env.new_string(&text)?;
                let types = "(JLjava/lang/String;)V";
                self.readers
                    .tell(env, |reader| env.call(reader, "onNmeaReceived", types, (fix.time, text)))?;
            }
        }
        Ok(())
    }
}

fn properties(env: &Env, name: &str) -> Result<Ref, Thrown> {
    const CLASS: &str = "android/location/provider/ProviderProperties$Builder";
    let builder = env.new_object(CLASS, "()V", ())?;
    let set = |method: &str| env.call::<Ref>(builder, method, &format!("(Z)L{CLASS};"), (true,)).map(drop);
    if name == GPS {
        set("setHasSatelliteRequirement")?;
        set("setHasAltitudeSupport")?;
    }
    if name == NETWORK {
        set("setHasNetworkRequirement")?;
    }
    env.call(builder, "build", "()Landroid/location/provider/ProviderProperties;", ())
}

type L = Arc<Locations>;

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    context
        .service(locations(env))
        .method("getAllProviders", |l: &L, env: &Env| l.names(env, false))
        .method("getProviders", |l: &L, env: &Env, _criteria: Ref, enabled: bool| l.names(env, enabled))
        .method("getBestProvider", |l: &L, _: &Env, _criteria: Ref, _enabled: bool| {
            let has = |name: &&str| place::has_provider(&l.session.device, name);
            [GPS, NETWORK, PASSIVE].into_iter().find(has).map(str::to_owned)
        })
        .method("hasProvider", |l: &L, _: &Env, name: String| place::has_provider(&l.session.device, &name))
        .method("isProviderEnabledForUser", |l: &L, _: &Env, name: String| l.is_enabled(&name))
        .method("isLocationEnabledForUser", |l: &L, _: &Env, _user: i32| place::is_on(&l.session.device))
        .method("getProviderProperties", |l: &L, env: &Env, name: String| {
            l.provider(env, &name).and_then(|name| properties(env, name))
        })
        .method("getLastLocation", |l: &L, env: &Env, name: String, _request: Ref| {
            l.check_permission(env)?;
            l.location(env, l.provider(env, &name)?)
        })
        .method("getCurrentLocation", |l: &L, env: &Env, name: String, request: Ref, callback: Ref| {
            l.request(env, &name, request, Receiver::Once(Given::new(env, callback)))?;
            Ok::<_, Thrown>(Ref::NULL)
        })
        .method("registerLocationListener", |l: &L, env: &Env, name: String, request: Ref, listener: Ref| {
            l.request(env, &name, request, Receiver::Listener(Given::new(env, listener)))
        })
        .method(
            "registerLocationPendingIntent",
            |l: &L, env: &Env, name: String, request: Ref, intent: Ref| {
                l.request(env, &name, request, Receiver::Intent(Arc::new(env.global(intent))))
            },
        )
        .method("unregisterLocationListener", |l: &L, env: &Env, listener: Ref| {
            l.remove(env, &Receiver::Listener(Given::new(env, listener)), None)
        })
        .method("unregisterLocationPendingIntent", |l: &L, env: &Env, intent: Ref| {
            l.remove(env, &Receiver::Intent(Arc::new(env.global(intent))), None)
        })
        .method("requestListenerFlush", |_: &L, env: &Env, _name: String, listener: Ref, code: i32| {
            env.call::<()>(listener, "onFlushComplete", "(I)V", (code,))
        })
        .method("registerGnssStatusCallback", |l: &L, env: &Env, watcher: Ref| l.watch(env, watcher))
        .method("unregisterGnssStatusCallback", |l: &L, env: &Env, watcher: Ref| l.unwatch(env, watcher))
        .method("registerGnssNmeaCallback", |l: &L, env: &Env, reader: Ref| l.read(env, reader))
        .method("unregisterGnssNmeaCallback", |l: &L, env: &Env, reader: Ref| l.stop_reading(env, reader))
        .method("requestPendingIntentFlush", |_: &L, env: &Env, _name: String, intent: Ref, code: i32| {
            fire(env, intent, |extras| {
                let types = "(Ljava/lang/String;I)Landroid/content/Intent;";
                // `LocationManager.KEY_FLUSH_COMPLETE`.
                env.call::<Ref>(extras, "putExtra", types, (env.new_string("flushComplete")?, code)).map(drop)
            })
        })
        .method("requestGeofence", |l: &L, env: &Env, fence: Ref, intent: Ref| {
            l.add_fence(env, fence, intent)
        })
        .method("removeGeofence", |l: &L, env: &Env, intent: Ref| l.remove_fences(env, intent, |_| true))
        // The receiver has no memory that a command could empty.
        .method("sendExtraCommand", |_: &L, _: &Env| {})
        .method("addTestProvider", |l: &L, env: &Env, name: String| {
            check_mock(env)?;
            if !l.is_tested(&name) {
                l.state.lock().tested.push(name);
            }
            Ok::<_, Thrown>(())
        })
        .method("removeTestProvider", |l: &L, env: &Env, name: String| {
            check_mock(env)?;
            l.state.lock().tested.retain(|t| *t != name);
            Ok::<_, Thrown>(())
        })
        .method("setTestProviderEnabled", |_: &L, env: &Env| check_mock(env))
        .method("setTestProviderLocation", |l: &L, env: &Env, name: String, location: Ref| {
            l.test(env, &name, location)
        })
        .method("geocoderIsPresent", |_: &L, _: &Env| false)
        .method(
            "getFromLocation",
            |_: &L, env: &Env, _: f64, _: f64, _most: i32, _params: Ref, listener: Ref| {
                no_places(env, listener)
            },
        )
        .method(
            "getFromLocationName",
            |_: &L,
             env: &Env,
             _name: Ref,
             _: f64,
             _: f64,
             _: f64,
             _: f64,
             _most: i32,
             _params: Ref,
             listener: Ref| { no_places(env, listener) },
        )
        // As on a phone whose receiver gives no raw data: nobody ever hears something.
        .method("addGnssMeasurementsListener", nobody)
        .method("removeGnssMeasurementsListener", nobody)
        .method("addGnssNavigationMessageListener", nobody)
        .method("removeGnssNavigationMessageListener", nobody)
        .method("addGnssAntennaInfoListener", nobody)
        .method("removeGnssAntennaInfoListener", nobody)
        .method("getGnssAntennaInfos", |_: &L, _: &Env| Ref::NULL)
        // The time of the satellites is that of the last place.
        .method("getGnssTimeMillis", |l: &L, env: &Env| match l.fix(env)? {
            None => Ok(Ref::NULL),
            Some(fix) => {
                env.new_object("android/location/LocationTime", "(JJ)V", (fix.time, fix.since_start))
            }
        })
        .method("getGnssYearOfHardware", |_: &L, _: &Env| 2024)
        .method("getGnssCapabilities", |_: &L, env: &Env| {
            let builder = env.new_object("android/location/GnssCapabilities$Builder", "()V", ())?;
            env.call::<Ref>(builder, "build", "()Landroid/location/GnssCapabilities;", ())
        })
        .build(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_listeners_get_one_fix() {
        let (here, start) = (Position::new(1.0, 2.0, 3.0, 4.0), Instant::now());
        let at = |position, millis: i64| Fix {
            position,
            time: millis,
            since_start: millis * 1_000_000,
            departure: None,
        };
        let mut state = State::default();
        let first = at(here, 7);
        assert_eq!(state.measure(first), first);
        assert_eq!(state.measure(at(here, 8)), first);
        // Somebody has moved.
        let there = at(Position { latitude: 1.5, ..here }, 9);
        assert_eq!(state.measure(there), there);
        // A second later.
        let next = at(there.position, 1008);
        assert_eq!(state.measure(next), next);
        // A phone on its way is at another place each moment.
        let on_its_way = |fix: Fix| Fix { departure: Some(start), ..fix };
        let first = on_its_way(at(here, 2000));
        assert_eq!(state.measure(first), first);
        assert_eq!(state.measure(on_its_way(at(there.position, 2100))), first);
    }

    #[test]
    fn measures_distances() {
        let at = |latitude, longitude| Position::new(latitude, longitude, 0.0, 1.0);
        let paris = at(48.8566, 2.3522);
        let distance = paris.distance(&at(52.52, 13.405));
        assert!((distance - 877_460.0).abs() < 1000.0, "{distance}");
        assert_eq!(paris.distance(&paris), 0.0);
        assert!(
            paris.check().is_ok() && at(91.0, 0.0).check().is_err() && at(0.0, f64::NAN).check().is_err()
        );
    }
}
