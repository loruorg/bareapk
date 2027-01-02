//! `ContactsContract`: the people that the app and a controller have entered.

mod accounts;
mod address;
mod changes;
mod given;
mod lists;
mod names;
mod people;
mod photos;
mod schema;
mod search;
mod vcard;

use std::path::PathBuf;
use std::sync::Arc;

use bareapk_os::Fd;
use bareapk_sql::Value;
use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::Mutex;

use self::address::{Address, File, Kind, Need, address, home, mime};
use self::changes::account;
use self::people::Pending;
use super::given::follow;
use super::once::Once;
use super::rows::{Condition, Store, values_of};
use super::{Cell, Provider, Query, Uri, table};
use crate::session::Session;
pub(super) use given::{MOBILE, is_same_number, name_of};

pub(super) const AUTHORITY: &str = "com.android.contacts";
/// Name of the database in the profile.
pub(super) const FILE: &str = "contacts.db";

pub(super) struct Contacts {
    store: Store,
    session: Arc<Session>,
    /// The folder with the large pictures.
    photos: PathBuf,
    pending: Mutex<Pending>,
    /// The table of found people belongs to one question at a time.
    asked: Mutex<()>,
}

/// The provider as apps ask it.
pub(super) struct Shared(pub Arc<Contacts>);

/// The people of the session.
pub(super) fn contacts(env: &Env, session: &Arc<Session>) -> Result<Shared, Thrown> {
    env.vm().extension::<Once<Contacts>>().get(env, || open(env, session).map(Arc::new)).map(Shared)
}

pub(super) fn open(env: &Env, session: &Arc<Session>) -> Result<Contacts, Thrown> {
    let profile = &session.options.profile;
    let made = Contacts {
        store: Store::open(env, &profile.join(FILE), schema::TABLES, &schema::UPGRADES)?,
        session: session.clone(),
        photos: profile.join("contact_photos"),
        pending: Mutex::default(),
        asked: Mutex::default(),
    };
    made.repair(env)?;
    follow(env, &made)?;
    Ok(made)
}

/// Takes everything of an account away with it.
pub(super) fn forget_account(
    env: &Env,
    session: &Arc<Session>,
    name: &str,
    kind: &str,
) -> Result<(), Thrown> {
    contacts(env, session)?.0.forget_account(env, name, kind)
}

fn now(env: &Env) -> Result<i64, Thrown> {
    env.call_static("java/lang/System", "currentTimeMillis", "()J", ())
}

fn parameter<'a>(uri: &'a Uri, name: &str) -> Option<&'a str> {
    uri.parameters.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str()).filter(|v| !v.is_empty())
}

fn is_set(uri: &Uri, name: &str) -> bool {
    parameter(uri, name).is_some_and(|value| !matches!(value, "0" | "false"))
}

/// If the caller is a program that synchronizes. Its changes are no news for the server.
fn is_sync(uri: &Uri) -> bool {
    is_set(uri, "caller_is_syncadapter")
}

fn among(column: &str, ids: &[i64]) -> Condition {
    if ids.is_empty() {
        return Condition::new("0", Vec::new());
    }
    let ids = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(", ");
    Condition::new(format!("{column} IN ({ids})"), Vec::new())
}

impl Contacts {
    fn tell(env: &Env) -> Result<(), Thrown> {
        crate::services::content::changed(env, Uri::object(env, &format!("content://{AUTHORITY}"))?)
    }

    /// Runs changes as one, and tells everybody at their end.
    fn change<R>(&self, env: &Env, work: impl FnOnce() -> Result<R, Thrown>) -> Result<R, Thrown> {
        let (result, is_news) = self.change_quietly(env, work)?;
        if is_news {
            Self::tell(env)?;
        }
        Ok(result)
    }

    /// Runs changes as one, and gives with the result if apps have to look again.
    fn change_quietly<R>(
        &self,
        env: &Env,
        work: impl FnOnce() -> Result<R, Thrown>,
    ) -> Result<(R, bool), Thrown> {
        // Set at the end of the outermost change, while no other thread can begin one.
        let done = std::cell::Cell::new(None);
        let result = self.store.change(env, work, |is_well| {
            if is_well {
                self.settle(env)?;
            }
            let pending = std::mem::take(&mut *self.pending.lock());
            done.set(is_well.then_some(pending));
            Ok(())
        })?;
        let Some(done) = done.take() else { return Ok((result, false)) };
        if done.has_old_photos {
            self.store.change(env, || self.sweep_photos(env), |_| Ok(()))?;
        }
        Ok((result, done.is_news))
    }

    fn known(env: &Env, uri: &Uri) -> Result<Address, Thrown> {
        address(uri).ok_or_else(|| env.throw_argument(&format!("Unknown URI {uri}")))
    }

    fn unsupported(env: &Env, uri: &Uri) -> Thrown {
        let text = match uri.parts()[..] {
            ["contacts"] => "Aggregate contacts are created automatically".into(),
            _ => format!("Not supported for {uri}"),
        };
        env.throw("java/lang/UnsupportedOperationException", &text)
    }

    /// The condition of an address together with that of its parameters.
    fn condition(env: &Env, uri: &Uri, address: &Address) -> Result<Condition, Thrown> {
        let mut all = vec![address.condition.sql.clone()];
        let mut values = address.condition.values.clone();
        if let Some((sql, more)) = account(env, uri)?.and_then(|a| a.condition(address.view)) {
            all.push(sql);
            values.extend(more);
        }
        if address.view == "all_data" && is_set(uri, "visible_contacts_only") {
            all.push("in_visible_group = 1".into());
        }
        all.retain(|sql| !sql.is_empty());
        let sql = all.into_iter().map(|sql| format!("({sql})")).collect::<Vec<_>>().join(" AND ");
        Ok(Condition::new(sql, values))
    }

    /// Numbers of the rows that a call changes.
    fn chosen(
        &self,
        env: &Env,
        uri: &Uri,
        address: &Address,
        kind: Kind,
        query: &Query,
    ) -> Result<Vec<i64>, Thrown> {
        if self.store.is_changing() {
            // What came before in the same batch counts.
            self.settle(env)?;
        }
        let column = if kind == Kind::Status { "presence_data_id" } else { "_id" };
        self.store.numbers(env, column, address.view, &Self::condition(env, uri, address)?, query)
    }

    /// Answers a question with the rows of a view.
    fn select(
        &self,
        env: &Env,
        uri: &Uri,
        address: &Address,
        condition: &Condition,
        query: &Query,
    ) -> Result<Ref, Thrown> {
        let mut query = query.clone();
        let is_once =
            address.is_once || address.view == "all_data" && is_set(uri, "remove_duplicate_entries");
        if is_once && query.group.is_empty() {
            query.group = " GROUP BY contact_id, data1".into();
        }
        let limit = parameter(uri, "limit").and_then(|limit| limit.parse().ok());
        let cursor = self.store.select(env, address.view, condition, &query, address.order, limit)?;
        if parameter(uri, "android.provider.extra.ADDRESS_BOOK_INDEX") == Some("true") {
            self.add_sections(env, address, condition, &query, cursor)?;
        }
        Ok(cursor)
    }

    fn query(&self, env: &Env, uri: &Uri, query: &Query) -> Result<Ref, Thrown> {
        let address = Self::known(env, uri)?;
        if self.store.is_changing() {
            self.settle(env)?;
        }
        let mut condition = Self::condition(env, uri, &address)?;
        let asks_elsewhere =
            parameter(uri, "directory").and_then(|d| d.parse::<i64>().ok()).filter(|d| *d != 0);
        if uri.path.iter().any(|part| part.ends_with("filter_enterprise"))
            && parameter(uri, "directory").is_none()
        {
            return Err(env.throw_argument("Must specify a directory"));
        }
        if let Some(directory) = asks_elsewhere {
            return self.ask_directory(env, uri, &address, directory, query);
        }
        match &address.need {
            Need::Nothing => {}
            Need::NoQuestion => return Err(env.throw_argument(&format!("Unknown URI {uri}"))),
            Need::Found(text) => {
                let _asked = env.blocking(|| self.asked.lock());
                let is_plain = is_set(uri, "deferred_snippeting");
                self.find(env, text, is_plain)?;
                let cursor = self.select(env, uri, &address, &condition, query)?;
                if is_plain {
                    lists::add_extras(env, cursor, |extras| {
                        let key = env.new_string("deferred_snippeting")?;
                        env.call::<()>(extras, "putBoolean", "(Ljava/lang/String;Z)V", (key, true))
                    })?;
                }
                return Ok(cursor);
            }
            Need::Caller(number) => {
                let rows = self.callers(env, number)?;
                condition = among("data_id", &rows);
            }
            Need::Similar(person) => {
                let names: Vec<String> = uri
                    .parameters
                    .iter()
                    .filter(|(name, _)| name == "query")
                    .filter_map(|(_, value)| Some(value.strip_prefix("name:")?.to_owned()))
                    .collect();
                let mut found = self.similar(env, *person, &names)?;
                // `AggregationSuggestions.DEFAULT_LIMIT` of phones.
                found.truncate(parameter(uri, "limit").and_then(|l| l.parse().ok()).unwrap_or(5));
                condition = among("_id", &found);
            }
            Need::Directories => self.look_for_directories(env)?,
            Need::Name => return lists::whole_name(env, uri, query),
            Need::Card(keys) => {
                let name = if keys.contains(':') { "contacts.vcf" } else { "contact.vcf" };
                let row = vec![("_display_name", Cell::Text(name.into())), ("_size", Cell::Null)];
                return table(env, query, &["_display_name", "_size"], [row]);
            }
        }
        self.select(env, uri, &address, &condition, query)
    }

    fn insert(&self, env: &Env, uri: &Uri, values: Ref) -> Result<Ref, Thrown> {
        let address = Self::known(env, uri)?;
        let Some(kind) = address.kind.filter(|_| address.may_insert()) else {
            return Err(Self::unsupported(env, uri));
        };
        let row = values_of(env, values)?;
        let id = self.change(env, || self.add(env, uri, &address, kind, row, is_sync(uri)))?;
        let Some(id) = id else { return Ok(Ref::NULL) };
        let text = if kind == Kind::Settings {
            uri.text.clone()
        } else {
            format!("content://{AUTHORITY}/{}/{id}", home(kind, &address))
        };
        Uri::object(env, &text)
    }

    fn update(&self, env: &Env, uri: &Uri, values: Ref, query: &Query) -> Result<i32, Thrown> {
        let address = Self::known(env, uri)?;
        let Some(kind) = address.kind.filter(|_| address.may_update()) else {
            return Err(Self::unsupported(env, uri));
        };
        match kind {
            Kind::Usage => return Ok(0),
            Kind::Directories => return self.look_for_directories(env).map(|()| 0),
            _ => {}
        }
        let row = values_of(env, values)?;
        self.change(env, || {
            if kind == Kind::Joins {
                return self.set_join(env, &row);
            }
            let chosen = self.chosen(env, uri, &address, kind, query)?;
            chosen.iter().try_for_each(|id| self.set(env, kind, *id, &row, is_sync(uri)))?;
            Ok(chosen.len() as i32)
        })
    }

    fn delete(&self, env: &Env, uri: &Uri, query: &Query) -> Result<i32, Thrown> {
        let address = Self::known(env, uri)?;
        let Some(kind) = address.kind.filter(|_| address.may_delete()) else {
            return Err(Self::unsupported(env, uri));
        };
        if kind == Kind::Usage {
            return Ok(0);
        }
        self.change(env, || {
            let chosen = self.chosen(env, uri, &address, kind, query)?;
            chosen.iter().try_for_each(|id| self.erase(env, kind, *id, is_sync(uri)))?;
            self.pending.lock().has_old_photos = true;
            Ok(chosen.len() as i32)
        })
    }
}

impl Provider for Shared {
    fn permissions(&self) -> [Option<&'static str>; 2] {
        ["android.permission.READ_CONTACTS", "android.permission.WRITE_CONTACTS"].map(Some)
    }

    fn query(&self, env: &Env, uri: &Uri, query: &Query) -> Result<Ref, Thrown> {
        self.0.query(env, uri, query)
    }

    fn mime(&self, env: &Env, uri: &Uri) -> Result<Option<String>, Thrown> {
        if let ["data", id] | ["profile", "data", id] = uri.parts()[..]
            && let Ok(id) = id.parse::<i64>()
        {
            // Apps have rows of their own kind, and an activity that shows them.
            let row =
                self.0.store.first(env, "SELECT mimetype FROM data WHERE _id = ?", &[Value::Int(id)])?;
            return Ok(row.map(|row| row[0].to_text().text().into_owned()));
        }
        Ok(mime(uri).map(str::to_owned))
    }

    fn insert(&self, env: &Env, uri: &Uri, values: Ref) -> Result<Ref, Thrown> {
        self.0.insert(env, uri, values)
    }

    fn together(&self, env: &Env, changes: &mut dyn FnMut() -> Result<Ref, Thrown>) -> Result<Ref, Thrown> {
        self.0.change(env, changes)
    }

    fn update(&self, env: &Env, uri: &Uri, values: Ref, query: &Query) -> Result<i32, Thrown> {
        self.0.update(env, uri, values, query)
    }

    fn delete(&self, env: &Env, uri: &Uri, query: &Query) -> Result<i32, Thrown> {
        self.0.delete(env, uri, query)
    }

    fn open(&self, env: &Env, uri: &Uri, mode: &str) -> Result<Fd, Thrown> {
        let address = Contacts::known(env, uri)?;
        if !mode.contains('w') {
            return self.0.open_file(env, uri, &address);
        }
        match address.file {
            File::Own(raw) => self.write_photo(env, raw),
            _ => Err(env.throw("java/io/FileNotFoundException", &format!("Nobody can write to {uri}"))),
        }
    }

    fn call(&self, env: &Env, method: &str, argument: Option<String>, extras: Ref) -> Result<Ref, Thrown> {
        self.0.call(env, method, argument, extras)
    }
}
