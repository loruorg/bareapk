//! The events that the phone has from the start. They are in its own calendar.

use bareapk_control::phone::Event;
use bareapk_sql::Value;
use bareapk_vm::{Env, Thrown};

use super::super::given::{List, time};
use super::super::rows::{Row, Store};
use super::instances::{Clocks, JavaClocks};
use super::rule::DAY;
use super::{Calendar, schema};

const DAY_MS: i64 = DAY * 1000;
/// `Events.STATUS_CONFIRMED`.
const CONFIRMED: i64 = 1;

/// The begin and the end of an event in whole days, which count in UTC. A time at which a day begins on the clock of the phone stands
/// for that day too.
fn whole_days(clocks: &dyn Clocks, zone: &str, (from, to): (i64, i64)) -> Result<(i64, i64), Thrown> {
    let on_the_clock = |time: i64| -> Result<i64, Thrown> {
        if time % DAY_MS == 0 { Ok(time) } else { Ok(time.saturating_add(clocks.offset(zone, time)?)) }
    };
    let from = on_the_clock(from)?.div_euclid(DAY_MS).saturating_mul(DAY_MS);
    let to = on_the_clock(to)?.saturating_add(DAY_MS - 1).div_euclid(DAY_MS).saturating_mul(DAY_MS);
    Ok((from, to.max(from.saturating_add(DAY_MS))))
}

fn row_of(clocks: &dyn Clocks, zone: &str, calendar: i64, event: &Event) -> Result<Row, Thrown> {
    let times = (time(event.starts_at), time(event.ends_at));
    let is_all_day = event.is_all_day.unwrap_or_default();
    let (from, to) = if is_all_day { whole_days(clocks, zone, times)? } else { times };
    let row = [
        ("calendar_id", Value::Int(calendar)),
        ("title", Value::from(event.title.as_str())),
        ("eventlocation", Value::from(event.place.as_deref())),
        ("dtstart", Value::Int(from)),
        ("dtend", Value::Int(to)),
        ("allday", Value::from(is_all_day)),
        ("eventtimezone", Value::from(if is_all_day { "UTC" } else { zone })),
        ("eventstatus", Value::Int(CONFIRMED)),
    ];
    Ok(row.into_iter().map(|(name, value)| (name.to_owned(), value)).collect())
}

impl List for Calendar {
    type Entry = Event;

    fn store(&self) -> &Store {
        &self.store
    }

    fn entries(&self) -> Vec<Event> {
        self.session.device.phone().calendar.clone().unwrap_or_default()
    }

    fn add(&self, env: &Env, event: &Event) -> Result<i64, Thrown> {
        let calendar = match self.own_calendar(env)? {
            Some(calendar) => calendar,
            None => {
                self.sql(env, schema::OWN_CALENDAR, &[])?;
                self.own_calendar(env)?.unwrap_or_default()
            }
        };
        // No app has made it, so it has no mark of one.
        self.add_event(env, row_of(&JavaClocks(env), &self.zone(env)?, calendar, event)?, true)
    }

    fn remove(&self, env: &Env, event: i64) -> Result<(), Thrown> {
        self.delete_event(env, event, true)
    }
}

impl Calendar {
    /// The calendar that belongs to the phone and to no account. An app can delete it.
    fn own_calendar(&self, env: &Env) -> Result<Option<i64>, Thrown> {
        let sql = "SELECT _id FROM calendars WHERE account_name = 'Phone' AND account_type = 'LOCAL' AND deleted = 0 ORDER \
                   BY _id LIMIT 1";
        Ok(self.sql(env, sql, &[])?.first().map(|row| row[0].to_int()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::provider::rows::text_of;

    /// Two hours before UTC, as Berlin in summer.
    struct Summer;

    impl Clocks for Summer {
        fn offset(&self, _: &str, _: i64) -> Result<i64, Thrown> {
            Ok(2 * 3_600_000)
        }
    }

    #[test]
    fn whole_days_count_in_utc() {
        const HOUR: i64 = 3_600_000;
        let days = |from, to| whole_days(&Summer, "x", (from, to)).ok();
        assert_eq!(days(5 * DAY_MS, 6 * DAY_MS), Some((5 * DAY_MS, 6 * DAY_MS)));
        // From midnight to midnight on the clock of the phone.
        assert_eq!(days(5 * DAY_MS - 2 * HOUR, 7 * DAY_MS - 2 * HOUR), Some((5 * DAY_MS, 7 * DAY_MS)));
        assert_eq!(days(5 * DAY_MS, 5 * DAY_MS), Some((5 * DAY_MS, 6 * DAY_MS)));
        assert_eq!(days(5 * DAY_MS, 5 * DAY_MS + 20 * HOUR), Some((5 * DAY_MS, 6 * DAY_MS)));
    }

    #[test]
    fn an_event_has_its_zone() {
        let mut event = Event {
            title: "Lunch".into(),
            starts_at: 5,
            ends_at: 9,
            is_all_day: None,
            place: Some("Moon".into()),
        };
        let columns = ["title", "eventlocation", "dtstart", "dtend", "allday", "eventtimezone"];
        let values = |event: &Event| {
            let row = row_of(&Summer, "Europe/Berlin", 1, event).unwrap_or_default();
            columns.map(|name| text_of(&row, name).unwrap_or_default())
        };
        assert_eq!(values(&event), ["Lunch", "Moon", "5", "9", "0", "Europe/Berlin"]);
        event.is_all_day = Some(true);
        assert_eq!(values(&event), ["Lunch", "Moon", "0", "86400000", "1", "UTC"]);
    }
}
