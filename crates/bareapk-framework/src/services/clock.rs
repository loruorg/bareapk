//! Alarms and timers that a person or an app has set in the clock of the device. They ring in this session, or in the next
//! one that runs at their time.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use super::alarm;
use crate::kept;
use crate::session::{Session, session};

const FILE: &str = "clock.json";
const MINUTE: i64 = 60_000;
/// Milliseconds after the start of the app, so that its first picture comes before all this.
const LATER: i64 = 2000;
/// More of them only slow the list down.
const MOST: usize = 500;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum When {
    /// At a time of the day, on the days of the week with the numbers of `Calendar`. Without days it rings once.
    Alarm { hour: i32, minute: i32, days: Vec<i32> },
    /// After so many milliseconds.
    Timer { length: i64 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Entry {
    pub id: u64,
    pub when: When,
    pub label: String,
    pub is_silent: bool,
    /// Milliseconds since 1970. None is one that is switched off.
    pub next: Option<i64>,
}

pub(crate) struct Clock {
    file: PathBuf,
    list: Mutex<Vec<Entry>>,
    /// Only the newest timer counts.
    turn: AtomicU64,
}

#[derive(Default)]
struct Slot(OnceLock<Arc<Clock>>);

pub(crate) fn clock(env: &Env) -> Arc<Clock> {
    let file = || session(env).options.profile.join(FILE);
    let make = |file, list| Arc::new(Clock { file, list: Mutex::new(list), turn: AtomicU64::new(0) });
    kept::slot(&env.vm().extension::<Slot>().0, file, make).clone()
}

/// Goes on with the alarms of the last session. Most devices have none.
pub(crate) fn begin(env: &Env, session: &Session) {
    if session.options.profile.join(FILE).exists() {
        alarm::after(env, LATER, |env| clock(env).ring(env));
    }
}

/// The clock on the wall has moved by so many milliseconds, or it has another zone.
pub(crate) fn time_changed(env: &Env, moved: i64) -> Result<(), Thrown> {
    if session(env).options.profile.join(FILE).exists() { clock(env).follow(env, moved) } else { Ok(()) }
}

pub(crate) fn now(env: &Env) -> Result<i64, Thrown> {
    env.call_static("java/lang/System", "currentTimeMillis", "()J", ())
}

/// The next time after `now` at which the clock of the device shows this, on one of the days.
fn next(env: &Env, now: i64, hour: i32, minute: i32, days: &[i32]) -> Result<Option<i64>, Thrown> {
    let calendar: Ref = env.call_static("java/util/Calendar", "getInstance", "()Ljava/util/Calendar;", ())?;
    env.call::<()>(calendar, "setTimeInMillis", "(J)V", (now,))?;
    // `Calendar.HOUR_OF_DAY`, `MINUTE`, `SECOND` and `MILLISECOND`.
    for (field, value) in [(11, hour), (12, minute), (13, 0), (14, 0)] {
        env.call::<()>(calendar, "set", "(II)V", (field, value))?;
    }
    // Today, and each day of the next week.
    for _ in 0..8 {
        let time: i64 = env.call(calendar, "getTimeInMillis", "()J", ())?;
        // `Calendar.DAY_OF_WEEK`.
        let day: i32 = env.call(calendar, "get", "(I)I", (7,))?;
        if time > now && (days.is_empty() || days.contains(&day)) {
            return Ok(Some(time));
        }
        // `Calendar.DAY_OF_MONTH`. A day with another length keeps its hours.
        env.call::<()>(calendar, "add", "(II)V", (5, 1))?;
    }
    Ok(None)
}

impl Clock {
    pub fn list(&self) -> Vec<Entry> {
        self.list.lock().clone()
    }

    pub fn entry(&self, id: u64) -> Option<Entry> {
        self.list.lock().iter().find(|e| e.id == id).cloned()
    }

    /// Changes the list, saves it and waits for the next one.
    fn change<R>(&self, env: &Env, change: impl FnOnce(&mut Vec<Entry>) -> R) -> Result<R, Thrown> {
        let result = {
            let mut list = self.list.lock();
            let result = change(&mut list);
            kept::write(&self.file, &*list);
            result
        };
        self.wait(env)?;
        Ok(result)
    }

    /// Adds one, or switches on the one that is the same. None when there are too many.
    pub fn add(
        &self,
        env: &Env,
        when: When,
        label: String,
        is_silent: bool,
    ) -> Result<Option<Entry>, Thrown> {
        let next = self.time_of(env, &when)?;
        self.change(env, |list| {
            // A timer can run twice, but one alarm for the same time is enough.
            let is_same =
                |e: &Entry| matches!(when, When::Alarm { .. }) && e.when == when && e.label == label;
            if let Some(old) = list.iter_mut().find(|e| is_same(e)) {
                (old.next, old.is_silent) = (next, is_silent);
                return Some(old.clone());
            }
            if list.len() >= MOST {
                return None;
            }
            let id = list.iter().map(|e| e.id).max().unwrap_or(0) + 1;
            let new = Entry { id, when, label, is_silent, next };
            list.push(new.clone());
            Some(new)
        })
    }

    fn time_of(&self, env: &Env, when: &When) -> Result<Option<i64>, Thrown> {
        let now = now(env)?;
        match when {
            When::Alarm { hour, minute, days } => next(env, now, *hour, *minute, days),
            When::Timer { length } => Ok(Some(now + length)),
        }
    }

    pub fn delete(&self, env: &Env, id: u64) -> Result<(), Thrown> {
        self.change(env, |list| list.retain(|e| e.id != id))
    }

    pub fn switch(&self, env: &Env, id: u64, on: bool) -> Result<(), Thrown> {
        let next = match self.entry(id) {
            Some(entry) if on => self.time_of(env, &entry.when)?,
            _ => None,
        };
        self.change(env, |list| {
            if let Some(entry) = list.iter_mut().find(|e| e.id == id) {
                entry.next = next;
            }
        })
    }

    /// Lets one ring again after some minutes.
    pub fn snooze(&self, env: &Env, id: u64, minutes: i64) -> Result<(), Thrown> {
        let next = now(env)? + minutes * MINUTE;
        self.change(env, |list| {
            if let Some(entry) = list.iter_mut().find(|e| e.id == id) {
                entry.next = Some(next);
            }
        })
    }

    /// A timer takes as long as before. An alarm waits for its time of day, by the new clock.
    fn follow(&self, env: &Env, moved: i64) -> Result<(), Thrown> {
        let now = now(env)?;
        let mut times = Vec::new();
        for entry in self.list() {
            let next = match entry.next {
                Some(time) if matches!(entry.when, When::Timer { .. }) => Some(time + moved),
                Some(time) if time > now => self.time_of(env, &entry.when)?,
                other => other,
            };
            times.push((entry.id, next));
        }
        self.set_times(env, &times)
    }

    fn set_times(&self, env: &Env, times: &[(u64, Option<i64>)]) -> Result<(), Thrown> {
        self.change(env, |list| {
            for (id, next) in times {
                if let Some(entry) = list.iter_mut().find(|e| e.id == *id) {
                    entry.next = *next;
                }
            }
        })
    }

    /// Sleeps until the next one rings.
    fn wait(&self, env: &Env) -> Result<(), Thrown> {
        let turn = self.turn.fetch_add(1, Ordering::SeqCst) + 1;
        let Some(next) = self.list.lock().iter().filter_map(|e| e.next).min() else { return Ok(()) };
        alarm::after(env, (next - now(env)?).max(0), move |env| {
            let clock = clock(env);
            if clock.turn.load(Ordering::SeqCst) == turn { clock.ring(env) } else { Ok(()) }
        });
        Ok(())
    }

    /// Shows those whose time has come. One that only came while no session ran does not ring any more.
    fn ring(&self, env: &Env) -> Result<(), Thrown> {
        let now = now(env)?;
        let due: Vec<Entry> =
            self.list.lock().iter().filter(|e| e.next.is_some_and(|t| t <= now)).cloned().collect();
        let mut times = Vec::new();
        for entry in &due {
            let next = match &entry.when {
                When::Alarm { days, .. } if !days.is_empty() => self.time_of(env, &entry.when)?,
                _ => None,
            };
            times.push((entry.id, next));
        }
        self.set_times(env, &times)?;
        due.iter()
            .filter(|e| e.next.is_some_and(|time| now - time < MINUTE))
            .try_for_each(|e| crate::system::ring(env, e.id))
    }
}
