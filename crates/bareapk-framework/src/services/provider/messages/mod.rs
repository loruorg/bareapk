//! `Telephony`: the messages of the device. It has no mobile network, so messages come from the option `device`, from a controller or
//! from the app for messages, and a message that an app sends ends as one that failed.

mod given;
mod schema;

use std::sync::Arc;

use bareapk_apk::manifest::Manifest;
use bareapk_sql::Value;
use bareapk_vm::{Env, Ref, Thrown};

use super::contacts::is_same_number;
use super::given::follow;
use super::once::Once;
use super::rows::{Condition, Row, Store, set, text_of, values_of};
use super::{Provider, Query, Uri, is_from_shell};
use crate::session::Session;

pub(super) const AUTHORITIES: [&str; 3] = ["sms", "mms", "mms-sms"];

/// `Telephony.TextBasedSmsColumns.MESSAGE_TYPE_*`.
const INBOX: i64 = 1;
pub(crate) const FAILED: i64 = 5;
/// `Telephony.Threads.COMMON_THREAD` and `BROADCAST_THREAD`.
const NEWEST: &str = "date DESC";

pub(crate) struct Messages {
    session: Arc<Session>,
    store: Store,
}

/// The messages of a session.
pub(crate) fn messages(env: &Env) -> Result<Arc<Messages>, Thrown> {
    env.vm().extension::<Once<Messages>>().get(env, || open(env, crate::session::session(env)).map(Arc::new))
}

pub(super) fn open(env: &Env, session: Arc<Session>) -> Result<Messages, Thrown> {
    let store = Store::open(env, &session.options.profile.join("messages.db"), schema::TABLES, &[])?;
    let made = Messages { session, store };
    follow(env, &made)?;
    Ok(made)
}

/// If an app has the parts that an app for messages needs, so that a phone lets a person choose it.
fn is_for_messages(manifest: &Manifest) -> bool {
    const DELIVER: &str = "android.provider.Telephony.SMS_DELIVER";
    manifest.receivers.iter().any(|r| r.filters.iter().any(|f| f.actions.iter().any(|a| a == DELIVER)))
}

fn box_of(name: &str) -> Option<i64> {
    ["inbox", "sent", "draft", "outbox", "failed", "queued"]
        .iter()
        .position(|n| *n == name)
        .map(|n| n as i64 + 1)
}

/// The same number can be written with the code of its country and without it.
const SAME_NUMBER: &str = "PHONE_NUMBERS_EQUAL(address, ?1)";
const SAME_TEXT: &str = "address = ?1";

/// If an address is a number, and no mail address or name of a sender.
fn is_phone_number(address: &str) -> bool {
    address.chars().any(|c| c.is_ascii_digit()) && !address.chars().any(|c| c.is_alphabetic() || c == '@')
}

struct Target {
    table: &'static str,
    condition: Condition,
    order: &'static str,
}

fn target(uri: &Uri) -> Option<Target> {
    let new = |table, condition, order| Target { table, condition, order };
    let all = Condition::default;
    let number = |text: &str| text.parse::<i64>().ok();
    let parts = uri.parts();
    Some(match (uri.authority.as_str(), &parts[..]) {
        ("sms", []) => new("sms", all(), NEWEST),
        ("sms", ["conversations"]) => new("sms_threads", all(), NEWEST),
        ("sms", ["conversations", id]) => new("sms", Condition::number("thread_id", number(id)?), NEWEST),
        ("sms", ["undelivered"]) => new("sms", Condition::new("type IN (4, 5, 6)", Vec::new()), NEWEST),
        ("sms", [name]) if box_of(name).is_some() => {
            new("sms", Condition::number("type", box_of(name)?), NEWEST)
        }
        ("sms", [id] | [_, id]) => new("sms", Condition::number("_id", number(id)?), ""),
        ("mms", []) => new("pdu", all(), NEWEST),
        ("mms", ["drafts"]) => new("pdu", Condition::number("msg_box", 3), NEWEST),
        ("mms", ["part"]) => new("part", all(), ""),
        ("mms", ["part", id]) => new("part", Condition::number("_id", number(id)?), ""),
        ("mms", [name]) if box_of(name).is_some() => {
            new("pdu", Condition::number("msg_box", box_of(name)?), NEWEST)
        }
        ("mms", [id, "part"]) => new("part", Condition::number("mid", number(id)?), "seq"),
        ("mms", [id, "addr"]) => new("addr", Condition::number("msg_id", number(id)?), ""),
        ("mms", [id] | [_, id]) => new("pdu", Condition::number("_id", number(id)?), ""),
        ("mms-sms", ["conversations"]) => {
            let is_simple = uri.parameters.iter().any(|(k, v)| k == "simple" && v == "true");
            if is_simple {
                new("threads", all(), NEWEST)
            } else {
                new("last_messages", all(), "normalized_date DESC")
            }
        }
        ("mms-sms", ["conversations", id]) => {
            new("messages", Condition::number("thread_id", number(id)?), "normalized_date")
        }
        ("mms-sms", ["conversations", id, "recipients"]) => {
            new("threads", Condition::number("_id", number(id)?), "")
        }
        ("mms-sms", ["complete-conversations"]) => new("messages", all(), "normalized_date"),
        ("mms-sms", ["canonical-addresses"]) => new("canonical_addresses", all(), ""),
        ("mms-sms", ["canonical-address", id]) => {
            new("canonical_addresses", Condition::number("_id", number(id)?), "")
        }
        ("mms-sms", ["undelivered"]) => new("messages", Condition::new("type IN (4, 5, 6)", Vec::new()), ""),
        ("mms-sms", ["messages", "byphone", text]) => {
            let sql = if is_phone_number(text) { SAME_NUMBER } else { SAME_TEXT };
            new("messages", Condition::new(sql, vec![Value::from(*text)]), "normalized_date")
        }
        _ => return None,
    })
}

impl Messages {
    fn unknown(env: &Env, uri: &Uri) -> Thrown {
        env.throw_argument(&format!("Unknown URL {uri}"))
    }

    fn may_write(&self) -> bool {
        is_from_shell() || is_for_messages(&self.session.app.manifest)
    }

    /// The number of an address, which conversations name. The same person can have another way to write it already.
    fn address(&self, env: &Env, address: &str) -> Result<i64, Thrown> {
        let value = [Value::from(address)];
        let known = || -> Result<Option<i64>, Thrown> {
            let sql = format!("SELECT _id FROM canonical_addresses WHERE {SAME_TEXT}");
            Ok(self.store.first(env, &sql, &value)?.map(|row| row[0].to_int()))
        };
        if let Some(known) = known()? {
            return Ok(known);
        }
        if is_phone_number(address) {
            let all =
                self.store.sql(env, "SELECT _id, address FROM canonical_addresses ORDER BY _id", &[])?;
            let is_same = |row: &&Vec<Value>| {
                let other = row[1].to_text().text().into_owned();
                is_phone_number(&other) && is_same_number(&other, address)
            };
            if let Some(same) = all.iter().find(is_same) {
                return Ok(same[0].to_int());
            }
        }
        self.store.sql(env, "INSERT OR IGNORE INTO canonical_addresses (address) VALUES (?)", &value)?;
        Ok(known()?.unwrap_or_default())
    }

    /// The conversation with some people. A new one is made when there is none.
    fn thread(&self, env: &Env, people: &[String]) -> Result<i64, Thrown> {
        let mut numbers = people.iter().map(|one| self.address(env, one)).collect::<Result<Vec<_>, _>>()?;
        numbers.sort_unstable();
        numbers.dedup();
        let numbers = numbers.iter().map(i64::to_string).collect::<Vec<_>>().join(" ");
        let value = [Value::from(numbers.as_str())];
        self.store.sql(env, "INSERT OR IGNORE INTO thread (recipient_ids) VALUES (?)", &value)?;
        let rows = self.store.sql(env, "SELECT _id FROM thread WHERE recipient_ids = ?", &value)?;
        Ok(rows.first().map_or(0, |r| r[0].to_int()))
    }

    /// Adds a short message and gives its number.
    fn add(&self, env: &Env, mut row: Row) -> Result<i64, Thrown> {
        if text_of(&row, "date").is_none() {
            let now: i64 = env.call_static("java/lang/System", "currentTimeMillis", "()J", ())?;
            set(&mut row, "date", Value::Int(now));
        }
        if text_of(&row, "thread_id").is_none_or(|t| t == "0")
            && let Some(address) = text_of(&row, "address")
        {
            set(&mut row, "thread_id", Value::Int(self.thread(env, &[address])?));
        }
        if text_of(&row, "type").is_none() {
            set(&mut row, "type", Value::Int(INBOX));
        }
        self.store.insert(env, "sms", &row)
    }

    /// Notes a message that the app has sent, with a type of `Telephony.Sms`.
    pub fn sent(&self, env: &Env, address: &str, body: &str, kind: i64) -> Result<Ref, Thrown> {
        let row = vec![
            ("address".into(), Value::from(address)),
            ("body".into(), Value::from(body)),
            ("type".into(), Value::Int(kind)),
            ("read".into(), Value::Int(1)),
            ("seen".into(), Value::Int(1)),
            ("creator".into(), Value::from(self.session.app.package())),
        ];
        let id = self.add(env, row)?;
        self.changed(env, "sms")?;
        Uri::object(env, &format!("content://sms/{id}"))
    }

    fn changed(&self, env: &Env, authority: &str) -> Result<(), Thrown> {
        for name in [authority, "mms-sms"] {
            crate::services::content::changed(env, Uri::object(env, &format!("content://{name}"))?)?;
        }
        Ok(())
    }
}

/// The table behind an address that can be changed.
fn base_table(table: &str) -> Option<&'static str> {
    ["sms", "pdu", "part", "addr"].into_iter().find(|t| *t == table)
}

pub(super) struct Telephony(pub Arc<Messages>);

impl Provider for Telephony {
    /// Who may write has its own rule: a phone does as if it had worked.
    fn permissions(&self) -> [Option<&'static str>; 2] {
        [Some("android.permission.READ_SMS"), None]
    }

    fn query(&self, env: &Env, uri: &Uri, query: &Query) -> Result<Ref, Thrown> {
        let own = &self.0;
        if uri.authority == "mms-sms" && uri.parts() == ["threadID"] {
            let people = uri.parameters.iter().filter(|(k, _)| k == "recipient").map(|(_, v)| v.clone());
            let id = own.thread(env, &people.collect::<Vec<_>>())?;
            return super::rows::cursor(env, &["_id".into()], vec![vec![Value::Int(id)]]);
        }
        let target = target(uri).ok_or_else(|| Messages::unknown(env, uri))?;
        own.store.select(env, target.table, &target.condition, query, target.order, None)
    }

    fn mime(&self, _env: &Env, uri: &Uri) -> Result<Option<String>, Thrown> {
        let is_one = uri.path.last().is_some_and(|p| p.parse::<i64>().is_ok());
        let kind = if is_one { "item" } else { "dir" };
        Ok(Some(format!("vnd.android.cursor.{kind}/{}", if uri.authority == "sms" { "sms" } else { "mms" })))
    }

    fn insert(&self, env: &Env, uri: &Uri, values: Ref) -> Result<Ref, Thrown> {
        let own = &self.0;
        if !own.may_write() {
            // A phone does as if it had worked.
            return Uri::object(env, &format!("{}/0", uri.text));
        }
        let mut row = values_of(env, values)?;
        let parts = uri.parts();
        let id = match (uri.authority.as_str(), &parts[..]) {
            ("sms", []) => own.add(env, row)?,
            ("sms", [name]) => {
                let kind = box_of(name).ok_or_else(|| Messages::unknown(env, uri))?;
                set(&mut row, "type", Value::Int(kind));
                own.add(env, row)?
            }
            ("mms", []) => own.store.insert(env, "pdu", &row)?,
            ("mms", [message, "part" | "addr"]) => {
                let message = message.parse().map_err(|_| Messages::unknown(env, uri))?;
                let (table, column) = if parts[1] == "part" { ("part", "mid") } else { ("addr", "msg_id") };
                set(&mut row, column, Value::Int(message));
                own.store.insert(env, table, &row)?
            }
            ("mms", [name]) => {
                let kind = if *name == "drafts" { Some(3) } else { box_of(name) };
                let kind = kind.ok_or_else(|| Messages::unknown(env, uri))?;
                set(&mut row, "msg_box", Value::Int(kind));
                own.store.insert(env, "pdu", &row)?
            }
            _ => return Err(Messages::unknown(env, uri)),
        };
        own.changed(env, &uri.authority)?;
        let folder = if parts.get(1) == Some(&"part") { "/part" } else { "" };
        Uri::object(env, &format!("content://{}{folder}/{id}", uri.authority))
    }

    fn update(&self, env: &Env, uri: &Uri, values: Ref, query: &Query) -> Result<i32, Thrown> {
        let row = values_of(env, values)?;
        self.change(env, uri, query, |table, id| self.0.store.update(env, table, id, &row))
    }

    fn delete(&self, env: &Env, uri: &Uri, query: &Query) -> Result<i32, Thrown> {
        self.change(env, uri, query, |table, id| {
            self.0.store.sql(env, &format!("DELETE FROM {table} WHERE _id = {id}"), &[])?;
            if table == "pdu" {
                self.0.store.sql(env, &format!("DELETE FROM part WHERE mid = {id}"), &[])?;
                self.0.store.sql(env, &format!("DELETE FROM addr WHERE msg_id = {id}"), &[])?;
            }
            Ok(())
        })
    }
}

impl Telephony {
    /// Runs `each` for the rows of an address, and gives their number.
    fn change(
        &self,
        env: &Env,
        uri: &Uri,
        query: &Query,
        each: impl Fn(&'static str, i64) -> Result<(), Thrown>,
    ) -> Result<i32, Thrown> {
        let own = &self.0;
        if !own.may_write() {
            return Ok(0);
        }
        let target = target(uri).ok_or_else(|| Messages::unknown(env, uri))?;
        // A conversation has messages of both kinds, and their numbers say nothing without the kind.
        let tables = match base_table(target.table) {
            Some(table) => vec![(table, target.condition)],
            None if uri.parts().first() == Some(&"conversations") => {
                vec![("sms", target.condition.clone()), ("pdu", target.condition)]
            }
            None => return Err(Messages::unknown(env, uri)),
        };
        let mut count = 0;
        for (table, condition) in tables {
            for id in own.store.numbers(env, "_id", table, &condition, query)? {
                each(table, id)?;
                count += 1;
            }
        }
        if count > 0 {
            own.changed(env, &uri.authority)?;
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_have_tables() {
        let of = |text: &str| target(&Uri::parse(text)).map(|t| (t.table, t.condition.sql));
        assert_eq!(of("content://sms/inbox"), Some(("sms", "type = 1".into())));
        assert_eq!(of("content://sms/7"), Some(("sms", "_id = 7".into())));
        assert_eq!(of("content://sms/sent/7"), Some(("sms", "_id = 7".into())));
        assert_eq!(of("content://mms/7/part"), Some(("part", "mid = 7".into())));
        assert_eq!(of("content://mms-sms/conversations?simple=true"), Some(("threads", String::new())));
        assert_eq!(of("content://mms-sms/conversations/3"), Some(("messages", "thread_id = 3".into())));
        assert_eq!(of("content://sms/moon"), None);
    }

    #[test]
    fn conversations_show_their_last_message() {
        let mut base = bareapk_sql::Connection::open(":memory:").unwrap();
        base.execute(schema::TABLES).unwrap();
        base.execute(
            "INSERT INTO thread (recipient_ids) VALUES ('1');
             INSERT INTO sms (thread_id, date, body, read, type) VALUES (1, 10, 'first', 1, 1), (1, 20, 'last', 0, 2);",
        )
        .unwrap();
        let mut ask = |sql: &str| {
            let rows = base.query(sql, &[]).unwrap();
            rows.iter()
                .map(|r| r.iter().map(|v| v.to_text().text().into_owned()).collect())
                .collect::<Vec<Vec<_>>>()
        };
        assert_eq!(ask("SELECT date, message_count, snippet, read FROM threads"), [["20", "2", "last", "0"]]);
        assert_eq!(ask("SELECT body, transport_type FROM last_messages"), [["last", "sms"]]);
    }
}
