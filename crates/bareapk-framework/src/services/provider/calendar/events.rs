//! Events: what a new or changed one must have, repetitions that differ from the others, and when an event ends for good.

use std::collections::{HashMap, HashSet};

use bareapk_sql::Value;
use bareapk_vm::{Env, Thrown};

use super::instances::{Event, JavaClocks, parse_duration};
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

/// What is wrong with the rules of an event. Nobody can write such ones.
fn rule_fault(row: &Row) -> Option<String> {
    let repeats =
        Event { rules: text_of(row, "rrule"), not_rules: text_of(row, "exrule"), ..Event::default() };
    let text = || format!("Invalid recurrence rule: {}", text_of(row, "rrule").unwrap_or_default());
    (!repeats.is_valid()).then(text)
}

/// What a program that synchronizes has taken over is changed by nobody any more.
pub(super) fn forget_mutators(row: &mut Row) {
    if number_of(row, "dirty") == Some(0) && !row.iter().any(|(name, _)| name == "mutators") {
        set(row, "mutators", Value::Null);
    }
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
    if let Some(fault) = rule_fault(row) {
        return Some(fault);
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
    /// `seen` leaves out the calendars that a person has hidden.
    pub(super) fn occurrences(
        &self,
        env: &Env,
        (from, to): (i64, i64),
        seen: bool,
    ) -> Result<Vec<(Event, i64)>, Thrown> {
        let clocks = JavaClocks(env);
        // Only calendars that are synchronized have repetitions, as on a phone.
        let sql = format!(
            "SELECT {TIMES} FROM all_events WHERE sync_events <> 0 AND visible >= {} AND deleted = 0 AND coalesce(eventStatus, 0) <> \
             {CANCELED} AND dtstart <= ? AND (lastDate IS NULL OR lastDate >= ?) ORDER BY _id",
            i32::from(seen)
        );
        let events = self.sql(env, &sql, &[Value::Int(to), Value::Int(from)])?;
        let sql = "SELECT original_id, originalInstanceTime FROM events WHERE originalInstanceTime IS NOT NULL AND \
                   original_id IS NOT NULL";
        let mut changed: HashMap<i64, HashSet<i64>> = HashMap::new();
        for row in self.sql(env, sql, &[])? {
            changed.entry(row[0].to_int()).or_default().insert(row[1].to_int());
        }
        let mut out = Vec::new();
        for row in events {
            let Some(event) = event_of(&row) else { continue };
            let changed = changed.get(&event.id);
            let starts = event.starts(&clocks, from.saturating_sub(event.length()), to)?;
            let own = starts.into_iter().filter(|start| !changed.is_some_and(|all| all.contains(start)));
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

    /// Adds an event. One that says how the owner of its calendar has answered gets the owner as an attendee.
    pub(super) fn add_event(&self, env: &Env, row: Row, with_account: bool) -> Result<i64, Thrown> {
        let answer = number_of(&row, "selfattendeestatus");
        let id = self.store_event(env, row, with_account)?;
        if let Some(answer) = answer {
            // `ATTENDEE_RELATIONSHIP_ATTENDEE` and `TYPE_NONE`.
            let sql = "INSERT INTO attendees (event_id, attendeeEmail, attendeeStatus, attendeeRelationship, attendeeType) \
                       SELECT e._id, c.ownerAccount, ?, 1, 0 FROM events e JOIN calendars c ON c._id = e.calendar_id \
                       WHERE e._id = ? AND c.ownerAccount IS NOT NULL";
            self.sql(env, sql, &[Value::Int(answer), Value::Int(id)])?;
        }
        Ok(id)
    }

    /// Connects a repetition that differs with its event. A server can send the two in any order, and names the event as it
    /// knows it.
    fn connect(&self, env: &Env, row: &mut Row, calendar: i64) -> Result<(), Thrown> {
        let calendar = Value::Int(calendar);
        let (id, name) = (number_of(row, "original_id"), text_of(row, "original_sync_id"));
        let found = match (id, name.filter(|name| !name.is_empty())) {
            (None, Some(name)) => {
                let sql = "SELECT _id FROM events WHERE _sync_id = ? AND calendar_id = ?";
                self.sql(env, sql, &[Value::from(name.as_str()), calendar])?
            }
            (Some(id), None) => {
                let sql = "SELECT _sync_id FROM events WHERE _id = ? AND _sync_id IS NOT NULL";
                self.sql(env, sql, &[Value::Int(id)])?
            }
            _ => return Ok(()),
        };
        if let Some(found) = found.first() {
            set(row, if id.is_none() { "original_id" } else { "original_sync_id" }, found[0].clone());
        }
        Ok(())
    }

    fn store_event(&self, env: &Env, mut row: Row, with_account: bool) -> Result<i64, Thrown> {
        // The reminders decide about it.
        row.retain(|(name, _)| name != "hasalarm");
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
        let fault = if with_account { rule_fault(&row) } else { fault(&row) };
        if let Some(fault) = fault {
            return Err(env.throw_argument(&fault));
        }
        let Some(calendar) = number_of(&row, "calendar_id") else {
            return Err(env.throw_argument("New events must specify a calendar id"));
        };
        let sql = "SELECT ownerAccount FROM calendars WHERE _id = ?";
        let rows = self.sql(env, sql, &[Value::Int(calendar)])?;
        if !has(&row, "organizer") {
            set(&mut row, "organizer", rows.first().map_or(Value::Null, |r| r[0].clone()));
        }
        self.resolve_color(env, Kind::Events, &mut row, Some(calendar))?;
        self.connect(env, &mut row, calendar)?;
        let id = self.store.insert(env, "events", &row)?;
        if !with_account {
            self.note_change(env, "events", id)?;
        }
        if has(&row, "_sync_id") && (has(&row, "rrule") || has(&row, "rdate")) {
            let sql = "UPDATE events SET original_id = ?1 WHERE calendar_id = ?2 AND original_sync_id = \
                       (SELECT _sync_id FROM events WHERE _id = ?1)";
            self.sql(env, sql, &[Value::Int(id), Value::Int(calendar)])?;
        }
        self.note_last_date(env, id)?;
        Ok(id)
    }

    /// Marks a row that an app has changed, for the program that synchronizes it with a server.
    pub(super) fn note_change(&self, env: &Env, table: &str, id: i64) -> Result<(), Thrown> {
        let sql = format!(
            "UPDATE {table} SET dirty = 1, mutators = CASE WHEN coalesce(mutators, '') = '' THEN ?1 WHEN ',' || mutators || ',' \
             LIKE '%,' || ?1 || ',%' THEN mutators ELSE mutators || ',' || ?1 END WHERE _id = ?2"
        );
        self.sql(env, &sql, &[Value::from(self.package.as_str()), Value::Int(id)]).map(drop)
    }

    /// Deletes an event. One that a server knows stays with a mark until the program that synchronizes it deletes it.
    pub(super) fn delete_event(&self, env: &Env, id: i64, with_account: bool) -> Result<(), Thrown> {
        let own = [Value::Int(id)];
        let rows = self.sql(env, "SELECT coalesce(_sync_id, '') = '' FROM events WHERE _id = ?", &own)?;
        let Some(is_local) = rows.first().map(|row| row[0].to_int() != 0) else { return Ok(()) };
        let mut all = Vec::new();
        if with_account || is_local {
            all.push("DELETE FROM events WHERE _id = ?");
            if is_local {
                // Changed repetitions go with their event.
                all.push("DELETE FROM events WHERE original_id = ?");
            }
        } else {
            self.note_change(env, "events", id)?;
            all.push("UPDATE events SET deleted = 1 WHERE _id = ?");
            all.push("DELETE FROM events WHERE original_id = ? AND _sync_id IS NULL");
            all.push("DELETE FROM reminders WHERE event_id = ?");
            all.push("DELETE FROM calendar_alerts WHERE event_id = ?");
            all.push("DELETE FROM extendedproperties WHERE event_id = ?");
        }
        all.into_iter().try_for_each(|sql| self.sql(env, sql, &own).map(drop))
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
        row.retain(|(name, _)| name != "hasalarm");
        let mut all = self.whole(env, id)?;
        for (name, value) in &row {
            set(&mut all, name, value.clone());
        }
        if let Some(fault) = if with_account { rule_fault(&all) } else { fault(&all) } {
            return Err(env.throw_argument(&fault));
        }
        if with_account {
            forget_mutators(&mut row);
        }
        self.resolve_color(env, Kind::Events, &mut row, number_of(&all, "calendar_id"))?;
        self.store.update(env, "events", id, &row)?;
        if !with_account {
            self.note_change(env, "events", id)?;
        }
        self.note_last_date(env, id)
    }

    /// Adds an event that replaces one repetition of another, or all from one on if it has a rule of its own.
    pub(super) fn add_exception(
        &self,
        env: &Env,
        original: i64,
        mut row: Row,
        with_account: bool,
    ) -> Result<i64, Thrown> {
        let Some(time) = number_of(&row, "originalinstancetime") else {
            return Err(env.throw_argument("Exceptions must specify originalInstanceTime"));
        };
        let old = self.whole(env, original)?;
        let Some(rule) = text_of(&old, "rrule") else {
            return Err(env.throw_argument(&format!("event {original} does not repeat")));
        };
        let follows = has(&row, "rrule");
        if follows && number_of(&old, "dtstart") == Some(time) {
            // All repetitions change, and the event stays the same one.
            row.retain(|(name, _)| name != "originalinstancetime");
            self.change_event(env, original, row, with_account)?;
            return Ok(original);
        }
        let given = text_of(&row, "duration").and_then(|text| parse_duration(&text));
        let answer = number_of(&row, "selfattendeestatus");
        let length = given.unwrap_or_else(|| {
            Event {
                start: number_of(&old, "dtstart").unwrap_or_default(),
                end: number_of(&old, "dtend"),
                duration: text_of(&old, "duration"),
                all_day: number_of(&old, "allday") == Some(1),
                ..Event::default()
            }
            .length()
        });
        let mut new = old.clone();
        new.retain(|(name, _)| {
            const OWN: [&str; 7] = ["_sync_id", "lastdate", "mutators", "rrule", "rdate", "exrule", "exdate"];
            !OWN.contains(&name.as_str()) && !name.starts_with("sync_data")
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
        let id = self.store_event(env, new, with_account)?;
        for (table, columns) in [
            ("reminders", "minutes, method"),
            ("extendedproperties", "name, value"),
            (
                "attendees",
                "attendeeName, attendeeEmail, attendeeStatus, attendeeRelationship, attendeeType, attendeeIdentity, \
                 attendeeIdNamespace",
            ),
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
            if !with_account {
                self.note_change(env, "events", original)?;
            }
        }
        if let Some(answer) = answer {
            let sql = "UPDATE attendees SET attendeeStatus = ? WHERE event_id = ? AND attendeeEmail = (SELECT c.ownerAccount \
                       FROM calendars c, events e WHERE e._id = attendees.event_id AND c._id = e.calendar_id) COLLATE NOCASE";
            self.sql(env, sql, &[Value::Int(answer), Value::Int(id)])?;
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
