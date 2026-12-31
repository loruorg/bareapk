//! Events: what a new or changed one must have, repetitions that differ from the others, and when an event ends for good.

use std::collections::{HashMap, HashSet};

use bareapk_sql::Value;
use bareapk_vm::{Env, Thrown};

use super::instances::{Event, JavaClocks};
use super::rule::DAY;
use super::{Calendar, Kind, Row, set, text_of};
use crate::dates::date_of;

/// `Events.STATUS_CANCELED`.
const CANCELED: i64 = 2;

const TIMES: &str = "_id, dtstart, dtend, duration, eventTimezone, allDay, rrule, rdate, exrule, exdate";

/// Reads the columns of `TIMES`. None stands for an event without a start.
fn event_of(row: &[Value]) -> Option<Event> {
    let some = |value: &Value| (!value.is_null()).then_some(());
    let number = |i: usize| row.get(i).and_then(|v| some(v).map(|()| v.to_int()));
    let text = |i: usize| {
        let text = row.get(i).and_then(|v| some(v).map(|()| v.to_text().text().into_owned()));
        text.filter(|t| !t.is_empty())
    };
    Some(Event {
        id: number(0)?,
        start: number(1)?,
        end: number(2),
        duration: text(3),
        zone: text(4),
        all_day: number(5).unwrap_or(0) != 0,
        rules: text(6),
        dates: text(7),
        not_rules: text(8),
        not_dates: text(9),
    })
}

fn number_of(row: &Row, name: &str) -> Option<i64> {
    text_of(row, name)?.parse().ok()
}

fn has(row: &Row, name: &str) -> bool {
    text_of(row, name).is_some_and(|t| !t.is_empty())
}

/// What is wrong with an event, in the words of Android.
fn fault(row: &Row) -> Option<String> {
    let missing = |name: &str| format!("Event values must include {name}");
    if !has(row, "calendar_id") {
        return Some(missing("a calendar_id"));
    }
    if !has(row, "eventtimezone") {
        return Some(missing("an eventTimezone"));
    }
    let repeats =
        Event { rules: text_of(row, "rrule"), not_rules: text_of(row, "exrule"), ..Event::default() };
    if !repeats.is_valid() {
        return Some(format!("Invalid recurrence rule: {}", text_of(row, "rrule").unwrap_or_default()));
    }
    if number_of(row, "dtstart").is_none() {
        return Some("DTSTART cannot be empty.".into());
    }
    match (has(row, "duration"), has(row, "dtend")) {
        (false, false) => Some("DTEND and DURATION cannot both be null for an event.".into()),
        (true, true) => Some("Cannot have both DTEND and DURATION in an event".into()),
        _ => None,
    }
}

/// A rule that ends before a time, for an event of which the later part has changed.
fn cut(rule: &str, before: i64) -> String {
    let seconds = before.div_euclid(1000) - 1;
    let (year, month, day) = date_of(seconds.div_euclid(DAY));
    let s = seconds.rem_euclid(DAY);
    let kept = rule.split(';').filter(|p| {
        let name = p.split('=').next().unwrap_or_default().trim().to_uppercase();
        !p.trim().is_empty() && name != "COUNT" && name != "UNTIL"
    });
    let until = format!("UNTIL={year:04}{month:02}{day:02}T{:02}{:02}{:02}Z", s / 3600, s / 60 % 60, s % 60);
    kept.chain([until.as_str()]).collect::<Vec<_>>().join(";")
}

impl Calendar {
    /// The events with the starts of their repetitions that touch a range of time, in order of the events.
    pub(super) fn occurrences(&self, env: &Env, from: i64, to: i64) -> Result<Vec<(Event, i64)>, Thrown> {
        let clocks = JavaClocks(env);
        // Only calendars that are synchronized have repetitions, as on a phone.
        let sql = format!(
            "SELECT {TIMES}, _sync_id FROM all_events WHERE sync_events <> 0 AND deleted = 0 AND coalesce(eventStatus, 0) <> \
             {CANCELED} AND dtstart <= ? AND (lastDate IS NULL OR lastDate >= ?) ORDER BY _id"
        );
        let events = self.sql(env, &sql, &[Value::Int(to), Value::Int(from)])?;
        let sql = "SELECT original_id, original_sync_id, originalInstanceTime FROM events WHERE originalInstanceTime IS \
                   NOT NULL";
        let mut by_id: HashMap<i64, HashSet<i64>> = HashMap::new();
        let mut by_name: HashMap<String, HashSet<i64>> = HashMap::new();
        for row in self.sql(env, sql, &[])? {
            let time = row[2].to_int();
            if !row[0].is_null() {
                by_id.entry(row[0].to_int()).or_default().insert(time);
            } else if !row[1].is_null() {
                by_name.entry(row[1].to_text().text().into_owned()).or_default().insert(time);
            }
        }
        let mut out = Vec::new();
        for row in events {
            let Some(event) = event_of(&row) else { continue };
            let name = row.last().filter(|v| !v.is_null()).map(|v| v.to_text().text().into_owned());
            let changed = [by_id.get(&event.id), name.and_then(|n| by_name.get(&n))];
            let starts = event.starts(&clocks, from.saturating_sub(event.length()), to)?;
            let own = starts.into_iter().filter(|s| !changed.iter().flatten().any(|c| c.contains(s)));
            out.extend(own.map(|start| (event.clone(), start)));
        }
        Ok(out)
    }

    /// Notes the end of the last repetition.
    fn note_last_date(&self, env: &Env, id: i64) -> Result<(), Thrown> {
        let rows = self.sql(env, &format!("SELECT {TIMES} FROM events WHERE _id = ?"), &[Value::Int(id)])?;
        let Some(event) = rows.first().and_then(|r| event_of(r)) else { return Ok(()) };
        let last = event.last_end(&JavaClocks(env))?.map_or(Value::Null, Value::Int);
        self.sql(env, "UPDATE events SET lastDate = ? WHERE _id = ?", &[last, Value::Int(id)]).map(drop)
    }

    pub(super) fn add_event(&self, env: &Env, mut row: Row, with_account: bool) -> Result<i64, Thrown> {
        if number_of(&row, "dtstart").is_none() {
            // A repetition that does not take place needs no more than its time.
            let time = number_of(&row, "originalinstancetime").filter(|_| {
                number_of(&row, "eventstatus") == Some(CANCELED) && has(&row, "original_sync_id")
            });
            let Some(time) = time else {
                return Err(env.throw("java/lang/RuntimeException", "DTSTART field missing from event"));
            };
            set(&mut row, "dtstart", Value::Int(time));
            set(&mut row, "dtend", Value::Int(time));
            if !has(&row, "eventtimezone") {
                set(&mut row, "eventtimezone", Value::from("UTC"));
            }
        }
        if !with_account && let Some(fault) = fault(&row) {
            return Err(env.throw_argument(&fault));
        }
        let Some(calendar) = number_of(&row, "calendar_id") else {
            return Err(env.throw_argument("New events must specify a calendar id"));
        };
        let sql = "SELECT ownerAccount FROM calendars WHERE _id = ?";
        let rows = self.sql(env, sql, &[Value::Int(calendar)])?;
        let owner = rows.first().map_or(Value::Null, |r| r[0].clone());
        if !has(&row, "organizer") {
            set(&mut row, "organizer", owner.clone());
        }
        if !has(&row, "isorganizer") {
            let same = text_of(&row, "organizer").as_deref() == Some(owner.to_text().text().as_ref());
            set(&mut row, "isorganizer", Value::Int(same.into()));
        }
        self.resolve_color(env, Kind::Events, &mut row, Some(calendar))?;
        if !with_account {
            set(&mut row, "dirty", Value::Int(1));
        }
        let id = self.store.insert(env, "events", &row)?;
        self.note_last_date(env, id)?;
        Ok(id)
    }

    /// The columns of a table that have a value in one row, by their names in small letters.
    fn whole(&self, env: &Env, id: i64) -> Result<Row, Thrown> {
        let names = self.sql(env, "SELECT name FROM pragma_table_info('events')", &[])?;
        let rows = self.sql(env, "SELECT * FROM events WHERE _id = ?", &[Value::Int(id)])?;
        let Some(row) = rows.into_iter().next() else {
            return Err(env.throw_argument(&format!("no event has the number {id}")));
        };
        let names = names.iter().map(|n| n[0].to_text().text().to_lowercase());
        Ok(names.zip(row).filter(|(name, value)| name != "_id" && !value.is_null()).collect())
    }

    pub(super) fn change_event(
        &self,
        env: &Env,
        id: i64,
        mut row: Row,
        with_account: bool,
    ) -> Result<(), Thrown> {
        let mut all = self.whole(env, id)?;
        for (name, value) in &row {
            set(&mut all, name, value.clone());
        }
        if !with_account {
            if let Some(fault) = fault(&all) {
                return Err(env.throw_argument(&fault));
            }
            set(&mut row, "dirty", Value::Int(1));
        }
        self.resolve_color(env, Kind::Events, &mut row, number_of(&all, "calendar_id"))?;
        self.store.update(env, "events", id, &row)?;
        self.note_last_date(env, id)
    }

    /// Adds an event that replaces one repetition of another, or all from one on if it has a rule of its own.
    pub(super) fn add_exception(&self, env: &Env, original: i64, row: Row) -> Result<i64, Thrown> {
        let Some(time) = number_of(&row, "originalinstancetime") else {
            return Err(env.throw_argument("Exceptions must specify originalInstanceTime"));
        };
        let old = self.whole(env, original)?;
        let Some(rule) = text_of(&old, "rrule") else {
            return Err(env.throw_argument(&format!("event {original} does not repeat")));
        };
        let length = Event {
            start: number_of(&old, "dtstart").unwrap_or_default(),
            end: number_of(&old, "dtend"),
            duration: text_of(&old, "duration"),
            all_day: number_of(&old, "allday") == Some(1),
            ..Event::default()
        }
        .length();
        let follows = has(&row, "rrule");
        let mut new = old.clone();
        new.retain(|(name, _)| {
            !["_sync_id", "lastdate", "rrule", "rdate", "exrule", "exdate"].contains(&name.as_str())
        });
        set(&mut new, "dtstart", Value::Int(time));
        for (name, value) in row {
            set(&mut new, &name, value);
        }
        if follows {
            new.retain(|(name, _)| name != "originalinstancetime");
            if !has(&new, "duration") {
                new.retain(|(name, _)| name != "dtend");
                set(&mut new, "duration", Value::from(format!("P{}S", length / 1000).as_str()));
            }
        } else {
            let start = number_of(&new, "dtstart").unwrap_or(time);
            let end =
                number_of(&new, "dtend").filter(|end| *end >= start && text_of(&old, "dtend").is_none());
            new.retain(|(name, _)| name != "duration");
            set(&mut new, "dtend", Value::Int(end.unwrap_or(start + length)));
            set(&mut new, "original_id", Value::Int(original));
            let name = old.iter().find(|(n, _)| n == "_sync_id").map_or(Value::Null, |(_, v)| v.clone());
            set(&mut new, "original_sync_id", name);
            let whole_day = number_of(&old, "allday").unwrap_or(0);
            set(&mut new, "originalallday", Value::Int(whole_day));
            // A second change of the same repetition replaces the first.
            let sql = "DELETE FROM events WHERE original_id = ? AND originalInstanceTime = ?";
            self.sql(env, sql, &[Value::Int(original), Value::Int(time)])?;
        }
        let id = self.add_event(env, new, false)?;
        for (table, columns) in [
            ("reminders", "minutes, method"),
            ("attendees", "attendeeName, attendeeEmail, attendeeStatus, attendeeRelationship, attendeeType"),
        ] {
            let sql = format!(
                "INSERT INTO {table} (event_id, {columns}) SELECT {id}, {columns} FROM {table} WHERE event_id = {original}"
            );
            self.sql(env, &sql, &[])?;
        }
        if follows {
            let sql = "UPDATE events SET rrule = ? WHERE _id = ?";
            self.sql(env, sql, &[Value::from(cut(&rule, time).as_str()), Value::Int(original)])?;
            self.note_last_date(env, original)?;
        }
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(values: &[(&str, &str)]) -> Row {
        values.iter().map(|(n, v)| ((*n).to_owned(), Value::from(*v))).collect()
    }

    #[test]
    fn names_what_is_wrong() {
        let good = [("calendar_id", "1"), ("eventtimezone", "UTC"), ("dtstart", "5"), ("dtend", "9")];
        assert_eq!(fault(&row(&good)), None);
        let without = |name: &str| {
            let left: Vec<_> = good.iter().copied().filter(|(n, _)| *n != name).collect();
            fault(&row(&left)).unwrap_or_default()
        };
        assert_eq!(without("eventtimezone"), "Event values must include an eventTimezone");
        assert_eq!(without("dtstart"), "DTSTART cannot be empty.");
        assert_eq!(without("dtend"), "DTEND and DURATION cannot both be null for an event.");
        let with = |name, value| fault(&row(&[&good[..], &[(name, value)]].concat())).unwrap_or_default();
        assert_eq!(with("duration", "P1D"), "Cannot have both DTEND and DURATION in an event");
        assert_eq!(with("rrule", "FREQ=OFTEN"), "Invalid recurrence rule: FREQ=OFTEN");
    }

    #[test]
    fn ends_a_rule_earlier() {
        let time = 1_704_099_600_000;
        assert_eq!(
            cut("FREQ=DAILY;COUNT=9;INTERVAL=2", time),
            "FREQ=DAILY;INTERVAL=2;UNTIL=20240101T085959Z"
        );
    }
}
