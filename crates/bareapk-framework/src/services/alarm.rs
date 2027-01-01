//! `IAlarmManager`: work at a later time. One thread sleeps until the next alarm and hands it to the main thread.

use std::cell::Cell;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use bareapk_os::abi::{CLOCK_BOOTTIME, CLOCK_REALTIME};
use bareapk_vm::{Env, Global, Ref, Thrown, Vm};
use parking_lot::{Condvar, Mutex};

use super::Context;
use super::activity::broadcasts::{broadcasts, exist};
use super::activity::pending::senders;
use super::given::{Given, binder_of};
use super::idle::is_idle;
use super::needs;
use super::provider::settings;
use crate::natives::os::looper;
use crate::session::{Session, app_user, session};

/// `AlarmManager.RTC_WAKEUP` and `RTC`: the time of the wall. The other types count from the start of the device.
const WALL: [i32; 2] = [0, 1];

type Call = Arc<dyn Fn(&Env) -> Result<(), Thrown> + Send + Sync>;

#[derive(Clone)]
enum Work {
    /// Something that another service does later.
    Call(Call),
    /// The target of a `PendingIntent`, by which two of them are compared.
    Send(Arc<Global>),
    /// `IAlarmListener`.
    Listener(Given),
}

#[derive(Clone)]
struct Alarm {
    number: u64,
    wall: bool,
    /// Milliseconds of its clock.
    time: i64,
    /// Milliseconds between repetitions, or 0.
    interval: i64,
    flags: i32,
    /// `AlarmClockInfo`, for an alarm that a person has set and that others may show.
    clock: Option<Arc<Global>>,
    work: Work,
}

/// `AlarmManager.FLAG_*`. All but the first ones let an alarm come while the device sleeps.
const WAKES_FROM_IDLE: i32 = 1 << 1;
const WHILE_IDLE: i32 = WAKES_FROM_IDLE | 1 << 2 | 1 << 3 | 1 << 5;
/// It comes too, but only after some time since the last one of this kind.
const PRIORITIZED: i32 = 1 << 6;

#[derive(Default)]
struct List {
    alarms: Vec<Alarm>,
    next: u64,
    runs: bool,
    /// When the last prioritized alarm came, by the clock that counts from the start.
    prioritized: Option<i64>,
    /// The number of the alarm that others show as the next one.
    shown: Option<u64>,
}

struct Alarms {
    session: Arc<Session>,
    vm: Weak<Vm>,
    list: Mutex<List>,
    changed: Condvar,
    /// Milliseconds between two prioritized alarms while the device sleeps.
    apart: AtomicI64,
}

#[derive(Default)]
struct Slot(OnceLock<Arc<Alarms>>);

/// `IAlarmCompleteListener`. On a phone its call lets the device sleep again.
#[derive(Default)]
struct Done(Mutex<Option<Arc<Global>>>);

fn done(env: &Env) -> Result<Ref, Thrown> {
    let slot = env.vm().extension::<Done>();
    if let Some(known) = slot.0.lock().clone() {
        return Ok(known.get(env));
    }
    // Only the main thread runs alarms, so nobody else makes the class at the same time.
    const INTERFACE: &str = "android/app/IAlarmCompleteListener";
    let object = crate::services::object(env, "com/android/internal/service/alarm_done", INTERFACE, ())
        .method("alarmComplete", |_: &(), _: &Env| {})
        .build(env)?;
    *slot.0.lock() = Some(Arc::new(env.global(object)));
    Ok(object)
}

/// Runs something on the main thread after some time.
pub(crate) fn after(
    env: &Env,
    millis: i64,
    call: impl Fn(&Env) -> Result<(), Thrown> + Send + Sync + 'static,
) {
    let time = Alarms::now(env.vm(), false) + millis;
    let work = Work::Call(Arc::new(call));
    // The device itself does not sleep.
    alarms(env).add(Alarm {
        number: 0,
        wall: false,
        time,
        interval: 0,
        flags: WAKES_FROM_IDLE,
        clock: None,
        work,
    });
}

/// The device falls asleep or wakes up.
pub(crate) fn look_again(env: &Env) {
    let alarms = alarms(env);
    drop(alarms.list.lock());
    alarms.changed.notify_all();
}

/// `cmd alarm` with these words.
pub(crate) fn command(env: &Env, words: &[String]) -> String {
    match words.first().map(String::as_str) {
        // Testers wait for this number after they have changed a limit.
        Some("get-config-version") => {
            format!("{}\n", settings::of(env.vm()).map_or(0, |settings| settings.config_version()))
        }
        _ => String::new(),
    }
}

/// A limit in milliseconds or a count, which testers can change with `device_config`.
fn limit(env: &Env, name: &str, usual: i64) -> i64 {
    let given = settings::of(env.vm()).and_then(|s| s.get("config", &format!("alarm_manager/{name}")));
    given.and_then(|value| value.parse().ok()).unwrap_or(usual)
}

/// Forgets all alarms of apps. What services of the device do later stays.
pub(crate) fn clear(env: &Env) {
    if let Some(alarms) = env.vm().extension::<Slot>().0.get() {
        alarms.list.lock().alarms.retain(|alarm| matches!(alarm.work, Work::Call(_)));
        alarms.changed.notify_all();
    }
}

fn alarms(env: &Env) -> Arc<Alarms> {
    let make = || {
        let session = crate::session::session(env);
        let alarms = Arc::new(Alarms {
            session: session.clone(),
            vm: Arc::downgrade(env.vm()),
            list: Mutex::default(),
            changed: Condvar::new(),
            apart: AtomicI64::new(APART),
        });
        let own = Arc::downgrade(&alarms);
        session.at_end(move || {
            if let Some(own) = own.upgrade() {
                // The lock makes sure that the thread is either before its look at the session or already waiting.
                drop(own.list.lock());
                own.changed.notify_all();
            }
        });
        alarms
    };
    env.vm().extension::<Slot>().0.get_or_init(make).clone()
}

/// The longest sleep before an alarm by the clock of the wall, which can be set in the meantime.
const MOST_SLEEP: i64 = 60_000;

impl Alarms {
    fn now(vm: &Vm, wall: bool) -> i64 {
        let clock = if wall { CLOCK_REALTIME } else { CLOCK_BOOTTIME };
        vm.os().clock_gettime(clock).unwrap_or_default() / 1_000_000
    }

    /// Hands out alarms until the session ends.
    fn run(&self) {
        loop {
            let Some(vm) = self.vm.upgrade().filter(|_| !self.session.has_ended()) else { return };
            let mut list = self.list.lock();
            let sleeps = is_idle(&vm);
            let since_start = Self::now(&vm, false);
            let quiet = list.prioritized.map_or(0, |last| last + self.apart.load(Relaxed) - since_start);
            // Of several prioritized ones only the first comes.
            let is_free = Cell::new(true);
            let left = |a: &Alarm| {
                let left = a.time.saturating_sub(Self::now(&vm, a.wall));
                match a.flags {
                    _ if !sleeps => left,
                    flags if flags & WHILE_IDLE != 0 => left,
                    flags if flags & PRIORITIZED != 0 => {
                        let left = left.max(quiet);
                        if left <= 0 && !is_free.replace(false) { 1 } else { left }
                    }
                    // This one waits until the device wakes up.
                    _ => i64::MAX,
                }
            };
            let due: Vec<Alarm> = list.alarms.iter().filter(|a| left(a) <= 0).cloned().collect();
            if due.is_empty() {
                let next = list.alarms.iter().map(|a| (left(a), a.wall)).min();
                drop(vm);
                match next {
                    None => self.changed.wait(&mut list),
                    Some((left, wall)) => {
                        let sleep = if wall { left.min(MOST_SLEEP) } else { left };
                        self.changed.wait_for(&mut list, Duration::from_millis(sleep.max(1) as u64));
                    }
                }
                continue;
            }
            let has_clock = due.iter().any(|a| a.clock.is_some());
            let late: Vec<i64> =
                due.iter().map(|a| -(a.time.saturating_sub(Self::now(&vm, a.wall)))).collect();
            for (alarm, late) in due.iter().zip(late) {
                list.alarms.retain(|a| a.number != alarm.number);
                if alarm.flags & PRIORITIZED != 0 {
                    list.prioritized = Some(since_start);
                }
                if alarm.interval > 0 {
                    let mut next = alarm.clone();
                    // Repetitions that were missed count as one.
                    let missed = late.max(0) / alarm.interval;
                    next.time += (missed + 1) * alarm.interval;
                    list.alarms.push(next);
                }
            }
            drop(list);
            if let Some(main) = looper::main(&vm) {
                due.into_iter().for_each(|alarm| main.post(move |env| alarm.work.run(env)));
                if has_clock {
                    main.post(|env| alarms(env).clock_changed(env));
                }
            }
        }
    }

    /// Tells everybody when another alarm that a person has set is the next one.
    fn clock_changed(&self, env: &Env) -> Result<(), Thrown> {
        {
            let mut list = self.list.lock();
            let next = next_clock(&list).map(|alarm| alarm.number);
            if std::mem::replace(&mut list.shown, next) == next {
                return Ok(());
            }
        }
        if !exist(env.vm()) {
            return Ok(());
        }
        broadcasts(env).send_system(env, "android.app.action.NEXT_ALARM_CLOCK_CHANGED", |_| Ok(()))
    }

    /// Adds an alarm, which gets its number here.
    fn add(self: &Arc<Self>, alarm: Alarm) {
        let mut list = self.list.lock();
        list.next += 1;
        let number = list.next;
        list.alarms.push(Alarm { number, ..alarm });
        if !list.runs {
            let own = self.clone();
            // Without a thread the alarm would be lost in silence, and the system is out of memory anyway.
            let thread = bareapk_mem::spawn("alarms", bareapk_mem::STACK, move || own.run());
            list.runs = thread.is_ok();
        }
        self.changed.notify_all();
    }
}

impl Work {
    fn run(&self, env: &Env) -> Result<(), Thrown> {
        match self {
            Work::Call(call) => env.shielded(|| call(env)),
            Work::Send(target) => {
                senders(env).send(env, target.get(env), 0, Ref::NULL, None, Ref::NULL).map(|_| ())
            }
            Work::Listener(listener) => {
                let text = "(Landroid/app/IAlarmCompleteListener;)V";
                env.call(listener.get(env), "doAlarm", text, (done(env)?,))
            }
        }
    }

    /// If this is the work that a caller names by the target of its intent or by the binder of its listener.
    fn is(&self, env: &Env, target: Ref, listener: Ref) -> bool {
        match self {
            Work::Send(own) => !target.is_null() && own.get(env) == target,
            Work::Listener(own) => own.has(env, listener),
            Work::Call(_) => false,
        }
    }
}

/// The first one of the alarms that a person has set.
fn next_clock(list: &List) -> Option<&Alarm> {
    list.alarms.iter().filter(|a| a.clock.is_some()).min_by_key(|a| a.time)
}

/// `IIntentSender` of a `PendingIntent`, or null.
fn target_of(env: &Env, intent: Ref) -> Result<Ref, Thrown> {
    if intent.is_null() {
        return Ok(Ref::NULL);
    }
    env.call(intent, "getTarget", "()Landroid/content/IIntentSender;", ())
}

type A = Arc<Alarms>;

fn remove(alarms: &A, env: &Env, intent: Ref, listener: Ref) -> Result<(), Thrown> {
    let target = target_of(env, intent)?;
    let listener = binder_of(env, listener);
    alarms.list.lock().alarms.retain(|a| !a.work.is(env, target, listener));
    alarms.clock_changed(env)
}

#[allow(clippy::too_many_arguments)] // The interface has them.
fn set(
    alarms: &A,
    env: &Env,
    _package: Ref,
    kind: i32,
    time: i64,
    window: i64,
    interval: i64,
    flags: i32,
    intent: Ref,
    listener: Ref,
    _tag: Ref,
    source: Ref,
    clock: Ref,
) -> Result<(), Thrown> {
    if !source.is_null() {
        needs::check(env, &session(env), &["UPDATE_DEVICE_STATS"])?;
    }
    if flags & PRIORITIZED != 0 {
        needs::check(env, &session(env), &["SCHEDULE_PRIORITIZED_ALARM"])?;
    }
    if window == EXACT && !intent.is_null() && !may_be_exact(&session(env)) {
        let text = format!(
            "Caller {} needs to hold {} or {} to set exact alarms.",
            session(env).app.package(),
            EXACT_PERMISSIONS[0],
            EXACT_PERMISSIONS[1]
        );
        return Err(env.throw("java/lang/SecurityException", &text));
    }
    let most = limit(env, "max_alarms_per_uid", MOST_ALARMS).max(MOST_ALARMS);
    let count = alarms.list.lock().alarms.iter().filter(|a| !matches!(a.work, Work::Call(_))).count();
    if count as i64 >= most {
        let session = session(env);
        let text = format!(
            "Maximum limit of concurrent alarms {most} reached for uid: {}, callingPackage: {}",
            app_user(env),
            session.app.package()
        );
        return Err(env.throw_state(&text));
    }
    // A second alarm for the same work takes the place of the first one.
    remove(alarms, env, intent, listener)?;
    let work = match intent.non_null() {
        Some(intent) => {
            let target = target_of(env, intent)?;
            Work::Send(Arc::new(env.global(target)))
        }
        None if !listener.is_null() => Work::Listener(Given::new(env, listener)),
        None => return Err(env.throw_argument("an alarm needs an operation or a listener")),
    };
    let interval = if interval > 0 { interval.max(limit(env, "min_interval", LEAST_INTERVAL)) } else { 0 };
    alarms.apart.store(limit(env, "priority_alarm_delay", APART), Relaxed);
    let clock = clock.non_null().map(|clock| Arc::new(env.global(clock)));
    let flags = if clock.is_some() { flags | WAKES_FROM_IDLE } else { flags };
    alarms.add(Alarm { number: 0, wall: WALL.contains(&kind), time, interval, flags, clock, work });
    alarms.clock_changed(env)
}

/// More alarms than this are a fault of an app.
const MOST_ALARMS: i64 = 500;
/// Android repeats nothing more often than once a minute.
const LEAST_INTERVAL: i64 = 60_000;
/// Milliseconds between two prioritized alarms while the device sleeps.
const APART: i64 = 9 * 60_000;

/// `AlarmManager.WINDOW_EXACT`.
const EXACT: i64 = 0;
const EXACT_PERMISSIONS: [&str; 2] =
    ["android.permission.SCHEDULE_EXACT_ALARM", "android.permission.USE_EXACT_ALARM"];

/// Since Android 12 an app must ask in its manifest for alarms at an exact time.
fn may_be_exact(session: &Session) -> bool {
    const ANDROID_12: u32 = 31;
    const NEEDS_PERMISSION: i64 = 171_306_433;
    !session.has_change(NEEDS_PERMISSION, ANDROID_12)
        || EXACT_PERMISSIONS.iter().any(|name| session.may(name))
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    context
        .service(alarms(env))
        .method("set", set)
        .method("remove", remove)
        .method("removeAll", |alarms: &A, env: &Env| {
            alarms.list.lock().alarms.retain(|a| matches!(a.work, Work::Call(_)));
            alarms.clock_changed(env)
        })
        .method("canScheduleExactAlarms", |_: &A, env: &Env| may_be_exact(&session(env)))
        .method("hasScheduleExactAlarm", |_: &A, env: &Env| session(env).may(EXACT_PERMISSIONS[0]))
        .method("getNextWakeFromIdleTime", |_: &A, _: &Env| i64::MAX)
        .method("getNextAlarmClock", |alarms: &A, env: &Env| {
            let list = alarms.list.lock();
            next_clock(&list).and_then(|a| a.clock.as_ref()).map_or(Ref::NULL, |clock| clock.get(env))
        })
        .method("setTime", |_: &A, _: &Env| false)
        .build(env)
}
