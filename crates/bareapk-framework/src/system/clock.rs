//! Alarms and timers. An app can set them for a person, who sees them here.

use std::sync::Arc;

use bareapk_vm::{Env, Ref, Thrown, Value};

use super::ui::{self, Answer, Dialog};
use crate::callback::callback;
use crate::java;
use crate::services::alarm;
use crate::services::at_first;
use crate::services::clock::{Clock, Entry, When, clock, now};

/// The permission that an app needs for the actions.
pub(super) const PERMISSION: &str = "com.android.alarm.permission.SET_ALARM";
/// The number of the one that rings, in an intent of the device itself.
pub(super) const RINGS: &str = "com.android.internal.app.RINGS";
const ACTIONS: [&str; 7] = [
    "DISMISS_ALARM",
    "DISMISS_TIMER",
    "SET_ALARM",
    "SET_TIMER",
    "SHOW_ALARMS",
    "SHOW_TIMERS",
    "SNOOZE_ALARM",
];
/// Minutes until one rings again.
const SNOOZE: i64 = 10;
/// Milliseconds after which one that nobody hears is quiet.
const LONGEST: i64 = 600_000;
const DAY_SECONDS: i32 = 86_400;
/// Lengths of a new timer, in minutes.
const LENGTHS: [i64; 7] = [1, 3, 5, 10, 15, 30, 60];

/// If an action is one of `AlarmClock`.
pub(super) fn is_one(action: &str) -> bool {
    action.strip_prefix("android.intent.action.").is_some_and(|name| ACTIONS.contains(&name))
}

fn extra(name: &str) -> String {
    format!("android.intent.extra.alarm.{name}")
}

fn number(env: &Env, intent: Ref, name: &str) -> Result<Option<i32>, Thrown> {
    let name = env.new_string(name)?;
    let value: i32 = env.call(intent, "getIntExtra", "(Ljava/lang/String;I)I", (name, i32::MIN))?;
    Ok((value != i32::MIN).then_some(value))
}

fn flag(env: &Env, intent: Ref, name: &str) -> Result<bool, Thrown> {
    env.call(intent, "getBooleanExtra", "(Ljava/lang/String;Z)Z", (env.new_string(name)?, false))
}

/// The days of the week of an alarm.
fn days(env: &Env, intent: Ref) -> Result<Vec<i32>, Thrown> {
    let types = "(Ljava/lang/String;)Ljava/util/ArrayList;";
    let list: Ref =
        env.call(intent, "getIntegerArrayListExtra", types, (env.new_string(&extra("DAYS"))?,))?;
    let mut out = Vec::new();
    java::for_each(env, list, |day| {
        out.push(env.call(day, "intValue", "()I", ())?);
        Ok(())
    })?;
    out.retain(|day| (1..=7).contains(day));
    out.sort_unstable();
    out.dedup();
    Ok(out)
}

/// `90` as `1 min 30 s`.
fn length(seconds: i64) -> String {
    let parts = [(seconds / 3600, "h"), (seconds / 60 % 60, "min"), (seconds % 60, "s")];
    let shown: Vec<String> =
        parts.iter().filter(|(count, _)| *count > 0).map(|(count, unit)| format!("{count} {unit}")).collect();
    shown.join(" ")
}

fn describe(entry: &Entry, now: i64) -> String {
    const NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let label = if entry.label.is_empty() { String::new() } else { format!("  {}", entry.label) };
    let state = match (&entry.when, entry.next) {
        (_, None) => "Off".to_owned(),
        (When::Timer { .. }, Some(next)) => format!("{} left", length(((next - now) / 1000).max(1))),
        (When::Alarm { days, .. }, _) if days.is_empty() => "Once".to_owned(),
        (When::Alarm { days, .. }, _) => {
            let names: Vec<&str> = days.iter().filter_map(|d| NAMES.get(*d as usize - 1).copied()).collect();
            names.join(", ")
        }
    };
    let what = match &entry.when {
        When::Alarm { hour, minute, .. } => format!("{hour:02}:{minute:02}"),
        When::Timer { length: millis } => length(millis / 1000),
    };
    format!("{what}{label}\n{state}")
}

/// What the clock of the device says or does.
fn ask<R>(env: &Env, ask: impl FnOnce(&Env, &Clock) -> Result<R, Thrown>) -> Result<R, Thrown> {
    at_first(env, |env| ask(env, &clock(env)))
}

fn entries(env: &Env) -> Result<Vec<Entry>, Thrown> {
    ask(env, |_, clock| Ok(clock.list()))
}

pub(super) fn open(env: &Env, activity: Ref) -> Result<(), Thrown> {
    let intent = ui::intent(env, activity)?;
    let action = java::text_field(env, intent, "mAction")?.unwrap_or_default();
    if let Some(id) = number(env, intent, RINGS)? {
        show(env, activity)?;
        return ring(env, activity, id as u64);
    }
    let label = ui::text_extra(env, intent, &extra("MESSAGE"))?.unwrap_or_default();
    let is_quiet = flag(env, intent, &extra("SKIP_UI"))?;
    match action.strip_prefix("android.intent.action.").unwrap_or_default() {
        "SET_ALARM" => {
            let (hour, minute) =
                (number(env, intent, &extra("HOUR"))?, number(env, intent, &extra("MINUTES"))?.unwrap_or(0));
            let Some(hour) = hour.filter(|h| (0..24).contains(h) && (0..60).contains(&minute)) else {
                show(env, activity)?;
                return choose_time(env, activity, label);
            };
            let is_silent =
                ui::text_extra(env, intent, &extra("RINGTONE"))?.is_some_and(|sound| sound == "silent");
            let when = When::Alarm { hour, minute, days: days(env, intent)? };
            if ask(env, |env, clock| clock.add(env, when, label, is_silent))?.is_some() {
                ui::toast(env, activity, &format!("Alarm set for {hour:02}:{minute:02}"))?;
            }
        }
        "SET_TIMER" => {
            let seconds = number(env, intent, &extra("LENGTH"))?;
            let Some(seconds) = seconds.filter(|s| (1..=DAY_SECONDS).contains(s)) else {
                show(env, activity)?;
                return choose_length(env, activity, label);
            };
            let when = When::Timer { length: i64::from(seconds) * 1000 };
            ask(env, |env, clock| clock.add(env, when, label, false))?;
        }
        "DISMISS_ALARM" => dismiss(env, intent, &label)?,
        "DISMISS_TIMER" => {
            // Those that ring. One that still runs goes on.
            let is_over = |e: &&Entry| matches!(e.when, When::Timer { .. }) && e.next.is_none();
            ask(env, |env, clock| {
                let over: Vec<Entry> = clock.list().into_iter().filter(|e| is_over(&e)).collect();
                over.iter().try_for_each(|entry| clock.delete(env, entry.id))
            })?;
        }
        "SNOOZE_ALARM" => {
            let minutes = number(env, intent, &extra("SNOOZE_DURATION"))?.map_or(SNOOZE, i64::from);
            // The one that rang last is the one that a person means.
            let off = |e: &&Entry| matches!(e.when, When::Alarm { .. }) && e.next.is_none();
            if let Some(last) = entries(env)?.iter().rfind(off) {
                ask(env, |env, clock| clock.snooze(env, last.id, minutes.clamp(1, 600)))?;
            }
        }
        _ => {}
    }
    if is_quiet { ui::finish(env, activity, Ref::NULL) } else { show(env, activity) }
}

/// Switches off the alarms that an app names.
fn dismiss(env: &Env, intent: Ref, label: &str) -> Result<(), Thrown> {
    let mut on = entries(env)?;
    on.retain(|e| matches!(e.when, When::Alarm { .. }) && e.next.is_some());
    on.sort_by_key(|e| e.next);
    match ui::text_extra(env, intent, &extra("SEARCH_MODE"))?.as_deref() {
        Some("android.all") => {}
        Some("android.label") => on.retain(|e| e.label.contains(label)),
        Some("android.time") => {
            let (hour, minute) =
                (number(env, intent, &extra("HOUR"))?, number(env, intent, &extra("MINUTES"))?);
            on.retain(|e| match &e.when {
                When::Alarm { hour: h, minute: m, .. } => {
                    hour.is_none_or(|x| x == *h) && *m == minute.unwrap_or(0)
                }
                When::Timer { .. } => false,
            });
        }
        // `android.next`, and an app that does not say which one it means.
        _ => on.truncate(1),
    }
    ask(env, |env, clock| on.iter().try_for_each(|e| clock.switch(env, e.id, false)))
}

/// The list of all alarms and timers.
fn show(env: &Env, activity: Ref) -> Result<(), Thrown> {
    ui::set_title(env, activity, "Clock")?;
    let content = ui::column(env, activity)?;
    let screen = Arc::new(env.global(activity));
    let own = screen.clone();
    let alarm =
        ui::button(env, activity, "Add alarm", move |env| choose_time(env, own.get(env), String::new()))?;
    ui::add(env, content, alarm)?;
    let own = screen.clone();
    let timer =
        ui::button(env, activity, "Add timer", move |env| choose_length(env, own.get(env), String::new()))?;
    ui::add(env, content, timer)?;
    let (all, time) = (entries(env)?, now(env)?);
    if all.is_empty() {
        ui::add(env, content, ui::paragraph(env, activity, "No alarms and no timers.")?)?;
    }
    let lines: Vec<String> = all.iter().map(|e| describe(e, time)).collect();
    let list = ui::list(env, activity, move |env, at| {
        let Some(entry) = all.get(at).cloned() else { return Ok(()) };
        let (title, switch) =
            (describe(&entry, now(env)?), if entry.next.is_some() { "Turn off" } else { "Turn on" });
        let dialog = Dialog { title: &title, yes: Some(switch), no: Some("Delete"), ..Dialog::default() };
        let screen = screen.clone();
        ui::dialog(env, screen.clone().get(env), &dialog, move |env, answer| {
            match answer {
                Answer::Yes => ask(env, |env, clock| clock.switch(env, entry.id, entry.next.is_none()))?,
                Answer::No => ask(env, |env, clock| clock.delete(env, entry.id))?,
                _ => return Ok(()),
            }
            show(env, screen.get(env))
        })
    })?;
    ui::fill(env, activity, list, &lines)?;
    ui::add(env, content, list)?;
    ui::show(env, activity, content)
}

/// Asks for the time of a new alarm.
fn choose_time(env: &Env, activity: Ref, label: String) -> Result<(), Thrown> {
    const LISTENER: &str = "android/app/TimePickerDialog$OnTimeSetListener";
    let screen = env.global(activity);
    let chosen = callback(env, LISTENER, move |env, call| {
        let when = When::Alarm { hour: call.get(env, 1)?, minute: call.get(env, 2)?, days: Vec::new() };
        ask(env, |env, clock| clock.add(env, when, label.clone(), false))?;
        show(env, screen.get(env)).map(|()| Value::Void)
    })?;
    let types = "(Landroid/content/Context;)Z";
    let has_24: bool =
        env.call_static("android/text/format/DateFormat", "is24HourFormat", types, (activity,))?;
    let types = format!("(Landroid/content/Context;L{LISTENER};IIZ)V");
    let dialog = env.new_object("android/app/TimePickerDialog", &types, (activity, chosen, 7, 0, has_24))?;
    env.call(dialog, "show", "()V", ())
}

/// Asks for the length of a new timer.
fn choose_length(env: &Env, activity: Ref, label: String) -> Result<(), Thrown> {
    let items = LENGTHS.map(|minutes| length(minutes * 60));
    let dialog = Dialog { title: "Timer", items: &items, ..Dialog::default() };
    let screen = env.global(activity);
    ui::dialog(env, activity, &dialog, move |env, answer| {
        let Answer::Item(at) = answer else { return Ok(()) };
        let Some(minutes) = LENGTHS.get(at) else { return Ok(()) };
        let when = When::Timer { length: minutes * 60_000 };
        ask(env, |env, clock| clock.add(env, when, label.clone(), false))?;
        show(env, screen.get(env))
    })
}

/// The sound for alarms, which plays until somebody stops it. Null when there is none.
fn play(env: &Env, activity: Ref) -> Result<Ref, Thrown> {
    let class = "android/media/RingtoneManager";
    // `RingtoneManager.TYPE_ALARM`.
    let address: Ref = env.call_static(class, "getDefaultUri", "(I)Landroid/net/Uri;", (4,))?;
    let types = "(Landroid/content/Context;Landroid/net/Uri;)Landroid/media/Ringtone;";
    let sound: Ref = env.call_static(class, "getRingtone", types, (activity, address))?;
    if !sound.is_null() {
        env.call::<()>(sound, "setLooping", "(Z)V", (true,))?;
        env.call::<()>(sound, "play", "()V", ())?;
    }
    Ok(sound)
}

/// Rings until a person says something.
fn ring(env: &Env, activity: Ref, id: u64) -> Result<(), Thrown> {
    let Some(entry) = ask(env, |_, clock| Ok(clock.entry(id)))? else { return Ok(()) };
    let sound = if entry.is_silent { Ref::NULL } else { play(env, activity)? };
    let sound = Arc::new(env.global(sound));
    let stop = move |env: &Env| match sound.get(env).non_null() {
        Some(sound) => env.call::<()>(sound, "stop", "()V", ()),
        None => Ok(()),
    };
    let later = stop.clone();
    alarm::after(env, LONGEST, later);
    let is_timer = matches!(entry.when, When::Timer { .. });
    let title = match (entry.label.as_str(), is_timer) {
        ("", true) => "The time is over",
        ("", false) => "Alarm",
        (label, _) => label,
    };
    let what = match &entry.when {
        When::Alarm { hour, minute, .. } => format!("{hour:02}:{minute:02}"),
        When::Timer { length: millis } => length(millis / 1000),
    };
    let again = format!("{SNOOZE} min more");
    let dialog =
        Dialog { title, message: Some(&what), yes: Some("Stop"), no: Some(&again), ..Dialog::default() };
    let screen = env.global(activity);
    ui::dialog(env, activity, &dialog, move |env, answer| {
        stop(env)?;
        if answer == Answer::No {
            ask(env, |env, clock| clock.snooze(env, id, SNOOZE))?;
        } else if is_timer {
            ask(env, |env, clock| clock.delete(env, id))?;
        }
        ui::finish(env, screen.get(env), Ref::NULL)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_alarms_and_timers() {
        let entry = |when, next| Entry { id: 1, when, label: "Tea".into(), is_silent: false, next };
        let timer = entry(When::Timer { length: 90_000 }, Some(61_000));
        assert_eq!(describe(&timer, 1000), "1 min 30 s  Tea\n1 min left");
        let alarm = entry(When::Alarm { hour: 7, minute: 5, days: vec![1, 7] }, Some(5));
        assert_eq!(describe(&alarm, 0), "07:05  Tea\nSun, Sat");
        assert_eq!(length(3600), "1 h");
        assert!(is_one("android.intent.action.SET_TIMER") && !is_one("android.intent.action.VIEW"));
    }
}
