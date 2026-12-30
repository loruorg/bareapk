//! The events that the device knows. A person adds and deletes them here, also for an app that proposes one.

use std::sync::Arc;

use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::form::{self, delete, insert, rows};
use super::{switches, ui};
use crate::java;

const HOME: &str = "content://com.android.calendar";
const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;
/// Minutes before an event at which a reminder comes.
const REMINDER: i64 = 10;

/// Labels of the repetitions and their rules.
const REPEATS: [(&str, &str); 5] = [
    ("Does not repeat", ""),
    ("Every day", "FREQ=DAILY"),
    ("Every week", "FREQ=WEEKLY"),
    ("Every month", "FREQ=MONTHLY"),
    ("Every year", "FREQ=YEARLY"),
];

/// If an intent with this type or address is about events.
pub(super) fn is_about(about: &str) -> bool {
    let kind = about.strip_prefix("vnd.android.cursor.").and_then(|rest| rest.split_once('/'));
    kind.is_some_and(|(_, kind)| kind == "event") || about == "time/epoch" || about.starts_with(HOME)
}

/// The parts of a form that are not text fields.
#[derive(Clone, Debug, Default)]
struct Plan {
    start: i64,
    end: i64,
    all_day: bool,
    rule: String,
    remind: bool,
}

impl Plan {
    /// Another start keeps the length.
    fn move_to(&mut self, start: i64) {
        self.end += start - self.start;
        self.start = start;
    }

    /// An end before the start is no end.
    fn end_at(&mut self, end: i64) {
        self.end = end.max(self.start);
    }
}

fn now(env: &Env) -> Result<i64, Thrown> {
    env.call_static("java/lang/System", "currentTimeMillis", "()J", ())
}

/// A time or a range as the language of the device writes it.
fn written(env: &Env, activity: Ref, start: i64, end: i64, all_day: bool) -> Result<String, Thrown> {
    // `DateUtils.FORMAT_SHOW_TIME`, `SHOW_WEEKDAY`, `SHOW_DATE`, `UTC` and `ABBREV_ALL`.
    let flags = if all_day { 0x2 | 0x10 | 0x2000 | 0x80000 } else { 0x1 | 0x2 | 0x10 | 0x80000 };
    let types = "(Landroid/content/Context;JJI)Ljava/lang/String;";
    let class = "android/text/format/DateUtils";
    let text: Ref = env.call_static(class, "formatDateRange", types, (activity, start, end, flags))?;
    env.string(text)
}

fn show_all(env: &Env, activity: Ref) -> Result<(), Thrown> {
    ui::set_title(env, activity, "Calendar")?;
    let content = ui::column(env, activity)?;
    let screen = Arc::new(env.global(activity));
    let own = screen.clone();
    let add = move |env: &Env| {
        // The next full hour.
        let start = (now(env)? / HOUR + 1) * HOUR;
        let plan = Plan { start, end: start + HOUR, remind: true, ..Plan::default() };
        edit(env, own.get(env), [String::new(), String::new(), String::new()], plan, false)
    };
    ui::add(env, content, ui::button(env, activity, "Add event", add)?)?;
    let from = now(env)? - HOUR;
    let columns = ["title", "begin", "end", "allDay", "event_id"];
    let address = format!("{HOME}/instances/when/{from}/{}", from + 366 * DAY);
    let mut events = Vec::new();
    for row in rows(env, &address, &columns, None, Some("begin LIMIT 200"))? {
        let [title, begin, end, all_day, id] = &row[..] else { continue };
        let number = |text: &String| text.parse::<i64>().unwrap_or(0);
        let when = written(env, activity, number(begin), number(end), all_day == "1")?;
        let title = if title.is_empty() { "(No title)".to_owned() } else { title.clone() };
        events.push((title, when, number(id)));
    }
    if events.is_empty() {
        ui::add(env, content, ui::paragraph(env, activity, "No events in the next year.")?)?;
    }
    let lines: Vec<String> = events.iter().map(|(title, when, _)| format!("{title}\n{when}")).collect();
    let list = ui::list(env, activity, move |env, at| {
        let Some((title, when, id)) = events.get(at).cloned() else { return Ok(()) };
        let screen = screen.clone();
        let about = ui::Dialog {
            title: &title,
            message: Some(&when),
            yes: Some("Close"),
            no: Some("Delete"),
            ..ui::Dialog::default()
        };
        ui::dialog(env, screen.clone().get(env), &about, move |env, answer| {
            if answer != ui::Answer::No {
                return Ok(());
            }
            delete(env, &format!("{HOME}/events/{id}"), None)?;
            show_all(env, screen.get(env))
        })
    })?;
    ui::fill(env, activity, list, &lines)?;
    ui::add(env, content, list)?;
    ui::show(env, activity, content)
}

/// The day of a time on the clock of the device, as midnight in UTC, which is how whole days are stored.
fn midnight(env: &Env, time: i64) -> Result<i64, Thrown> {
    let [year, month, day, ..] = form::clock(env, time)?;
    let zone = env.new_string("UTC")?;
    let types = "(Ljava/lang/String;)Ljava/util/TimeZone;";
    let zone: Ref = env.call_static("java/util/TimeZone", "getTimeZone", types, (zone,))?;
    let calendar = env.new_object("java/util/GregorianCalendar", "(Ljava/util/TimeZone;)V", (zone,))?;
    env.call::<()>(calendar, "clear", "()V", ())?;
    env.call::<()>(calendar, "set", "(III)V", (year, month, day))?;
    env.call(calendar, "getTimeInMillis", "()J", ())
}

fn save(env: &Env, [title, place, notes]: [String; 3], plan: &Plan) -> Result<(), Thrown> {
    // `Calendars.CAL_ACCESS_CONTRIBUTOR` is the least that lets an event in.
    let writable = Some("calendar_access_level >= 500".to_owned());
    let calendars = rows(env, &format!("{HOME}/calendars"), &["_id"], writable, Some("isPrimary DESC, _id"))?;
    let Some(calendar) = calendars.into_iter().flatten().next() else {
        return Err(env.throw_state("the device has no calendar for new events"));
    };
    let (start, end, zone) = if plan.all_day {
        (midnight(env, plan.start)?, midnight(env, plan.end)? + DAY, "UTC".to_owned())
    } else {
        let zone: Ref = env.call_static("java/util/TimeZone", "getDefault", "()Ljava/util/TimeZone;", ())?;
        (plan.start, plan.end, env.string(env.call(zone, "getID", "()Ljava/lang/String;", ())?)?)
    };
    let mut values = vec![
        ("calendar_id", 'l', calendar),
        ("title", 's', title),
        ("eventLocation", 's', place),
        ("description", 's', notes),
        ("dtstart", 'l', start.to_string()),
        ("eventTimezone", 's', zone),
        ("allDay", 'i', i32::from(plan.all_day).to_string()),
    ];
    if plan.rule.is_empty() {
        values.push(("dtend", 'l', end.to_string()));
    } else {
        values.push(("rrule", 's', plan.rule.clone()));
        let length = (end - start) / 1000;
        values.push((
            "duration",
            's',
            if plan.all_day { format!("P{}D", length / 86_400) } else { format!("P{length}S") },
        ));
    }
    let id = insert(env, &format!("{HOME}/events"), &values)?;
    if let (Some(id), true) = (id, plan.remind) {
        // `Reminders.METHOD_ALERT`.
        let values = [
            ("event_id", 'l', id.to_string()),
            ("minutes", 'i', REMINDER.to_string()),
            ("method", 'i', "1".into()),
        ];
        insert(env, &format!("{HOME}/reminders"), &values)?;
    }
    Ok(())
}

/// The buttons of a form that show what is chosen.
struct Buttons {
    start: Global,
    end: Global,
    repeat: Global,
}

impl Buttons {
    fn show(&self, env: &Env, activity: Ref, plan: &Plan) -> Result<(), Thrown> {
        // Days that a person chose are days on the clock of the device.
        let day = |time| if plan.all_day { midnight(env, time) } else { Ok(time) };
        let when = |time| {
            let time = day(time)?;
            written(env, activity, time, time, plan.all_day)
        };
        ui::set_text(env, self.start.get(env), &format!("Starts {}", when(plan.start)?))?;
        ui::set_text(env, self.end.get(env), &format!("Ends {}", when(plan.end)?))?;
        let known = REPEATS.iter().find(|(_, rule)| *rule == plan.rule);
        ui::set_text(env, self.repeat.get(env), known.map_or(plan.rule.as_str(), |(label, _)| *label))
    }
}

/// The form for a new event. `for_app` ends the screen after it.
fn edit(
    env: &Env,
    activity: Ref,
    [title, place, notes]: [String; 3],
    plan: Plan,
    for_app: bool,
) -> Result<(), Thrown> {
    ui::set_title(env, activity, "New event")?;
    let (scroll, content) = form::page(env, activity)?;
    let title = form::field(env, activity, content, ("Title", &title, form::TEXT))?;
    let place = form::field(env, activity, content, ("Place", &place, form::TEXT))?;
    let screen = Arc::new(env.global(activity));
    let buttons: Arc<Mutex<Option<Arc<Buttons>>>> = Arc::default();
    let chosen = Arc::new(Mutex::new(plan.clone()));

    // Every change goes through this, so that the buttons say what is chosen.
    let change = {
        let (screen, buttons, chosen) = (screen.clone(), buttons.clone(), chosen.clone());
        Arc::new(move |env: &Env, change: &dyn Fn(&mut Plan)| {
            let plan = {
                let mut plan = chosen.lock();
                change(&mut plan);
                plan.clone()
            };
            let buttons = buttons.lock().clone();
            buttons.map_or(Ok(()), |b| b.show(env, screen.get(env), &plan))
        })
    };
    let own = change.clone();
    let all_day = switches::switch(env, activity, "All day", plan.all_day, move |env, on| {
        own(env, &|plan| plan.all_day = on)
    })?;
    ui::add(env, content, all_day)?;
    let choose = |is_end: bool| {
        let (screen, chosen, change) = (screen.clone(), chosen.clone(), change.clone());
        move |env: &Env| {
            let plan = chosen.lock().clone();
            let change = change.clone();
            let now = if is_end { plan.end } else { plan.start };
            form::choose_time(env, screen.get(env), now, !plan.all_day, move |env, time| {
                change(env, &|plan| if is_end { plan.end_at(time) } else { plan.move_to(time) })
            })
        }
    };
    let start = ui::button(env, activity, "", choose(false))?;
    let end = ui::button(env, activity, "", choose(true))?;
    let (own, dialog_screen) = (change.clone(), screen.clone());
    let repeat = ui::button(env, activity, "", move |env| {
        let labels: Vec<String> = REPEATS.iter().map(|(label, _)| (*label).to_owned()).collect();
        let about = ui::Dialog { title: "Repeat", items: &labels, ..ui::Dialog::default() };
        let own = own.clone();
        ui::dialog(env, dialog_screen.get(env), &about, move |env, answer| match answer {
            ui::Answer::Item(at) => {
                let rule = REPEATS.get(at).map_or("", |(_, rule)| *rule);
                own(env, &|plan| plan.rule = rule.to_owned())
            }
            _ => Ok(()),
        })
    })?;
    for view in [start, end, repeat] {
        ui::add(env, content, view)?;
    }
    let all = Buttons { start: env.global(start), end: env.global(end), repeat: env.global(repeat) };
    *buttons.lock() = Some(Arc::new(all));
    change(env, &|_| {})?;
    let own = change.clone();
    let label = format!("Remind me {REMINDER} minutes before");
    let remind = switches::switch(env, activity, &label, plan.remind, move |env, on| {
        own(env, &|plan| plan.remind = on)
    })?;
    ui::add(env, content, remind)?;
    let notes = form::field(env, activity, content, ("Notes", &notes, form::TEXT))?;

    let end_form = move |env: &Env, activity: Ref| {
        if for_app { ui::finish(env, activity, Ref::NULL) } else { show_all(env, activity) }
    };
    let own = screen.clone();
    let keep = move |env: &Env| {
        let texts = [form::value(env, &title)?, form::value(env, &place)?, form::value(env, &notes)?];
        let plan = chosen.lock().clone();
        save(env, texts, &plan)?;
        end_form(env, own.get(env))
    };
    ui::add(env, content, ui::button(env, activity, "Save", keep)?)?;
    let cancel = move |env: &Env| end_form(env, screen.get(env));
    ui::add(env, content, ui::button(env, activity, "Cancel", cancel)?)?;
    ui::show(env, activity, scroll)
}

pub(super) fn open(env: &Env, activity: Ref) -> Result<(), Thrown> {
    let intent = ui::intent(env, activity)?;
    let action = java::text_field(env, intent, "mAction")?.unwrap_or_default();
    if !matches!(action.as_str(), "android.intent.action.INSERT" | "android.intent.action.EDIT") {
        return show_all(env, activity);
    }
    let text = |name: &str| Ok::<_, Thrown>(ui::text_extra(env, intent, name)?.unwrap_or_default());
    let time = |name: &str, or: i64| {
        env.call::<i64>(intent, "getLongExtra", "(Ljava/lang/String;J)J", (env.new_string(name)?, or))
    };
    let start = time("beginTime", (now(env)? / HOUR + 1) * HOUR)?;
    let key = env.new_string("allDay")?;
    let plan = Plan {
        start,
        end: time("endTime", start + HOUR)?.max(start),
        all_day: env.call(intent, "getBooleanExtra", "(Ljava/lang/String;Z)Z", (key, false))?,
        rule: text("rrule")?,
        remind: true,
    };
    edit(env, activity, [text("title")?, text("eventLocation")?, text("description")?], plan, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_stay_in_order() {
        let mut plan = Plan { start: 10, end: 14, ..Plan::default() };
        plan.move_to(20);
        assert_eq!((plan.start, plan.end), (20, 24));
        plan.end_at(5);
        assert_eq!(plan.end, 20);
    }

    #[test]
    fn events_are_its_subject() {
        assert!(
            is_about("vnd.android.cursor.item/event") && is_about("content://com.android.calendar/events")
        );
        assert!(!is_about("vnd.android.cursor.dir/contact") && !is_about(""));
    }
}
