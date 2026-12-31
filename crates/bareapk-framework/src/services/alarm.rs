//! `IAlarmManager`: work at a later time. One thread sleeps until the next alarm and hands it to the main thread.

use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use bareapk_os::abi::{CLOCK_BOOTTIME, CLOCK_REALTIME};
use bareapk_vm::{Env, Global, Ref, Service, Thrown, Vm};
use parking_lot::{Condvar, Mutex};

use super::Context;
use super::activity::pending::senders;
use crate::natives::os::looper;
use crate::session::{Session, session};

/// `AlarmManager.RTC_WAKEUP` and `RTC`: the time of the wall. The other types count from the start of the device.
const WALL: [i32; 2] = [0, 1];

type Call = Arc<dyn Fn(&Env) -> Result<(), Thrown> + Send + Sync>;

#[derive(Clone)]
enum Work {
    /// Something that another service does later.
    Call(Call),
    /// `PendingIntent`.
    Send(Arc<Global>),
    /// `IAlarmListener`.
    Listener(Arc<Global>),
}

#[derive(Clone)]
struct Alarm {
    number: u64,
    wall: bool,
    /// Milliseconds of its clock.
    time: i64,
    /// Milliseconds between repetitions, or 0.
    interval: i64,
    work: Work,
}

#[derive(Default)]
struct List {
    alarms: Vec<Alarm>,
    next: u64,
    runs: bool,
}

struct Alarms {
    session: Arc<Session>,
    vm: Weak<Vm>,
    list: Mutex<List>,
    changed: Condvar,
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
    let object = Service::new("com/bareapk/service/alarm_done", "android/os/Binder", &[INTERFACE], ())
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
    alarms(env).add(false, time, 0, Work::Call(Arc::new(call)));
}

fn alarms(env: &Env) -> Arc<Alarms> {
    let make = || {
        let session = crate::session::session(env);
        let alarms = Arc::new(Alarms {
            session: session.clone(),
            vm: Arc::downgrade(env.vm()),
            list: Mutex::default(),
            changed: Condvar::new(),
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
            let left = |a: &Alarm| a.time - Self::now(&vm, a.wall);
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
            for alarm in &due {
                list.alarms.retain(|a| a.number != alarm.number);
                if alarm.interval > 0 {
                    let mut next = alarm.clone();
                    // Repetitions that were missed count as one.
                    let missed = -left(alarm) / alarm.interval;
                    next.time += (missed + 1) * alarm.interval;
                    list.alarms.push(next);
                }
            }
            drop(list);
            if let Some(main) = looper::main(&vm) {
                due.into_iter().for_each(|alarm| main.post(move |env| alarm.work.run(env)));
            }
        }
    }

    fn add(self: &Arc<Self>, wall: bool, time: i64, interval: i64, work: Work) {
        let mut list = self.list.lock();
        list.next += 1;
        let number = list.next;
        list.alarms.push(Alarm { number, wall, time, interval, work });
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
            Work::Call(call) => call(env),
            Work::Send(intent) => {
                let target: Ref =
                    env.call(intent.get(env), "getTarget", "()Landroid/content/IIntentSender;", ())?;
                senders(env).send(env, target, 0, Ref::NULL, None, Ref::NULL).map(|_| ())
            }
            Work::Listener(listener) => {
                let text = "(Landroid/app/IAlarmCompleteListener;)V";
                env.call(listener.get(env), "doAlarm", text, (done(env)?,))
            }
        }
    }

    /// If this is the work that a caller names by one of the two objects.
    fn is(&self, env: &Env, intent: Ref, listener: Ref) -> Result<bool, Thrown> {
        match self {
            Work::Send(own) if !intent.is_null() => {
                env.call(own.get(env), "equals", "(Ljava/lang/Object;)Z", (intent,))
            }
            Work::Listener(own) => Ok(own.get(env) == listener),
            Work::Send(_) | Work::Call(_) => Ok(false),
        }
    }
}

type A = Arc<Alarms>;

fn remove(alarms: &A, env: &Env, intent: Ref, listener: Ref) -> Result<(), Thrown> {
    let all = alarms.list.lock().alarms.clone();
    for alarm in all {
        if alarm.work.is(env, intent, listener)? {
            alarms.list.lock().alarms.retain(|a| a.number != alarm.number);
        }
    }
    Ok(())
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
    _flags: i32,
    intent: Ref,
    listener: Ref,
) -> Result<(), Thrown> {
    if window == EXACT && !intent.is_null() && !may_be_exact(&session(env)) {
        let text = format!(
            "Caller {} needs to hold {} or {} to set exact alarms.",
            session(env).app.package(),
            EXACT_PERMISSIONS[0],
            EXACT_PERMISSIONS[1]
        );
        return Err(env.throw("java/lang/SecurityException", &text));
    }
    // A second alarm for the same work takes the place of the first one.
    remove(alarms, env, intent, listener)?;
    let work = match intent.non_null() {
        Some(intent) => Work::Send(Arc::new(env.global(intent))),
        None if !listener.is_null() => Work::Listener(Arc::new(env.global(listener))),
        None => return Err(env.throw_argument("an alarm needs an operation or a listener")),
    };
    alarms.add(WALL.contains(&kind), time, interval, work);
    Ok(())
}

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
        .method("removeAll", |alarms: &A, _: &Env| {
            alarms.list.lock().alarms.retain(|a| matches!(a.work, Work::Call(_)));
        })
        .method("canScheduleExactAlarms", |_: &A, env: &Env| may_be_exact(&session(env)))
        .method("hasScheduleExactAlarm", |_: &A, env: &Env| session(env).may(EXACT_PERMISSIONS[0]))
        .method("getNextWakeFromIdleTime", |_: &A, _: &Env| i64::MAX)
        .method("getNextAlarmClock", |_: &A, _: &Env| Ref::NULL)
        .method("setTime", |_: &A, _: &Env| false)
        .build(env)
}
