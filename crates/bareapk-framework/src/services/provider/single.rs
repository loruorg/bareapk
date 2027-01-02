//! Providers with one table: the calls of the phone, and the words that a person has taught the keyboard.

use std::sync::Arc;

use bareapk_sql::Value;
use bareapk_vm::{Env, Ref, Thrown};

use super::given::follow;
use super::once::Once;
use super::rows::{Condition, Store, set, text_of, values_of};
use super::{Provider, Query, Uri, is_from_shell};
use crate::session::Session;

pub(super) struct Kind {
    authority: &'static str,
    /// The first part of each address, and the name of the table.
    table: &'static str,
    file: &'static str,
    layout: &'static str,
    order: &'static str,
    permissions: [Option<&'static str>; 2],
    /// The column that `/filter/TEXT` compares.
    named: &'static str,
    /// The column with the time of the last change.
    changed: Option<&'static str>,
    /// If only keyboards and programs that check words may ask.
    is_for_keyboards: bool,
}

static KINDS: [Kind; 2] = [
    Kind {
        authority: CALLS,
        table: "calls",
        file: "calls.db",
        layout: "CREATE TABLE IF NOT EXISTS calls (
  _id INTEGER PRIMARY KEY AUTOINCREMENT, number TEXT, presentation INTEGER NOT NULL DEFAULT 1, post_dial_digits TEXT NOT NULL
  DEFAULT '', via_number TEXT NOT NULL DEFAULT '', date INTEGER, duration INTEGER, data_usage INTEGER, type INTEGER,
  features INTEGER NOT NULL DEFAULT 0, subscription_component_name TEXT, subscription_id TEXT, phone_account_address TEXT,
  phone_account_hidden INTEGER NOT NULL DEFAULT 0, sub_id INTEGER DEFAULT -1, new INTEGER, name TEXT,
  numbertype INTEGER DEFAULT 0, numberlabel TEXT, countryiso TEXT, voicemail_uri TEXT, is_read INTEGER, geocoded_location TEXT,
  lookup_uri TEXT, matched_number TEXT, normalized_number TEXT, photo_id INTEGER NOT NULL DEFAULT 0, photo_uri TEXT,
  formatted_number TEXT, add_for_all_users INTEGER NOT NULL DEFAULT 1, last_modified INTEGER DEFAULT 0, transcription TEXT,
  transcription_state INTEGER NOT NULL DEFAULT 0, call_screening_component_name TEXT, call_screening_app_name TEXT,
  block_reason INTEGER NOT NULL DEFAULT 0, missed_reason INTEGER NOT NULL DEFAULT 0, priority INTEGER NOT NULL DEFAULT 0,
  subject TEXT, location TEXT, composer_photo_uri TEXT, is_call_log_phone_account_migration_pending INTEGER NOT NULL DEFAULT 0);",
        order: "date DESC",
        permissions: [Some("android.permission.READ_CALL_LOG"), Some("android.permission.WRITE_CALL_LOG")],
        named: "number",
        changed: Some("last_modified"),
        is_for_keyboards: false,
    },
    Kind {
        authority: "user_dictionary",
        table: "words",
        file: "words.db",
        layout: "CREATE TABLE IF NOT EXISTS words (
  _id INTEGER PRIMARY KEY, word TEXT, frequency INTEGER DEFAULT 1, locale TEXT, appid INTEGER DEFAULT 0, shortcut TEXT);",
        order: "frequency DESC",
        permissions: [None; 2],
        named: "word",
        changed: None,
        is_for_keyboards: true,
    },
];

pub(super) fn kind(authority: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|kind| kind.authority == authority)
}

pub(super) struct Single {
    kind: &'static Kind,
    pub store: Store,
    pub session: Arc<Session>,
    is_allowed: bool,
}

/// Numbers of voice messages in the list of calls, which a caller has to ask for.
const VOICE_MESSAGE: i64 = 4;

const CALLS: &str = "call_log";

/// The calls of the session.
pub(super) fn calls(env: &Env, session: &Arc<Session>) -> Result<Arc<Single>, Thrown> {
    env.vm().extension::<Once<Single>>().get(env, || open_calls(env, session).map(Arc::new))
}

pub(super) fn open_calls(env: &Env, session: &Arc<Session>) -> Result<Single, Thrown> {
    let made = Single::new(env, session, &KINDS[0])?;
    follow(env, &made)?;
    Ok(made)
}

/// The provider of an authority, if it is one of these.
pub(super) fn single(
    env: &Env,
    session: &Arc<Session>,
    authority: &str,
) -> Result<Option<Arc<Single>>, Thrown> {
    match kind(authority) {
        Some(kind) if kind.authority == CALLS => calls(env, session).map(Some),
        Some(kind) => Single::new(env, session, kind).map(|made| Some(Arc::new(made))),
        None => Ok(None),
    }
}

impl Single {
    fn new(env: &Env, session: &Arc<Session>, kind: &'static Kind) -> Result<Single, Thrown> {
        let store = Store::open(env, &session.options.profile.join(kind.file), kind.layout, &[])?;
        const FOR_KEYBOARDS: [&str; 2] =
            ["android.permission.BIND_INPUT_METHOD", "android.permission.BIND_TEXT_SERVICE"];
        let packages = session.packages();
        let mut services = packages.iter().flat_map(|app| &app.manifest.services);
        let is_keyboard =
            services.any(|service| service.permission.as_deref().is_some_and(|p| FOR_KEYBOARDS.contains(&p)));
        let is_allowed = is_keyboard || !kind.is_for_keyboards;
        Ok(Single { kind, store, session: session.clone(), is_allowed })
    }

    fn may(&self) -> bool {
        self.is_allowed || is_from_shell()
    }

    /// The rows that an address names.
    fn condition(&self, env: &Env, uri: &Uri) -> Result<Condition, Thrown> {
        let unknown = || env.throw_argument(&format!("Unknown URL {uri}"));
        let with_voice = uri.parameters.iter().any(|(k, v)| k == "allow_voicemails" && v == "true");
        let parts = uri.parts();
        if parts.first() != Some(&self.kind.table) {
            return Err(unknown());
        }
        let all = if self.kind.authority == CALLS && !with_voice {
            format!("(type IS NULL OR type <> {VOICE_MESSAGE})")
        } else {
            "1".into()
        };
        Ok(match parts[1..] {
            [] => Condition::new(all, Vec::new()),
            [id] => Condition::number("_id", id.parse().map_err(|_| unknown())?),
            ["filter", text] => {
                Condition::new(format!("{all} AND {} = ?", self.kind.named), vec![Value::from(text)])
            }
            _ => return Err(unknown()),
        })
    }

    pub fn told(&self, env: &Env) -> Result<(), Thrown> {
        let address = format!("content://{}/{}", self.kind.authority, self.kind.table);
        crate::services::content::changed(env, Uri::object(env, &address)?)
    }

    /// Writes down when a row has changed. Each change has a later time than the one before.
    pub fn stamp(&self, env: &Env, id: i64) -> Result<(), Thrown> {
        let Some(column) = self.kind.changed else { return Ok(()) };
        let now: i64 = env.call_static("java/lang/System", "currentTimeMillis", "()J", ())?;
        let sql = format!("UPDATE {} SET {column} = max({column} + 1, ?) WHERE _id = ?", self.kind.table);
        self.store.sql(env, &sql, &[Value::Int(now), Value::Int(id)]).map(drop)
    }
}

impl Provider for Arc<Single> {
    fn permissions(&self) -> [Option<&'static str>; 2] {
        self.kind.permissions
    }

    fn query(&self, env: &Env, uri: &Uri, query: &Query) -> Result<Ref, Thrown> {
        let mut own = self.condition(env, uri)?;
        if !self.may() {
            own = Condition::new("0", Vec::new());
        }
        let number =
            |name: &str| uri.parameters.iter().find(|(k, _)| k == name).and_then(|(_, v)| v.parse().ok());
        let query = Query { offset: query.offset.or(number("offset")), ..query.clone() };
        self.store.select(env, self.kind.table, &own, &query, self.kind.order, number("limit"))
    }

    fn mime(&self, _env: &Env, uri: &Uri) -> Result<Option<String>, Thrown> {
        let kind = if uri.path.len() == 2 { "item" } else { "dir" };
        let of = if self.kind.is_for_keyboards { "vnd.google.userword" } else { "calls" };
        Ok(Some(format!("vnd.android.cursor.{kind}/{of}")))
    }

    fn insert(&self, env: &Env, uri: &Uri, values: Ref) -> Result<Ref, Thrown> {
        self.condition(env, uri)?;
        if !self.may() {
            return Ok(Ref::NULL);
        }
        let mut row = values_of(env, values)?;
        row.retain(|(name, _)| name != "_id");
        if self.kind.is_for_keyboards {
            if text_of(&row, "word").is_none() {
                return Err(env.throw("android/database/SQLException", "Word must be specified"));
            }
            if text_of(&row, "frequency").is_none() {
                set(&mut row, "frequency", Value::Int(1));
            }
        }
        let id = self.store.insert(env, self.kind.table, &row)?;
        self.stamp(env, id)?;
        self.told(env)?;
        Uri::object(env, &format!("content://{}/{}/{id}", self.kind.authority, self.kind.table))
    }

    fn together(&self, env: &Env, changes: &mut dyn FnMut() -> Result<Ref, Thrown>) -> Result<Ref, Thrown> {
        self.store.change(env, changes, |_| Ok(()))
    }

    fn update(&self, env: &Env, uri: &Uri, values: Ref, query: &Query) -> Result<i32, Thrown> {
        let mut row = values_of(env, values)?;
        row.retain(|(name, _)| name != "_id");
        self.each(env, uri, query, |id| {
            self.store.update(env, self.kind.table, id, &row)?;
            self.stamp(env, id)
        })
    }

    fn delete(&self, env: &Env, uri: &Uri, query: &Query) -> Result<i32, Thrown> {
        let sql = format!("DELETE FROM {} WHERE _id = ?", self.kind.table);
        self.each(env, uri, query, |id| self.store.sql(env, &sql, &[Value::Int(id)]).map(drop))
    }
}

impl Single {
    /// Changes the rows that a caller means, and gives their number.
    fn each(
        &self,
        env: &Env,
        uri: &Uri,
        query: &Query,
        change: impl Fn(i64) -> Result<(), Thrown>,
    ) -> Result<i32, Thrown> {
        let own = self.condition(env, uri)?;
        if !self.may() {
            return Ok(0);
        }
        let work = || {
            let chosen = self.store.numbers(env, "_id", self.kind.table, &own, query)?;
            chosen.iter().try_for_each(|id| change(*id))?;
            Ok(chosen.len() as i32)
        };
        let count = self.store.change(env, work, |_| Ok(()))?;
        if count > 0 {
            self.told(env)?;
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_can_be_made() {
        for kind in &KINDS {
            let mut base = bareapk_sql::Connection::open(":memory:").unwrap();
            base.execute(kind.layout).unwrap();
            let sql = format!("SELECT {} FROM {} ORDER BY {}", kind.named, kind.table, kind.order);
            assert!(base.query(&sql, &[]).unwrap().is_empty());
        }
        assert!(kind("call_log").is_some() && kind("moon").is_none());
    }
}
