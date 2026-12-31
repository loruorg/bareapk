//! `ContactsContract`: the people that the app and a controller have entered.

mod schema;

use std::sync::Arc;

use bareapk_sql::Value;
use bareapk_vm::{Env, Ref, Thrown};

use self::schema::{EMAIL, NAME, PHONE, POSTAL};
use super::rows::{Condition, Row, Store, set, text_of, values_of};
use super::{Provider, Query, Uri};
use crate::session::Session;

pub(super) const AUTHORITY: &str = "com.android.contacts";
/// `ContactsContract.Directory` and people that a phone shows first are in this order.
const BY_NAME: &str = "display_name COLLATE NOCASE";

pub(super) struct Contacts(Store);

/// What an address names.
struct Target {
    /// A view that can be asked.
    table: &'static str,
    condition: Condition,
    order: &'static str,
}

/// What can be changed at an address.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Contacts,
    Raw,
    Data,
    Groups,
    Settings,
    /// What a program for synchronisation remembers of an account.
    SyncState,
}

/// If the caller is a program for synchronisation. Its changes are no news for the server.
fn is_sync(uri: &Uri) -> bool {
    let asked = uri.parameters.iter().find(|(name, _)| name == "caller_is_syncadapter");
    asked.is_some_and(|(_, value)| !matches!(value.as_str(), "" | "0" | "false"))
}

/// Digits of a phone number, with a plus at the start.
fn normalized(number: &str) -> String {
    let digits = number.chars().filter(char::is_ascii_digit);
    number.trim_start().starts_with('+').then_some('+').into_iter().chain(digits).collect()
}

/// Two numbers are the same when their last digits are: one can have the code of its country.
fn same_number(number: &str) -> Condition {
    const COMPARED: usize = 9;
    let digits: String = number.chars().filter(char::is_ascii_digit).collect();
    let end = &digits[digits.len().saturating_sub(COMPARED)..];
    if end.len() < 7 {
        // Short numbers are special ones, so they must be equal.
        return Condition::new("replace(normalized_number, '+', '') = ?", vec![Value::from(digits.as_str())]);
    }
    Condition::new("normalized_number LIKE ?", vec![Value::from(format!("%{end}").as_str())])
}

/// The number of the raw contact in a lookup key.
fn of_key(key: &str) -> Option<i64> {
    key.strip_prefix("0r")?.parse().ok()
}

fn number(text: &str) -> Option<i64> {
    text.parse().ok()
}

fn of_type(mime: &str) -> Condition {
    Condition::new("mimetype = ?", vec![Value::from(mime)])
}

/// Names of which a word begins with a text.
fn filter(mime: Option<&str>, text: &str) -> Condition {
    let start = format!("{}%", text.replace('%', ""));
    let inside = format!("% {start}");
    let mut sql = "(display_name LIKE ? OR display_name LIKE ?".to_owned();
    let mut values = vec![Value::from(start.as_str()), Value::from(inside.as_str())];
    if let Some(mime) = mime {
        sql += " OR data1 LIKE ? OR data4 LIKE ?) AND mimetype = ?";
        values.extend([Value::from(start.as_str()), Value::from(start.as_str()), Value::from(mime)]);
    } else {
        sql += ")";
    }
    Condition::new(sql, values)
}

fn target(uri: &Uri) -> Option<Target> {
    let plain = |table, condition| Target { table, condition, order: "" };
    let named = |table, condition| Target { table, condition, order: BY_NAME };
    let all = Condition::default;
    let of_contact = |id: &str| Some(Condition::number("contact_id", number(id)?));
    let by_key = |key: &str| Some(Condition::number("name_raw_contact_id", of_key(key)?));
    Some(match uri.parts()[..] {
        ["contacts" | "contacts_corp"] => plain("contacts", all()),
        ["contacts", "strequent" | "frequent" | "starred"] => {
            named("contacts", Condition::new("starred = 1", Vec::new()))
        }
        ["contacts", "filter"] => plain("contacts", all()),
        ["contacts", "filter", text] => named("contacts", filter(None, text)),
        ["contacts", "lookup", key] => plain("contacts", by_key(key)?),
        ["contacts", "lookup", key, "data" | "entities"] => plain("all_data", by_key(key)?),
        ["contacts", "lookup", _, id] => plain("contacts", of_contact(id)?),
        ["contacts", "lookup", _, id, "data" | "entities"] => plain("all_data", of_contact(id)?),
        ["contacts", id] => plain("contacts", of_contact(id)?),
        ["contacts", id, "data" | "entities"] => plain("all_data", of_contact(id)?),
        ["contacts", id, "photo"] => plain(
            "all_data",
            Condition::new(format!("contact_id = {} AND _id = photo_id", number(id)?), Vec::new()),
        ),
        ["raw_contacts"] => plain("raw_contacts", all()),
        ["raw_contacts", id] => plain("raw_contacts", Condition::number("_id", number(id)?)),
        ["raw_contacts", id, "data"] => plain("all_data", Condition::number("raw_contact_id", number(id)?)),
        ["raw_contacts", id, "entity"] => plain("entities", Condition::number("_id", number(id)?)),
        ["raw_contact_entities"] => plain("entities", all()),
        ["data"] => plain("all_data", all()),
        ["data", "phones"] => named("all_data", of_type(PHONE)),
        ["data", "emails"] => named("all_data", of_type(EMAIL)),
        ["data", "postals"] => named("all_data", of_type(POSTAL)),
        ["data", "phones", "filter", text] => named("all_data", filter(Some(PHONE), text)),
        ["data", "emails", "filter", text] => named("all_data", filter(Some(EMAIL), text)),
        ["data", "emails", "lookup", text] => named(
            "all_data",
            Condition::new(
                "mimetype = ? AND data1 = ? COLLATE NOCASE",
                vec![Value::from(EMAIL), Value::from(text)],
            ),
        ),
        ["data", "phones" | "emails" | "postals", id] | ["data", id] => {
            plain("all_data", Condition::number("_id", number(id)?))
        }
        ["phone_lookup" | "phone_lookup_enterprise", text] => named("phone_lookup", same_number(text)),
        ["groups" | "groups_summary"] => plain("groups", all()),
        ["groups", id] => plain("groups", Condition::number("_id", number(id)?)),
        ["settings"] => plain("settings", all()),
        ["directories" | "directories_enterprise"] => plain("directories", all()),
        ["syncstate"] | ["profile", "syncstate"] => plain("syncstate", all()),
        ["syncstate", id] => plain("syncstate", Condition::number("_id", number(id)?)),
        // The device has no owner with a name.
        ["profile", ..] => plain("contacts", Condition::new("0", Vec::new())),
        _ => return None,
    })
}

/// Where something new goes, and what the address says about it.
fn place(uri: &Uri) -> Option<(Kind, Option<i64>)> {
    Some(match uri.parts()[..] {
        ["raw_contacts"] => (Kind::Raw, None),
        ["raw_contacts", id, "data"] => (Kind::Data, Some(number(id)?)),
        ["data"] => (Kind::Data, None),
        ["groups"] => (Kind::Groups, None),
        ["settings"] => (Kind::Settings, None),
        ["syncstate"] => (Kind::SyncState, None),
        _ => return None,
    })
}

fn kind_of(uri: &Uri) -> Option<Kind> {
    Some(match (uri.parts().first().copied()?, uri.parts().last().copied()?) {
        ("contacts" | "raw_contacts", "data") | ("data", _) => Kind::Data,
        ("contacts", _) => Kind::Contacts,
        ("raw_contacts", _) => Kind::Raw,
        ("groups", _) => Kind::Groups,
        ("settings", _) => Kind::Settings,
        ("syncstate", _) => Kind::SyncState,
        _ => return None,
    })
}

/// Fills in what follows from the other columns, as the provider of a phone does.
fn complete(row: &mut Row) {
    match text_of(row, "mimetype").as_deref() {
        Some(NAME) => match text_of(row, "data1") {
            None => {
                // Prefix, given name, middle name, family name, suffix.
                let parts = ["data4", "data2", "data5", "data3", "data6"].map(|n| text_of(row, n));
                let parts: Vec<String> = parts.into_iter().flatten().filter(|p| !p.is_empty()).collect();
                if !parts.is_empty() {
                    set(row, "data1", Value::from(parts.join(" ").as_str()));
                }
            }
            Some(full) if text_of(row, "data2").or(text_of(row, "data3")).is_none() => {
                let (given, family) = full.trim().rsplit_once(' ').unwrap_or((full.trim(), ""));
                let (given, family) = (given.to_owned(), family.to_owned());
                set(row, "data2", Value::from(given.as_str()));
                if !family.is_empty() {
                    set(row, "data3", Value::from(family.as_str()));
                }
            }
            Some(_) => {}
        },
        Some(PHONE) => {
            if let Some(number) = text_of(row, "data1") {
                set(row, "data4", Value::from(normalized(&number).as_str()));
            }
        }
        _ => {}
    }
}

impl Contacts {
    pub fn new(env: &Env, session: &Arc<Session>) -> Result<Self, Thrown> {
        Store::open(env, &session.options.profile.join("contacts.db"), schema::TABLES, &[]).map(Self)
    }

    fn unknown(env: &Env, uri: &Uri) -> Thrown {
        env.throw_argument(&format!("Unknown URI {uri}"))
    }

    fn changed(env: &Env) -> Result<(), Thrown> {
        crate::services::content::changed(env, Uri::object(env, &format!("content://{AUTHORITY}"))?)
    }

    /// Notes the time of a change of the people behind raw contacts, and if a server has to hear of it.
    fn touch(&self, env: &Env, raw: i64, is_sync: bool) -> Result<(), Thrown> {
        let now: i64 = env.call_static("java/lang/System", "currentTimeMillis", "()J", ())?;
        let dirty = if is_sync { "" } else { "dirty = 1, " };
        let sql = format!("UPDATE raw_contacts SET version = version + 1, {dirty}changed = ? WHERE _id = ?");
        self.0.sql(env, &sql, &[Value::Int(now), Value::Int(raw)]).map(drop)
    }

    /// Contacts and groups of an account stay with a mark until its server knows that they are gone.
    fn waits_for_server(&self, env: &Env, table: &str, id: i64) -> Result<bool, Thrown> {
        let sql = format!("SELECT account_type IS NOT NULL FROM {table} WHERE _id = ?");
        Ok(self.0.sql(env, &sql, &[Value::Int(id)])?.first().is_some_and(|row| row[0].to_int() != 0))
    }

    fn table(kind: Kind) -> &'static str {
        match kind {
            Kind::Contacts | Kind::Raw => "raw_contacts",
            Kind::Data => "data",
            Kind::Groups => "groups",
            Kind::Settings => "settings",
            Kind::SyncState => "syncstate",
        }
    }

    /// Numbers of the rows that a call changes, in the table where they are.
    fn chosen(&self, env: &Env, uri: &Uri, kind: Kind, query: &Query) -> Result<Vec<i64>, Thrown> {
        let target = target(uri).ok_or_else(|| Self::unknown(env, uri))?;
        let column = if kind == Kind::Contacts { "name_raw_contact_id" } else { "_id" };
        self.0.numbers(env, column, target.table, &target.condition, query)
    }

    /// The raw contact that a row of the table `data` belongs to.
    fn owner(&self, env: &Env, data: i64) -> Result<i64, Thrown> {
        let rows = self.0.sql(env, "SELECT raw_contact_id FROM data WHERE _id = ?", &[Value::Int(data)])?;
        Ok(rows.first().map_or(0, |r| r[0].to_int()))
    }
}

impl Provider for Contacts {
    fn permissions(&self) -> Option<[&'static str; 2]> {
        Some(["android.permission.READ_CONTACTS", "android.permission.WRITE_CONTACTS"])
    }

    fn query(&self, env: &Env, uri: &Uri, query: &Query) -> Result<Ref, Thrown> {
        let target = target(uri).ok_or_else(|| Self::unknown(env, uri))?;
        let limit = uri.parameters.iter().find(|(k, _)| k == "limit").and_then(|(_, v)| v.parse().ok());
        self.0.select(env, target.table, &target.condition, query, target.order, limit)
    }

    fn mime(&self, _env: &Env, uri: &Uri) -> Result<Option<String>, Thrown> {
        Ok(match uri.parts()[..] {
            ["contacts"] => Some("vnd.android.cursor.dir/contact".into()),
            ["contacts", "lookup", _] | ["contacts", "lookup", _, _] | ["contacts", _] => {
                Some("vnd.android.cursor.item/contact".into())
            }
            ["raw_contacts"] => Some("vnd.android.cursor.dir/raw_contact".into()),
            ["raw_contacts", _] => Some("vnd.android.cursor.item/raw_contact".into()),
            ["data", "phones"] => Some("vnd.android.cursor.dir/phone_v2".into()),
            _ => None,
        })
    }

    fn insert(&self, env: &Env, uri: &Uri, values: Ref) -> Result<Ref, Thrown> {
        let Some((kind, owner)) = place(uri) else {
            let text = "Aggregate contacts are created automatically";
            return Err(env.throw("java/lang/UnsupportedOperationException", text));
        };
        let mut row = values_of(env, values)?;
        let is_sync = is_sync(uri);
        if is_sync && matches!(kind, Kind::Raw | Kind::Groups) && text_of(&row, "dirty").is_none() {
            set(&mut row, "dirty", Value::Int(0));
        }
        if kind == Kind::SyncState {
            let [name, kind] = ["account_name", "account_type"]
                .map(|n| Value::from(text_of(&row, n).unwrap_or_default().as_str()));
            // An account has one.
            let sql = "DELETE FROM syncstate WHERE account_name = ? AND account_type = ?";
            self.0.sql(env, sql, &[name, kind])?;
        }
        if let Some(owner) = owner {
            set(&mut row, "raw_contact_id", Value::Int(owner));
        }
        if kind == Kind::Data {
            if text_of(&row, "mimetype").is_none() {
                return Err(env.throw_argument("mimetype is required"));
            }
            if text_of(&row, "raw_contact_id").is_none() {
                return Err(env.throw_argument("raw_contact_id is required"));
            }
            complete(&mut row);
        }
        let id = self.0.insert(env, Self::table(kind), &row)?;
        match kind {
            Kind::Raw => {
                self.0.update(env, "raw_contacts", id, &vec![("contact_id".into(), Value::Int(id))])?;
                self.touch(env, id, is_sync)?;
            }
            Kind::Data => self.touch(env, self.owner(env, id)?, is_sync)?,
            _ => {}
        }
        if kind != Kind::SyncState {
            Self::changed(env)?;
        }
        let folder = uri.path.first().map_or("data", |first| if kind == Kind::Data { "data" } else { first });
        Uri::object(env, &format!("content://{AUTHORITY}/{folder}/{id}"))
    }

    fn update(&self, env: &Env, uri: &Uri, values: Ref, query: &Query) -> Result<i32, Thrown> {
        let kind = kind_of(uri).ok_or_else(|| Self::unknown(env, uri))?;
        let row = values_of(env, values)?;
        // What a caller says itself about the mark stays.
        let is_sync = is_sync(uri) || text_of(&row, "dirty").is_some();
        let chosen = self.chosen(env, uri, kind, query)?;
        for id in &chosen {
            let mut row = row.clone();
            if kind == Kind::Data {
                let mime = self.0.sql(env, "SELECT mimetype FROM data WHERE _id = ?", &[Value::Int(*id)])?;
                if let Some(mime) = mime.first() {
                    set(&mut row, "mimetype", mime[0].clone());
                }
                complete(&mut row);
            }
            self.0.update(env, Self::table(kind), *id, &row)?;
            match kind {
                Kind::Data => self.touch(env, self.owner(env, *id)?, is_sync)?,
                Kind::Contacts | Kind::Raw => self.touch(env, *id, is_sync)?,
                _ => {}
            }
        }
        if !chosen.is_empty() && kind != Kind::SyncState {
            Self::changed(env)?;
        }
        Ok(chosen.len() as i32)
    }

    fn delete(&self, env: &Env, uri: &Uri, query: &Query) -> Result<i32, Thrown> {
        let kind = kind_of(uri).ok_or_else(|| Self::unknown(env, uri))?;
        let is_sync = is_sync(uri);
        let chosen = self.chosen(env, uri, kind, query)?;
        for id in &chosen {
            let value = [Value::Int(*id)];
            let table = Self::table(kind);
            if kind == Kind::Data {
                self.touch(env, self.owner(env, *id)?, is_sync)?;
            }
            if matches!(kind, Kind::Contacts | Kind::Raw | Kind::Groups)
                && !is_sync
                && self.waits_for_server(env, table, *id)?
            {
                self.0.sql(
                    env,
                    &format!("UPDATE {table} SET deleted = 1, dirty = 1 WHERE _id = ?"),
                    &value,
                )?;
                continue;
            }
            self.0.sql(env, &format!("DELETE FROM {table} WHERE _id = ?"), &value)?;
            if matches!(kind, Kind::Contacts | Kind::Raw) {
                self.0.sql(env, "DELETE FROM data WHERE raw_contact_id = ?", &value)?;
            }
        }
        if !chosen.is_empty() {
            Self::changed(env)?;
        }
        Ok(chosen.len() as i32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> Value {
        Value::from(value)
    }

    #[test]
    fn completes_names_and_numbers() {
        let row = |values: &[(&str, &str)]| -> Row {
            let mut row = values.iter().map(|(n, v)| ((*n).to_owned(), text(v))).collect();
            complete(&mut row);
            row
        };
        let made = row(&[("mimetype", NAME), ("data2", "Zoë"), ("data3", "Kay")]);
        assert_eq!(text_of(&made, "data1").as_deref(), Some("Zoë Kay"));
        let split = row(&[("mimetype", NAME), ("data1", "Anna Maria Lee")]);
        assert_eq!(text_of(&split, "data2").as_deref(), Some("Anna Maria"));
        assert_eq!(text_of(&split, "data3").as_deref(), Some("Lee"));
        let phone = row(&[("mimetype", PHONE), ("data1", "+49 (30) 123-4567")]);
        assert_eq!(text_of(&phone, "data4").as_deref(), Some("+49301234567"));
    }

    #[test]
    fn addresses_have_tables() {
        let of = |path: &str| target(&Uri::parse(&format!("content://{AUTHORITY}/{path}")));
        assert_eq!(of("contacts").unwrap().table, "contacts");
        assert_eq!(of("contacts/lookup/0r7/7").unwrap().condition.sql, "contact_id = 7");
        assert_eq!(of("contacts/7/data").unwrap().table, "all_data");
        assert_eq!(of("data/phones").unwrap().condition.values, [text(PHONE)]);
        assert!(of("contacts/x").is_none() && of("moon").is_none());
        let long = same_number("0049 30 1234567");
        assert_eq!(long.values, [text("%301234567")]);
        assert_eq!(same_number("110").values, [text("110")]);
    }

    #[test]
    fn finds_people() {
        let mut base = bareapk_sql::Connection::open(":memory:").unwrap();
        base.execute(schema::TABLES).unwrap();
        base.execute(
            "INSERT INTO raw_contacts (contact_id) VALUES (1);
             INSERT INTO data (raw_contact_id, mimetype, data1) VALUES (1, 'vnd.android.cursor.item/name', 'Zoë');
             INSERT INTO data (raw_contact_id, mimetype, data1, data4, data2)
               VALUES (1, 'vnd.android.cursor.item/phone_v2', '030 1234567', '0301234567', '2');",
        )
        .unwrap();
        let mut ask = |sql: &str| {
            let rows = base.query(sql, &[]).unwrap();
            rows.iter()
                .map(|r| r.iter().map(|v| v.to_text().text().into_owned()).collect())
                .collect::<Vec<Vec<_>>>()
        };
        assert_eq!(
            ask("SELECT _id, display_name, has_phone_number, lookup FROM contacts"),
            [["1", "Zoë", "1", "0r1"]]
        );
        assert_eq!(
            ask("SELECT display_name, data1 FROM all_data WHERE data2 = '2'"),
            [["Zoë", "030 1234567"]]
        );
        assert_eq!(ask("SELECT display_name, number FROM phone_lookup"), [["Zoë", "030 1234567"]]);
    }
}
