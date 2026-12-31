//! Reminders: when the time of one comes, its row is in `calendar_alerts` and the apps hear it.

use std::collections::HashSet;
use std::sync::Arc;

use bareapk_sql::Value;
use bareapk_vm::{Env, Thrown};

use super::{AUTHORITY, Calendar, Uri};
use crate::services::activity::broadcasts::broadcasts;
use crate::services::alarm;

const MINUTE: i64 = 60_000;
/// How far ahead events are looked at. The next look comes before the end of this time.
const AHEAD: i64 = 7 * 24 * 60 * MINUTE;
/// A reminder that is not older than this still comes, when its event is not over. The device can have been off.
const LATE: i64 = 2 * 60 * MINUTE;
/// `Reminders.MINUTES_DEFAULT` stands for the choice of the calendar.
const DEFAULT_MINUTES: i64 = 10;
/// Four weeks, the longest time before an event that calendars offer.
const MOST_MINUTES: i64 = 28 * 24 * 60;

struct Alert {
    event: i64,
    begin: i64,
    end: i64,
    minutes: i64,
    time: i64,
}

impl Calendar {
    /// The reminders that come after one time and not after another. The earliest is the first.
    fn alerts(&self, env: &Env, after: i64, until: i64) -> Result<Vec<Alert>, Thrown> {
        // `Reminders.METHOD_DEFAULT` and `METHOD_ALERT`. Mails and messages are for a server.
        let sql = "SELECT event_id, minutes FROM reminders WHERE method IN (0, 1)";
        let reminders = self.sql(env, sql, &[])?;
        if reminders.is_empty() {
            return Ok(Vec::new());
        }
        let now: i64 = env.call_static("java/lang/System", "currentTimeMillis", "()J", ())?;
        let sql =
            "SELECT event_id, begin, alarmTime FROM calendar_alerts WHERE alarmTime > ? AND alarmTime <= ?";
        let known: HashSet<[i64; 3]> = self
            .sql(env, sql, &[Value::Int(after), Value::Int(until)])?
            .iter()
            .map(|row| [row[0].to_int(), row[1].to_int(), row[2].to_int()])
            .collect();
        let mut out = Vec::new();
        for (event, begin) in self.occurrences(env, (after, until + MOST_MINUTES * MINUTE), true)? {
            for reminder in reminders.iter().filter(|r| r[0].to_int() == event.id) {
                let given = Some(reminder[1].to_int()).filter(|m| (0..=MOST_MINUTES).contains(m));
                let minutes = given.unwrap_or(DEFAULT_MINUTES);
                let time = begin - minutes * MINUTE;
                let end = begin + event.length();
                // One whose time has come now belongs to an event that can be over at once.
                let is_open = end >= now || now - time < 5 * MINUTE;
                let is_open = is_open && !known.contains(&[event.id, begin, time]);
                if time > after && time <= until && is_open {
                    out.push(Alert { event: event.id, begin, end, minutes, time });
                }
            }
        }
        out.sort_by_key(|a| a.time);
        Ok(out)
    }

    /// Waits for the next reminder. A change of the calendar begins a new wait.
    pub(in super::super) fn wait_for_reminder(self: &Arc<Self>, env: &Env) -> Result<(), Thrown> {
        let now: i64 = env.call_static("java/lang/System", "currentTimeMillis", "()J", ())?;
        self.wait_from(env, now - LATE)
    }

    fn wait_from(self: &Arc<Self>, env: &Env, from: i64) -> Result<(), Thrown> {
        let number = {
            let mut changes = self.changes.lock();
            *changes += 1;
            *changes
        };
        if self.sql(env, "SELECT 1 FROM reminders LIMIT 1", &[])?.is_empty() {
            return Ok(());
        }
        let next = self.alerts(env, from, from + AHEAD)?.first().map_or(from + AHEAD, |a| a.time);
        let now: i64 = env.call_static("java/lang/System", "currentTimeMillis", "()J", ())?;
        let own = self.clone();
        alarm::after(env, (next - now).max(0), move |env| {
            if *own.changes.lock() != number {
                return Ok(());
            }
            for alert in own.alerts(env, from, next)? {
                own.remind(env, &alert)?;
            }
            own.wait_from(env, next)
        });
        Ok(())
    }

    fn remind(&self, env: &Env, alert: &Alert) -> Result<(), Thrown> {
        let sql = "INSERT OR IGNORE INTO calendar_alerts (event_id, begin, end, alarmTime, creationTime, receivedTime, \
                   notifyTime, state, minutes) VALUES (?, ?, ?, ?, ?, ?, ?, 1, ?)";
        let Alert { event, begin, end, minutes, time } = *alert;
        let values = [event, begin, end, time, time, time, time, minutes].map(Value::Int);
        self.sql(env, sql, &values)?;
        // `CalendarContract.ACTION_EVENT_REMINDER`.
        broadcasts(env).send_system(env, "android.intent.action.EVENT_REMINDER", |intent| {
            let address = Uri::object(env, &format!("content://{AUTHORITY}/{time}"))?;
            let types = "(Landroid/net/Uri;)Landroid/content/Intent;";
            env.call::<bareapk_vm::Ref>(intent, "setData", types, (address,))?;
            let key = env.new_string("alarmTime")?;
            let types = "(Ljava/lang/String;J)Landroid/content/Intent;";
            env.call::<bareapk_vm::Ref>(intent, "putExtra", types, (key, time)).map(drop)
        })
    }
}
