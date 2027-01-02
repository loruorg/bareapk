//! `CalendarContract`: the calendars, events and reminders that the app and a controller have entered.

mod alerts;
mod events;
mod given;
mod instances;
mod rule;
mod schema;

use std::sync::Arc;

use bareapk_sql::Value;
use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::Mutex;

use self::events::forget_mutators;
use self::instances::{JavaClocks, device_zone, start_of_day};
use super::given::follow;
use super::once::Once;
use super::rows::{Condition, Row, Store, set, text_of, values_of};
use super::{Provider, Query, Uri};
use crate::services::activity::broadcasts::broadcasts;
use crate::session::Session;

pub(super) const AUTHORITY: &str = "com.android.calendar";
/// Name of the database in the profile.
pub(super) const FILE: &str = "calendar.db";

/// Columns that only a caller with an account may write.
const FOR_ACCOUNTS: [&str; 15] = [
    "account_name",
    "account_type",
    "_sync_id",
    "dirty",
    "mutators",
    "ownerAccount",
    "maxReminders",
    "allowedReminders",
    "canModifyTimeZone",
    "canOrganizerRespond",
    "canPartiallyUpdate",
    "calendar_location",
    "calendar_timezone",
    "calendar_access_level",
    "deleted",
];

/// What can be asked and changed. Its name is the first part of an address.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Calendars,
    Events,
    Attendees,
    Reminders,
    Properties,
    Alerts,
    Colors,
    /// What a program that synchronizes remembers for each account.
    SyncState,
    /// Settings of the calendar: the time zone in which it shows events.
    Settings,
}

impl Kind {
    fn of(name: &str) -> Option<Kind> {
        Some(match name {
            "calendars" | "calendar_entities" => Kind::Calendars,
            "events" | "event_entities" => Kind::Events,
            "attendees" => Kind::Attendees,
            "reminders" => Kind::Reminders,
            "extendedproperties" => Kind::Properties,
            "calendar_alerts" => Kind::Alerts,
            "colors" => Kind::Colors,
            "syncstate" => Kind::SyncState,
            "properties" => Kind::Settings,
            _ => return None,
        })
    }

    fn table(self) -> &'static str {
        match self {
            Kind::Calendars => "calendars",
            Kind::Events => "events",
            Kind::Attendees => "attendees",
            Kind::Reminders => "reminders",
            Kind::Properties => "extendedproperties",
            Kind::Alerts => "calendar_alerts",
            Kind::Colors => "colors",
            Kind::SyncState => "sync_state",
            Kind::Settings => "properties",
        }
    }

    /// The table with the columns that a question can name.
    fn view(self) -> &'static str {
        match self {
            Kind::Calendars => "all_calendars",
            Kind::Events => "all_events",
            Kind::Attendees => "all_attendees",
            Kind::Reminders => "all_reminders",
            Kind::Alerts => "all_alerts",
            Kind::Properties | Kind::Colors | Kind::SyncState | Kind::Settings => self.table(),
        }
    }

    /// Name of the class in `CalendarContract`, for messages.
    fn name(self) -> &'static str {
        match self {
            Kind::Calendars => "Calendars",
            Kind::Events => "Events",
            Kind::Attendees => "Attendees",
            Kind::Reminders => "Reminders",
            Kind::Properties => "ExtendedProperties",
            Kind::Alerts => "CalendarAlerts",
            Kind::Colors => "Colors",
            Kind::SyncState => "SyncState",
            Kind::Settings => "CalendarCache",
        }
    }

    /// If only a program that synchronizes may change it.
    fn is_for_accounts(self) -> bool {
        matches!(self, Kind::Properties | Kind::Colors | Kind::SyncState)
    }

    /// If its rows say something about an event.
    fn is_of_event(self) -> bool {
        matches!(self, Kind::Attendees | Kind::Reminders | Kind::Properties)
    }
}

/// What an address names.
#[derive(Debug, PartialEq)]
enum Target {
    Rows(Kind, Option<i64>),
    /// Repetitions between two times in milliseconds, or between two Julian days. The text is to be found in them.
    Instances {
        from: i64,
        to: i64,
        by_day: bool,
        text: Option<String>,
    },
    /// The days between two Julian days that have events.
    BusyDays {
        from: i64,
        to: i64,
    },
    /// A change of one repetition of an event.
    Exception(i64),
    /// An event that is such a change.
    Changed(i64),
}

fn target(uri: &Uri) -> Option<Target> {
    let number = |text: &str| text.parse::<i64>().ok();
    Some(match uri.parts()[..] {
        ["instances", "when", from, to] => {
            Target::Instances { from: number(from)?, to: number(to)?, by_day: false, text: None }
        }
        ["instances", "whenbyday", from, to] => {
            Target::Instances { from: number(from)?, to: number(to)?, by_day: true, text: None }
        }
        ["instances", "search", from, to, text] => {
            Target::Instances { from: number(from)?, to: number(to)?, by_day: false, text: Some(text.into()) }
        }
        ["instances", "searchbyday", from, to, text] => {
            Target::Instances { from: number(from)?, to: number(to)?, by_day: true, text: Some(text.into()) }
        }
        ["instances", "groupbyday", from, to] => Target::BusyDays { from: number(from)?, to: number(to)? },
        ["exception", id] => Target::Exception(number(id)?),
        ["exception", of, id] => number(of).and(number(id)).map(Target::Changed)?,
        ["calendar_alerts", "by_instance"] => Target::Rows(Kind::Alerts, None),
        [name] => Target::Rows(Kind::of(name)?, None),
        [name, id] => Target::Rows(Kind::of(name)?, Some(number(id)?)),
        _ => return None,
    })
}

/// The account that a caller speaks for with `caller_is_syncadapter`.
struct Account {
    name: String,
    kind: String,
}

fn parameter(uri: &Uri, name: &str) -> Option<String> {
    uri.parameters.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone()).filter(|v| !v.is_empty())
}

fn account(env: &Env, uri: &Uri) -> Result<Option<Account>, Thrown> {
    if !parameter(uri, "caller_is_syncadapter").is_some_and(|v| v != "false" && v != "0") {
        return Ok(None);
    }
    match (parameter(uri, "account_name"), parameter(uri, "account_type")) {
        (Some(name), Some(kind)) => Ok(Some(Account { name, kind })),
        _ => {
            Err(env.throw_argument(&format!("Sync adapters must specify an account and account type: {uri}")))
        }
    }
}

/// Only a caller with an account may write some columns.
fn check_columns(env: &Env, kind: Kind, row: &Row) -> Result<(), Thrown> {
    if kind.is_for_accounts() {
        return Err(env.throw_argument(&format!("Only sync adapters may write to {}", kind.name())));
    }
    let (columns, more) = match kind {
        Kind::Calendars => (&FOR_ACCOUNTS[..], "cal_sync"),
        Kind::Events => (&["_sync_id", "dirty", "mutators"][..], "sync_data"),
        _ => return Ok(()),
    };
    let given = |column: &&&str| row.iter().any(|(name, _)| name.eq_ignore_ascii_case(column));
    let named = columns.iter().find(given).map(|c| (*c).to_owned());
    match named.or_else(|| Some(row.iter().find(|(name, _)| name.starts_with(more))?.0.clone())) {
        Some(name) => Err(env.throw_argument(&format!("Only sync adapters may write to {name}"))),
        None => Ok(()),
    }
}

fn row_of(env: &Env, values: Ref) -> Result<Row, Thrown> {
    let mut row = values_of(env, values)?;
    // The number of a row belongs to the table.
    row.retain(|(name, _)| name != "_id");
    Ok(row)
}

pub(crate) struct Calendar {
    store: Store,
    session: Arc<Session>,
    /// The package of the app, which stands in the rows that it changes.
    package: String,
    /// The table of repetitions belongs to one question at a time.
    asked: Mutex<()>,
    /// Counts changes, so that an older wait for a reminder ends.
    changes: Mutex<u64>,
}

/// The calendar of the session.
pub(super) fn calendar(env: &Env, session: &Arc<Session>) -> Result<Arc<Calendar>, Thrown> {
    env.vm().extension::<Once<Calendar>>().get(env, || open(env, session).map(Arc::new))
}

pub(super) fn open(env: &Env, session: &Arc<Session>) -> Result<Calendar, Thrown> {
    let store = Store::open(env, &session.options.profile.join(FILE), schema::TABLES, &schema::UPGRADES)?;
    let package = session.app.package().to_owned();
    let (session, asked, changes) = (session.clone(), Mutex::default(), Mutex::default());
    let made = Calendar { store, session, package, asked, changes };
    follow(env, &made)?;
    Ok(made)
}

impl Calendar {
    fn unknown(env: &Env, uri: &Uri) -> Thrown {
        env.throw_argument(&format!("Unknown URL {uri}"))
    }

    fn sql(&self, env: &Env, sql: &str, values: &[Value]) -> Result<Vec<Vec<Value>>, Thrown> {
        self.store.sql(env, sql, values)
    }

    /// Tells everybody that the calendar has changed, and waits for the next reminder.
    fn changed(self: &Arc<Self>, env: &Env) -> Result<(), Thrown> {
        let address = Uri::object(env, &format!("content://{AUTHORITY}"))?;
        crate::services::content::changed(env, address)?;
        broadcasts(env).send_system(env, "android.intent.action.PROVIDER_CHANGED", |intent| {
            let types = "(Landroid/net/Uri;)Landroid/content/Intent;";
            env.call::<Ref>(intent, "setData", types, (address,)).map(drop)
        })?;
        self.wait_for_reminder(env)
    }

    /// Brings the events to those that the phone has now, and tells who watches them.
    pub(super) fn phone_changed(self: &Arc<Self>, env: &Env) -> Result<(), Thrown> {
        follow(env, &**self)?;
        self.changed(env)
    }

    /// The time zone in which events are shown: that of the device, or the one that a person has chosen for the calendar.
    fn zone(&self, env: &Env) -> Result<String, Thrown> {
        let sql = "SELECT i.value FROM properties t, properties i WHERE t.key = 'timezoneType' AND t.value = 'home' AND i.key = \
                   'timezoneInstances' AND i.value <> ''";
        match self.sql(env, sql, &[])?.first() {
            Some(row) => Ok(row[0].to_text().text().into_owned()),
            None => device_zone(env),
        }
    }

    /// Puts the repetitions between two times into the table `instances`.
    fn fill(&self, env: &Env, from: i64, to: i64) -> Result<(), Thrown> {
        const ROWS: usize = 100;
        let clocks = JavaClocks(env);
        let zone = self.zone(env)?;
        self.sql(env, "DELETE FROM temp.instances", &[])?;
        let mut rows: Vec<String> = Vec::new();
        for (event, begin) in self.occurrences(env, (from, to), false)? {
            let end = begin + event.length();
            // Whole days are the same ones everywhere.
            let zone = if event.all_day { "UTC" } else { &zone };
            let d = instances::days(&clocks, zone, begin, end)?;
            rows.push(format!(
                "({}, {}, {begin}, {end}, {}, {}, {}, {})",
                rows.len() + 1,
                event.id,
                d.start_day,
                d.end_day,
                d.start_minute,
                d.end_minute
            ));
        }
        for some in rows.chunks(ROWS) {
            self.sql(env, &format!("INSERT INTO temp.instances VALUES {}", some.join(", ")), &[])?;
        }
        Ok(())
    }

    fn query_instances(
        &self,
        env: &Env,
        (from, to, by_day): (i64, i64, bool),
        text: Option<&str>,
        query: &Query,
    ) -> Result<Ref, Thrown> {
        let _asked = env.blocking(|| self.asked.lock());
        let mut condition = if by_day {
            let (clocks, zone) = (JavaClocks(env), self.zone(env)?);
            let begin = start_of_day(&clocks, &zone, from)?.min(start_of_day(&clocks, "UTC", from)?);
            let next = to.saturating_add(1);
            let end = start_of_day(&clocks, &zone, next)?.max(start_of_day(&clocks, "UTC", next)?);
            self.fill(env, begin, end)?;
            Condition::new(format!("startDay <= {to} AND endDay >= {from}"), Vec::new())
        } else {
            self.fill(env, from, to)?;
            Condition::new(format!("begin <= {to} AND end >= {from}"), Vec::new())
        };
        for word in text.unwrap_or_default().split_whitespace() {
            const COLUMNS: [&str; 3] = ["title", "description", "eventLocation"];
            let pattern = format!("%{}%", word.replace(['%', '_'], "").trim_matches('"'));
            let any = COLUMNS.map(|c| format!("{c} LIKE ?")).join(" OR ");
            condition.sql += &format!(" AND ({any})");
            condition.values.extend(COLUMNS.map(|_| Value::from(pattern.as_str())));
        }
        let order = if text.is_some() { "begin ASC" } else { "" };
        self.store.select(env, "all_instances", &condition, query, order, None)
    }

    fn query_days(&self, env: &Env, from: i64, to: i64, query: &Query) -> Result<Ref, Thrown> {
        let _asked = env.blocking(|| self.asked.lock());
        let (clocks, zone) = (JavaClocks(env), self.zone(env)?);
        let end = start_of_day(&clocks, &zone, to.saturating_add(1))?;
        self.fill(env, start_of_day(&clocks, &zone, from)?, end)?;
        let table = "(SELECT DISTINCT startDay, endDay FROM all_instances WHERE visible = 1)";
        let days = Condition::new(format!("startDay <= {to} AND endDay >= {from}"), Vec::new());
        self.store.select(env, table, &days, query, "startDay", None)
    }

    /// The numbers of the rows that a caller means.
    fn chosen(
        &self,
        env: &Env,
        kind: Kind,
        id: Option<i64>,
        uri: &Uri,
        query: &Query,
    ) -> Result<Vec<i64>, Thrown> {
        let mut own = id.map_or_else(Condition::default, |id| Condition::number("_id", id));
        const OWNED: [Kind; 4] = [Kind::Calendars, Kind::Events, Kind::Colors, Kind::SyncState];
        if let Some(account) = account(env, uri)?.filter(|_| OWNED.contains(&kind)) {
            let both = "account_name = ? AND account_type = ?";
            own.sql = if own.sql.is_empty() { both.into() } else { format!("{} AND {both}", own.sql) };
            own.values = vec![Value::from(account.name.as_str()), Value::from(account.kind.as_str())];
        }
        self.store.numbers(env, "_id", kind.view(), &own, query)
    }

    /// Looks up the color for the number of a color, which an account defines.
    fn resolve_color(
        &self,
        env: &Env,
        kind: Kind,
        row: &mut Row,
        calendar: Option<i64>,
    ) -> Result<(), Thrown> {
        // `Colors.TYPE_CALENDAR` and `TYPE_EVENT`.
        let (number, color, of_type) = match kind {
            Kind::Calendars => ("calendar_color_index", "calendar_color", 0),
            Kind::Events => ("eventcolor_index", "eventcolor", 1),
            _ => return Ok(()),
        };
        let Some(index) = text_of(row, number).filter(|i| !i.is_empty()) else { return Ok(()) };
        // A new calendar names its account itself.
        let sql = "SELECT k.color FROM colors k WHERE k.color_type = ?1 AND k.color_index = ?2 AND (k.account_name = ?4 AND \
                   k.account_type = ?5 OR EXISTS (SELECT 1 FROM calendars c WHERE c._id = ?3 AND c.account_name = \
                   k.account_name AND c.account_type = k.account_type))";
        let own = |name| {
            let text = text_of(row, name).filter(|_| calendar.is_none());
            text.map_or(Value::Null, |text| Value::from(text.as_str()))
        };
        let values = [
            Value::Int(of_type),
            Value::from(index.as_str()),
            calendar.map_or(Value::Null, Value::Int),
            own("account_name"),
            own("account_type"),
        ];
        match self.sql(env, sql, &values)?.first() {
            Some(found) => set(row, color, found[0].clone()),
            None => {
                return Err(
                    env.throw_argument(&format!("Color with type {of_type} and index {index} not found"))
                );
            }
        }
        Ok(())
    }

    /// The calendars of an account go when the account does.
    pub(super) fn forget_account(self: &Arc<Self>, env: &Env, name: &str, kind: &str) -> Result<(), Thrown> {
        let own = [Value::from(name), Value::from(kind)];
        for table in ["calendars", "colors", "sync_state"] {
            let sql = format!("DELETE FROM {table} WHERE account_name = ? AND account_type = ?");
            self.sql(env, &sql, &own)?;
        }
        self.changed(env)
    }

    /// The answer of the owner of a calendar is the one of the event.
    fn note_own_answer(&self, env: &Env, event: i64) -> Result<(), Thrown> {
        let sql = "UPDATE events SET selfAttendeeStatus = coalesce((SELECT a.attendeeStatus FROM attendees \
                   a, calendars c WHERE a.event_id = events._id AND c._id = events.calendar_id AND a.attendeeEmail = \
                   c.ownerAccount COLLATE NOCASE LIMIT 1), selfAttendeeStatus) WHERE _id = ?";
        self.sql(env, sql, &[Value::Int(event)]).map(drop)
    }

    fn add(&self, env: &Env, kind: Kind, mut row: Row, account: Option<&Account>) -> Result<i64, Thrown> {
        match (kind, account) {
            (Kind::Colors, Some(account)) => return self.add_color(env, row, account),
            (Kind::SyncState, Some(account)) => {
                let own = [Value::from(account.name.as_str()), Value::from(account.kind.as_str())];
                self.sql(env, "DELETE FROM sync_state WHERE account_name = ? AND account_type = ?", &own)?;
                let [name, kind] = own;
                set(&mut row, "account_name", name);
                set(&mut row, "account_type", kind);
            }
            (Kind::Calendars, Some(account)) => {
                for (column, value) in [("account_name", &account.name), ("account_type", &account.kind)] {
                    if text_of(&row, column).is_none() {
                        set(&mut row, column, Value::from(value.as_str()));
                    }
                }
            }
            (Kind::Attendees | Kind::Reminders | Kind::Properties | Kind::Alerts, _) => {
                let event = text_of(&row, "event_id").and_then(|id| id.parse::<i64>().ok());
                let Some(event) = event else {
                    return Err(
                        env.throw_argument(&format!("{} values must contain an event_id", kind.name()))
                    );
                };
                if self.sql(env, "SELECT 1 FROM events WHERE _id = ?", &[Value::Int(event)])?.is_empty() {
                    // Android writes this to its log, and the caller gets no address.
                    return Ok(0);
                }
            }
            _ => {}
        }
        match kind {
            Kind::Events => return self.add_event(env, row, account.is_some()),
            Kind::Calendars => self.resolve_color(env, kind, &mut row, None)?,
            _ => {}
        }
        let id = self.store.insert(env, kind.table(), &row)?;
        if kind.is_of_event() {
            self.note_event(env, kind, id, account.is_some())?;
        }
        Ok(id)
    }

    /// The event of a row hears that something about it has changed.
    fn note_event(&self, env: &Env, kind: Kind, id: i64, with_account: bool) -> Result<(), Thrown> {
        let sql = format!("SELECT event_id FROM {} WHERE _id = ?", kind.table());
        let rows = self.sql(env, &sql, &[Value::Int(id)])?;
        let Some(event) = rows.first().map(|row| row[0].to_int()) else { return Ok(()) };
        if kind == Kind::Attendees {
            self.note_own_answer(env, event)?;
        }
        if with_account { Ok(()) } else { self.note_change(env, "events", event) }
    }

    /// Adds a color that an account offers for its calendars or events, each one once.
    fn add_color(&self, env: &Env, mut row: Row, account: &Account) -> Result<i64, Thrown> {
        let given = |name: &str| text_of(&row, name).filter(|text| !text.is_empty());
        let Some(index) = given("color_index") else {
            return Err(env.throw_argument("COLOR_INDEX must be non empty for new colors"));
        };
        let (Some(kind), Some(_)) = (given("color_type"), given("color")) else {
            return Err(env.throw_argument("New colors must contain COLOR_TYPE and COLOR"));
        };
        let own = [&account.name, &account.kind, &kind, &index].map(|text| Value::from(text.as_str()));
        let sql = "SELECT 1 FROM colors WHERE account_name = ? AND account_type = ? AND color_type = CAST(? AS INTEGER) AND \
                   color_index = ?";
        if !self.sql(env, sql, &own)?.is_empty() {
            let text =
                format!("color type {kind} and index {index} already exists for account and type provided");
            return Err(env.throw_argument(&text));
        }
        let [name, of, ..] = own;
        set(&mut row, "account_name", name);
        set(&mut row, "account_type", of);
        self.store.insert(env, "colors", &row)
    }

    /// Changes a color, and all calendars and events that have it by its number.
    fn change_color(&self, env: &Env, id: i64, row: &Row) -> Result<(), Thrown> {
        if row.iter().any(|(name, _)| name != "color" && name != "data") {
            let text = "You may only change the COLOR and DATA columns for an existing Colors entry.";
            return Err(env.throw("java/lang/UnsupportedOperationException", text));
        }
        self.store.update(env, "colors", id, row)?;
        for sql in [
            "UPDATE calendars SET calendar_color = (SELECT color FROM colors WHERE _id = ?1) WHERE EXISTS (SELECT 1 FROM \
             colors k WHERE k._id = ?1 AND k.color_type = 0 AND k.color_index = calendars.calendar_color_index AND \
             k.account_name = calendars.account_name AND k.account_type = calendars.account_type)",
            "UPDATE events SET eventColor = (SELECT color FROM colors WHERE _id = ?1) WHERE EXISTS (SELECT 1 FROM colors k, \
             calendars c WHERE k._id = ?1 AND k.color_type = 1 AND k.color_index = events.eventColor_index AND c._id = \
             events.calendar_id AND k.account_name = c.account_name AND k.account_type = c.account_type)",
        ] {
            self.sql(env, sql, &[Value::Int(id)])?;
        }
        Ok(())
    }

    /// Refuses to delete a color that a calendar or an event has.
    fn check_free_color(&self, env: &Env, id: i64) -> Result<(), Thrown> {
        let sql = "SELECT k.color_type, k.color_index FROM colors k JOIN calendars c ON c.account_name = k.account_name AND \
                   c.account_type = k.account_type WHERE k._id = ? AND CASE k.color_type WHEN 0 THEN c.calendar_color_index = \
                   k.color_index ELSE EXISTS (SELECT 1 FROM events e WHERE e.calendar_id = c._id AND e.eventColor_index = \
                   k.color_index) END LIMIT 1";
        let rows = self.sql(env, sql, &[Value::Int(id)])?;
        let Some(row) = rows.first() else { return Ok(()) };
        let (kind, index) = (row[0].to_int(), row[1].to_text().text().into_owned());
        let text = format!("Cannot delete color with type {kind} and index {index}, which is in use");
        Err(env.throw("java/lang/UnsupportedOperationException", &text))
    }
}

/// The provider as apps ask it.
pub(super) struct Shown(pub Arc<Calendar>);

impl Provider for Shown {
    fn permissions(&self) -> [Option<&'static str>; 2] {
        ["android.permission.READ_CALENDAR", "android.permission.WRITE_CALENDAR"].map(Some)
    }

    fn query(&self, env: &Env, uri: &Uri, query: &Query) -> Result<Ref, Thrown> {
        let own = &self.0;
        match target(uri).ok_or_else(|| Calendar::unknown(env, uri))? {
            Target::Rows(kind, id) => {
                if kind == Kind::Settings {
                    let sql = "UPDATE properties SET value = ? WHERE key = 'timezoneInstances' AND EXISTS (SELECT 1 FROM \
                               properties WHERE key = 'timezoneType' AND value <> 'home')";
                    own.sql(env, sql, &[Value::from(device_zone(env)?.as_str())])?;
                }
                let condition = id.map_or_else(Condition::default, |id| Condition::number("_id", id));
                let order = match (kind, id) {
                    (Kind::Alerts, None) => "begin ASC, title ASC",
                    _ => "",
                };
                let limit = parameter(uri, "limit").and_then(|l| l.parse().ok());
                own.store.select(env, kind.view(), &condition, query, order, limit)
            }
            Target::Instances { from, to, by_day, text } => {
                own.query_instances(env, (from, to, by_day), text.as_deref(), query)
            }
            Target::BusyDays { from, to } => own.query_days(env, from, to, query),
            Target::Exception(_) | Target::Changed(_) => Err(Calendar::unknown(env, uri)),
        }
    }

    fn mime(&self, env: &Env, uri: &Uri) -> Result<Option<String>, Thrown> {
        let one = |id: Option<i64>| if id.is_some() { "item" } else { "dir" };
        Ok(Some(match target(uri).ok_or_else(|| Calendar::unknown(env, uri))? {
            Target::Rows(Kind::Events, id) => format!("vnd.android.cursor.{}/event", one(id)),
            Target::Rows(Kind::Reminders, id) => format!("vnd.android.cursor.{}/reminder", one(id)),
            Target::Rows(Kind::Alerts, id) => format!("vnd.android.cursor.{}/calendar-alert", one(id)),
            Target::Rows(kind, id) => format!("vnd.android.cursor.{}/{}", one(id), kind.table()),
            Target::Instances { .. } => "vnd.android.cursor.dir/event-instance".into(),
            Target::BusyDays { .. } => "vnd.android.cursor.dir/event-days".into(),
            Target::Exception(_) | Target::Changed(_) => "vnd.android.cursor.item/event".into(),
        }))
    }

    fn insert(&self, env: &Env, uri: &Uri, values: Ref) -> Result<Ref, Thrown> {
        let own = &self.0;
        let account = account(env, uri)?;
        let row = row_of(env, values)?;
        let id = match target(uri).ok_or_else(|| Calendar::unknown(env, uri))? {
            Target::Rows(kind, None) => {
                if account.is_none() {
                    check_columns(env, kind, &row)?;
                }
                own.add(env, kind, row, account.as_ref())?
            }
            Target::Exception(event) => {
                if account.is_none() {
                    check_columns(env, Kind::Events, &row)?;
                }
                own.add_exception(env, event, row, account.is_some())?
            }
            _ => return Err(Calendar::unknown(env, uri)),
        };
        if id == 0 {
            return Ok(Ref::NULL);
        }
        own.changed(env)?;
        Uri::object(env, &format!("content://{AUTHORITY}/{}/{id}", uri.path.join("/")))
    }

    fn together(&self, env: &Env, changes: &mut dyn FnMut() -> Result<Ref, Thrown>) -> Result<Ref, Thrown> {
        self.0.store.change(env, changes, |_| Ok(()))
    }

    fn update(&self, env: &Env, uri: &Uri, values: Ref, query: &Query) -> Result<i32, Thrown> {
        let own = &self.0;
        let Some(Target::Rows(kind, id)) = target(uri) else { return Err(Calendar::unknown(env, uri)) };
        let row = row_of(env, values)?;
        let with_account = account(env, uri)?.is_some();
        if !with_account {
            check_columns(env, kind, &row)?;
        }
        let chosen = own.chosen(env, kind, id, uri, query)?;
        for id in &chosen {
            let mut row = row.clone();
            match kind {
                Kind::Events => {
                    own.change_event(env, *id, row, with_account)?;
                    continue;
                }
                Kind::Colors => {
                    own.change_color(env, *id, &row)?;
                    continue;
                }
                Kind::Calendars => {
                    own.resolve_color(env, kind, &mut row, Some(*id))?;
                    if with_account {
                        forget_mutators(&mut row);
                    }
                }
                _ => {}
            }
            own.store.update(env, kind.table(), *id, &row)?;
            if kind.is_of_event() {
                own.note_event(env, kind, *id, with_account)?;
            } else if kind == Kind::Calendars && !with_account {
                own.note_change(env, kind.table(), *id)?;
            }
        }
        if !chosen.is_empty() {
            own.changed(env)?;
        }
        Ok(chosen.len() as i32)
    }

    fn delete(&self, env: &Env, uri: &Uri, query: &Query) -> Result<i32, Thrown> {
        let own = &self.0;
        let (kind, id) = match target(uri) {
            Some(Target::Rows(kind, id)) => (kind, id),
            Some(Target::Changed(id)) => (Kind::Events, Some(id)),
            _ => return Err(Calendar::unknown(env, uri)),
        };
        let with_account = account(env, uri)?.is_some();
        if !with_account {
            check_columns(env, kind, &Row::new())?;
        }
        let chosen = own.chosen(env, kind, id, uri, query)?;
        for id in &chosen {
            match kind {
                Kind::Events => {
                    own.delete_event(env, *id, with_account)?;
                    continue;
                }
                Kind::Colors => own.check_free_color(env, *id)?,
                _ if kind.is_of_event() => own.note_event(env, kind, *id, with_account)?,
                _ => {}
            }
            own.sql(env, &format!("DELETE FROM {} WHERE _id = ?", kind.table()), &[Value::Int(*id)])?;
        }
        if !chosen.is_empty() {
            own.changed(env)?;
        }
        Ok(chosen.len() as i32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_have_targets() {
        let of = |path: &str| target(&Uri::parse(&format!("content://{AUTHORITY}/{path}")));
        assert_eq!(of("events"), Some(Target::Rows(Kind::Events, None)));
        assert_eq!(of("calendars/3"), Some(Target::Rows(Kind::Calendars, Some(3))));
        let when = Target::Instances { from: 5, to: 9, by_day: false, text: None };
        assert_eq!(of("instances/when/5/9"), Some(when));
        let search = Target::Instances { from: 5, to: 9, by_day: true, text: Some("a b".into()) };
        assert_eq!(of("instances/searchbyday/5/9/a%20b"), Some(search));
        assert_eq!(of("exception/7"), Some(Target::Exception(7)));
        assert_eq!(of("exception/7/9"), Some(Target::Changed(9)));
        assert_eq!(of("syncstate/2"), Some(Target::Rows(Kind::SyncState, Some(2))));
        assert!(of("events/x").is_none() && of("").is_none() && of("moon").is_none());
    }

    #[test]
    fn tables_answer() {
        let mut base = bareapk_sql::Connection::open(":memory:").unwrap();
        // A second start finds its tables.
        base.execute(schema::TABLES).unwrap();
        base.execute(
            "INSERT INTO events (calendar_id, title, dtstart, dtend) VALUES (1, 'Lunch', 5, 9);
             INSERT INTO reminders (event_id, minutes) VALUES (1, 10);
             INSERT INTO temp.instances VALUES (1, 1, 5, 9, 1, 1, 0, 0);",
        )
        .unwrap();
        let mut ask = |sql: &str| {
            let rows = base.query(sql, &[]).unwrap();
            rows.iter()
                .map(|r| r.iter().map(|v| v.to_text().text().into_owned()).collect())
                .collect::<Vec<Vec<_>>>()
        };
        assert_eq!(ask("SELECT _id, isPrimary, visible FROM all_calendars"), [["1", "1", "1"]]);
        assert_eq!(ask("SELECT title, hasAlarm, account_type FROM all_events"), [["Lunch", "1", "LOCAL"]]);
        assert_eq!(
            ask("SELECT begin, end, title, calendar_displayName FROM all_instances"),
            [["5", "9", "Lunch", "My calendar"]]
        );
        assert_eq!(ask("SELECT minutes, title FROM all_reminders"), [["10", "Lunch"]]);
        ask("UPDATE events SET organizer = 'Phone'");
        assert_eq!(ask("SELECT isOrganizer, eventColor FROM all_events"), [["1", ""]]);
        ask("INSERT INTO events (calendar_id, original_id) VALUES (1, 1)");
        ask("UPDATE events SET _sync_id = 'a' WHERE _id = 1");
        assert_eq!(ask("SELECT original_sync_id FROM events WHERE _id = 2"), [["a"]]);
        ask("DELETE FROM calendars");
        assert!(ask("SELECT * FROM reminders").is_empty() && ask("SELECT * FROM all_events").is_empty());
    }
}
