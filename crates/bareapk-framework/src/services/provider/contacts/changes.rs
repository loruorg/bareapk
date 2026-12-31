//! What apps and programs that synchronize write into the tables.

use bareapk_sql::Value;
use bareapk_vm::{Env, Ref, Thrown};

use super::super::Uri;
use super::super::rows::{Row, set, text_of};
use super::address::{Address, Kind};
use super::people::join;
use super::schema::{EMAIL, IM, MEMBER, NAME, PHONE, PHOTO, POSTAL};
use super::{Contacts, names, search};
use crate::natives::database;

/// Columns of a raw contact that the provider keeps itself. Nobody counts calls any more.
const OWN: [&str; 19] = [
    "_id",
    "contact_id",
    "version",
    "times_contacted",
    "last_time_contacted",
    "metadata_dirty",
    "account_type_and_data_set",
    "raw_contact_is_user_profile",
    "is_profile",
    "display_name",
    "display_name_alt",
    "display_name_source",
    "phonetic_name",
    "phonetic_name_style",
    "sort_key",
    "sort_key_alt",
    "phonebook_label",
    "phonebook_label_alt",
    "name_key",
];

/// Columns of a whole person that somebody can change.
const OF_PERSON: [&str; 4] = ["starred", "pinned", "custom_ringtone", "send_to_voicemail"];

/// Street, box, quarter, city, region, code and country of a postal address.
const POSTAL_PARTS: [&str; 7] = ["data4", "data5", "data6", "data7", "data8", "data9", "data10"];

/// `Im.PROTOCOL_CUSTOM`.
const CUSTOM_PROTOCOL: i64 = -1;

/// An account that an address names.
pub(super) struct Account {
    name: String,
    kind: String,
    set: Option<String>,
}

fn parameter(uri: &Uri, name: &str) -> Option<String> {
    uri.parameters.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone()).filter(|v| !v.is_empty())
}

pub(super) fn account(env: &Env, uri: &Uri) -> Result<Option<Account>, Thrown> {
    match (parameter(uri, "account_name"), parameter(uri, "account_type")) {
        (Some(name), Some(kind)) => Ok(Some(Account { name, kind, set: parameter(uri, "data_set") })),
        (None, None) => Ok(None),
        _ => {
            let text = format!("Must specify both or neither of ACCOUNT_NAME and ACCOUNT_TYPE; URI: {uri}");
            Err(env.throw_argument(&text))
        }
    }
}

impl Account {
    /// The condition for the rows of the account in a view, if the view knows accounts.
    pub(super) fn condition(&self, view: &str) -> Option<(String, Vec<Value>)> {
        const WITH_SET: [&str; 7] = [
            "all_raws",
            "all_data",
            "entities",
            "person_entities",
            "all_groups",
            "counted_groups",
            "all_settings",
        ];
        let own = "account_name = ? AND account_type = ?";
        let mut values = vec![Value::from(self.name.as_str()), Value::from(self.kind.as_str())];
        if view == "syncstate" {
            return Some((own.into(), values));
        }
        values.push(Value::from(self.set.as_deref()));
        let own = format!("{own} AND data_set IS ?");
        match view {
            "contacts" | "strequents" => {
                Some((format!("_id IN (SELECT contact_id FROM raw_contacts WHERE {own})"), values))
            }
            _ => WITH_SET.contains(&view).then_some((own, values)),
        }
    }
}

fn number(row: &Row, column: &str) -> Option<i64> {
    text_of(row, column)?.trim().parse().ok()
}

fn is_named(row: &Row, column: &str) -> bool {
    row.iter().any(|(name, _)| name == column)
}

fn take(row: &mut Row, column: &str) -> Option<Value> {
    let at = row.iter().position(|(name, _)| name == column)?;
    Some(row.remove(at).1)
}

/// Puts the account of the address into a new row, and refuses a row with half of one.
fn put_account(env: &Env, uri: &Uri, row: &mut Row) -> Result<(), Thrown> {
    let get = |row: &Row, column: &str| text_of(row, column).filter(|t| !t.is_empty());
    let given = account(env, uri)?;
    match (get(row, "account_name"), get(row, "account_type"), given) {
        (Some(name), Some(kind), Some(given)) if name != given.name || kind != given.kind => {
            Err(env.throw_argument("When both specified, ACCOUNT_NAME and ACCOUNT_TYPE must match"))
        }
        (Some(_), Some(_), _) => Ok(()),
        (None, None, None) => {
            // An empty name is none.
            row.retain(|(name, _)| !matches!(name.as_str(), "account_name" | "account_type"));
            Ok(())
        }
        (None, None, Some(given)) => {
            set(row, "account_name", Value::from(given.name.as_str()));
            set(row, "account_type", Value::from(given.kind.as_str()));
            if !is_named(row, "data_set") {
                set(row, "data_set", Value::from(given.set.as_deref()));
            }
            Ok(())
        }
        _ => Err(env.throw_argument("Must specify both or neither of ACCOUNT_NAME and ACCOUNT_TYPE")),
    }
}

/// Fills in the whole address from its parts, or puts a whole one into the first part.
fn complete_postal(change: &mut Row, old: &Row) {
    let filled = |row: &Row, column: &str| text_of(row, column).filter(|t| !t.trim().is_empty());
    let has_part = POSTAL_PARTS.iter().any(|c| filled(change, c).is_some());
    if let Some(whole) = filled(change, "data1") {
        if !has_part {
            POSTAL_PARTS.iter().for_each(|c| set(change, c, Value::Null));
            set(change, POSTAL_PARTS[0], Value::from(whole.as_str()));
        }
    } else if POSTAL_PARTS.iter().any(|c| is_named(change, c)) {
        let part = |column: &str| {
            let row = if is_named(change, column) { &*change } else { old };
            filled(row, column).unwrap_or_default()
        };
        let [street, post_box, quarter, city, region, code, country] = POSTAL_PARTS.map(part);
        let join = |parts: &[&str], between: &str| {
            parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(between)
        };
        let place = join(&[&join(&[&city, &region], ", "), &code], " ");
        let whole = join(&[&street, &post_box, &quarter, &place, &country], "\n");
        set(change, "data1", Some(whole).filter(|w| !w.is_empty()).into());
    }
}

impl Contacts {
    /// A phone number as all countries write it, if it can be one of this country or has its own code.
    fn international(env: &Env, number: &str) -> Result<Option<String>, Thrown> {
        if number.trim_start().starts_with('+') {
            let digits = search::digits(number);
            return Ok((8..=15).contains(&digits.len()).then(|| format!("+{digits}")));
        }
        let locale = database::locale(env)?;
        let is_country = |part: &&str| part.len() == 2 && part.bytes().all(|b| b.is_ascii_uppercase());
        let Some(country) = locale.split('-').skip(1).find(is_country) else { return Ok(None) };
        let types = "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;";
        let given = (env.new_string(number)?, env.new_string(country)?);
        let class = "android/telephony/PhoneNumberUtils";
        crate::java::string(env, env.call_static::<Ref>(class, "formatNumberToE164", types, given)?)
    }

    /// The group that an account knows by a name of its own. A new one is made when the group comes later than its members.
    fn group_of(&self, env: &Env, raw: i64, source: &str) -> Result<i64, Thrown> {
        let own = [Value::Int(raw), Value::from(source)];
        let sql = "SELECT g._id FROM groups g JOIN raw_contacts r ON r.account_name IS g.account_name AND r.account_type IS \
                   g.account_type AND r.data_set IS g.data_set WHERE r._id = ? AND g.sourceid = ? AND g.deleted = 0";
        if let Some(known) = self.store.first(env, sql, &own)? {
            return Ok(known[0].to_int());
        }
        let sql = "INSERT INTO groups (account_name, account_type, data_set, sourceid, dirty) SELECT account_name, \
                   account_type, data_set, ?2, 0 FROM raw_contacts WHERE _id = ?1";
        self.store.sql(env, sql, &own)?;
        Ok(self.store.first(env, "SELECT max(_id) FROM groups", &[])?.map_or(0, |row| row[0].to_int()))
    }

    /// Fills in what follows from the other columns, as the provider of a phone does. False when the row says nothing.
    fn prepare(&self, env: &Env, raw: i64, mime: &str, row: &mut Row, old: &Row) -> Result<bool, Thrown> {
        match mime {
            NAME => names::complete(row, old),
            POSTAL => complete_postal(row, old),
            PHONE if !is_named(row, "data1") => row.retain(|(name, _)| name != "data4"),
            PHONE => {
                let text = text_of(row, "data1");
                let digits = text.as_deref().map(search::digits);
                set(row, "tail", digits.as_deref().and_then(search::tail).into());
                set(row, "digits", digits.into());
                if text_of(row, "data4").is_none() {
                    let number = text.map_or(Ok(None), |t| Self::international(env, &t))?;
                    set(row, "data4", number.into());
                }
            }
            MEMBER => {
                let source = take(row, "group_sourceid").filter(|v| !v.is_null());
                let source = source.map(|v| v.to_text().text().into_owned());
                match (number(row, "data1"), source) {
                    (None, Some(source)) => {
                        let group = self.group_of(env, raw, &source)?;
                        set(row, "data1", Value::Int(group));
                    }
                    (Some(_), None) => {}
                    (None, None) if !old.is_empty() => {}
                    _ => {
                        let text = "you must set exactly one of group source id or group row id";
                        return Err(env.throw_argument(text));
                    }
                }
            }
            PHOTO => return self.prepare_photo(env, row),
            _ => {}
        }
        Ok(true)
    }

    /// Only one row of a kind is the preferred one of a raw contact, and only one that of a person.
    fn prefer(&self, env: &Env, raw: i64, mime: &str, id: i64, row: &Row) -> Result<(), Thrown> {
        let of = |column: &str| number(row, column).map(|n| n != 0);
        let values = [Value::Int(raw), Value::from(mime), Value::Int(id)];
        let first = "UPDATE data SET is_primary = (_id = ?3) WHERE raw_contact_id = ?1 AND mimetype = ?2";
        let first_of_person = "UPDATE data SET is_super_primary = (_id = ?3) WHERE mimetype = ?2 AND (raw_contact_id = ?1 OR \
                               raw_contact_id IN (SELECT o._id FROM raw_contacts r JOIN raw_contacts o ON o.contact_id = \
                               r.contact_id WHERE r._id = ?1))";
        if of("is_super_primary") == Some(true) {
            self.store.sql(env, first_of_person, &values)?;
            self.store.sql(env, first, &values)?;
        } else if of("is_primary") == Some(true) {
            self.store.sql(env, first, &values)?;
        }
        Ok(())
    }

    fn add_data(&self, env: &Env, mut row: Row, is_sync: bool) -> Result<i64, Thrown> {
        let Some(raw) = number(&row, "raw_contact_id") else {
            return Err(env.throw_argument("raw_contact_id is required"));
        };
        let Some(mime) = text_of(&row, "mimetype").filter(|m| !m.is_empty()) else {
            return Err(env.throw_argument("mimetype is required"));
        };
        row.retain(|(name, _)| name != "_id");
        if !self.prepare(env, raw, &mime, &mut row, &Row::new())? {
            return Ok(0);
        }
        let id = self.store.insert(env, "data", &row)?;
        self.prefer(env, raw, &mime, id, &row)?;
        self.touch(raw, is_sync);
        Ok(id)
    }

    fn change_data(&self, env: &Env, id: i64, row: &Row, is_sync: bool) -> Result<(), Thrown> {
        const OLD: [&str; 13] = [
            "raw_contact_id",
            "mimetype",
            "data1",
            "data2",
            "data3",
            "data4",
            "data5",
            "data6",
            "data7",
            "data8",
            "data9",
            "data10",
            "data11",
        ];
        let old = self.store.rows(env, &OLD, "data WHERE _id = ?", &[Value::Int(id)])?;
        let Some(old) = old.into_iter().next() else { return Ok(()) };
        let raw = number(&old, "raw_contact_id").unwrap_or(0);
        let mime = text_of(&old, "mimetype").unwrap_or_default();
        let mut row = row.clone();
        // A row stays with its owner and keeps its kind.
        row.retain(|(name, _)| !matches!(name.as_str(), "_id" | "raw_contact_id" | "mimetype"));
        if !self.prepare(env, raw, &mime, &mut row, &old)? {
            return Ok(());
        }
        if !row.is_empty() {
            set(&mut row, "data_version", self.next_version(env, id)?);
        }
        self.store.update(env, "data", id, &row)?;
        self.prefer(env, raw, &mime, id, &row)?;
        self.touch(raw, is_sync);
        Ok(())
    }

    fn next_version(&self, env: &Env, data: i64) -> Result<Value, Thrown> {
        let sql = "SELECT data_version + 1 FROM data WHERE _id = ?";
        Ok(self.store.first(env, sql, &[Value::Int(data)])?.map_or(Value::Int(0), |row| row[0].clone()))
    }

    /// A new person, or the owner of the device, who is there once.
    fn new_person(&self, env: &Env, is_profile: bool) -> Result<i64, Thrown> {
        if is_profile
            && let Some(own) = self.store.first(env, "SELECT _id FROM people WHERE is_profile = 1", &[])?
        {
            return Ok(own[0].to_int());
        }
        let row = vec![("is_profile".to_owned(), Value::from(is_profile))];
        self.store.insert(env, "people", &row)
    }

    fn add_raw(&self, env: &Env, mut row: Row, address: &Address, is_sync: bool) -> Result<i64, Thrown> {
        row.retain(|(name, _)| !OWN.contains(&name.as_str()));
        if is_sync && number(&row, "dirty").is_none() {
            set(&mut row, "dirty", Value::Int(0));
        }
        let person = self.new_person(env, address.is_profile)?;
        set(&mut row, "contact_id", Value::Int(person));
        set(&mut row, "is_profile", Value::from(address.is_profile));
        // The end of this change makes it the first version.
        set(&mut row, "version", Value::Int(0));
        let id = self.store.insert(env, "raw_contacts", &row)?;
        if !is_sync {
            let sql = "INSERT INTO data (raw_contact_id, mimetype, data1) SELECT r._id, ?2, g._id FROM raw_contacts r JOIN \
                       groups g ON g.account_name = r.account_name AND g.account_type = r.account_type AND g.data_set IS \
                       r.data_set WHERE r._id = ?1 AND g.auto_add = 1 AND g.deleted = 0";
            self.store.sql(env, sql, &[Value::Int(id), Value::from(MEMBER)])?;
            if number(&row, "starred").is_some_and(|s| s != 0) {
                self.follow_star(env, id, true)?;
            }
        }
        self.touch(id, is_sync);
        Ok(id)
    }

    /// Accounts can have a group for the people with a star.
    fn follow_star(&self, env: &Env, raw: i64, starred: bool) -> Result<(), Thrown> {
        let values = [Value::Int(raw), Value::from(MEMBER)];
        let groups = "SELECT g._id FROM raw_contacts r JOIN groups g ON g.account_name = r.account_name AND g.account_type = \
                      r.account_type AND g.data_set IS r.data_set WHERE r._id = ?1 AND g.favorites = 1 AND g.deleted = 0";
        let sql = if starred {
            format!(
                "INSERT INTO data (raw_contact_id, mimetype, data1) SELECT ?1, ?2, f._id FROM ({groups}) f WHERE NOT \
                 EXISTS (SELECT 1 FROM data WHERE raw_contact_id = ?1 AND mimetype = ?2 AND data1 = f._id)"
            )
        } else {
            format!("DELETE FROM data WHERE raw_contact_id = ?1 AND mimetype = ?2 AND data1 IN ({groups})")
        };
        self.store.sql(env, &sql, &values).map(drop)
    }

    fn change_raw(&self, env: &Env, id: i64, row: &Row, is_sync: bool) -> Result<(), Thrown> {
        let mut row = row.clone();
        row.retain(|(name, _)| !OWN.contains(&name.as_str()));
        // What a caller says itself about the mark stays.
        let is_sync = is_sync || is_named(&row, "dirty");
        let returns = number(&row, "deleted") == Some(0) && {
            let sql = "SELECT 1 FROM raw_contacts WHERE _id = ? AND deleted = 1";
            self.store.first(env, sql, &[Value::Int(id)])?.is_some()
        };
        if returns {
            set(&mut row, "contact_id", Value::Int(self.new_person(env, false)?));
            if !is_named(&row, "aggregation_mode") {
                set(&mut row, "aggregation_mode", Value::Int(0));
            }
        }
        self.store.update(env, "raw_contacts", id, &row)?;
        if let Some(star) = number(&row, "starred").filter(|_| !is_sync) {
            self.follow_star(env, id, star != 0)?;
        }
        if returns || is_named(&row, "aggregation_mode") {
            self.join_by_name(env, id)?;
        }
        self.touch(id, is_sync);
        Ok(())
    }

    fn raws_of(&self, env: &Env, person: i64) -> Result<Vec<i64>, Thrown> {
        let sql = "SELECT _id FROM raw_contacts WHERE contact_id = ?";
        Ok(self.store.sql(env, sql, &[Value::Int(person)])?.iter().map(|row| row[0].to_int()).collect())
    }

    /// A change of a person is one of all its entries.
    fn change_person(&self, env: &Env, person: i64, row: &Row, is_sync: bool) -> Result<(), Thrown> {
        let mut row = row.clone();
        row.retain(|(name, _)| OF_PERSON.contains(&name.as_str()));
        if row.is_empty() {
            return Ok(());
        }
        self.raws_of(env, person)?.into_iter().try_for_each(|raw| self.change_raw(env, raw, &row, is_sync))
    }

    /// Entries of an account stay with a mark until its server knows that they are gone.
    fn delete_raw(&self, env: &Env, raw: i64, is_sync: bool) -> Result<(), Thrown> {
        let own = [Value::Int(raw)];
        let sql = "SELECT contact_id, account_type IS NOT NULL FROM raw_contacts WHERE _id = ?";
        let Some(old) = self.store.first(env, sql, &own)? else { return Ok(()) };
        if is_sync || old[1].to_int() == 0 {
            self.store.sql(env, "DELETE FROM raw_contacts WHERE _id = ?", &own)?;
        } else {
            // `AGGREGATION_MODE_DISABLED`.
            let sql = "UPDATE raw_contacts SET deleted = 1, dirty = 1, version = version + 1, contact_id = NULL, \
                       aggregation_mode = 3 WHERE _id = ?";
            self.store.sql(env, sql, &own)?;
            let sql = format!(
                "DELETE FROM joins WHERE type = {} AND (raw_contact_id1 = ?1 OR raw_contact_id2 = ?1)",
                join::BY_NAME
            );
            self.store.sql(env, &sql, &own)?;
        }
        self.touch_people((!old[0].is_null()).then(|| old[0].to_int()));
        Ok(())
    }

    /// The people of an account can appear in lists or leave them.
    fn touch_account(&self, env: &Env, row: &Row) -> Result<(), Thrown> {
        let own = ["account_name", "account_type"].map(|c| Value::from(text_of(row, c)));
        let sql = "SELECT DISTINCT contact_id FROM raw_contacts WHERE account_name IS ? AND account_type IS ? AND contact_id \
                   IS NOT NULL";
        self.touch_people(self.store.sql(env, sql, &own)?.iter().map(|row| row[0].to_int()));
        Ok(())
    }

    fn touch_members(&self, env: &Env, group: i64) -> Result<(), Thrown> {
        let sql = "SELECT DISTINCT contact_id FROM members WHERE group_id = ?";
        self.touch_people(self.store.sql(env, sql, &[Value::Int(group)])?.iter().map(|row| row[0].to_int()));
        Ok(())
    }

    fn change_group(&self, env: &Env, id: i64, row: &Row, is_sync: bool) -> Result<(), Thrown> {
        let mut row = row.clone();
        row.retain(|(name, _)| !matches!(name.as_str(), "_id" | "version" | "account_type_and_data_set"));
        let dirty = if is_sync || is_named(&row, "dirty") { "" } else { ", dirty = 1" };
        self.store.update(env, "groups", id, &row)?;
        let sql = format!("UPDATE groups SET version = version + 1{dirty} WHERE _id = ?");
        self.store.sql(env, &sql, &[Value::Int(id)])?;
        self.touch_members(env, id)
    }

    fn delete_group(&self, env: &Env, id: i64, is_sync: bool) -> Result<(), Thrown> {
        self.touch_members(env, id)?;
        let own = [Value::Int(id)];
        let is_local = "SELECT 1 FROM groups WHERE _id = ? AND account_type IS NULL";
        if is_sync || self.store.first(env, is_local, &own)?.is_some() {
            return self.store.sql(env, "DELETE FROM groups WHERE _id = ?", &own).map(drop);
        }
        let members = format!("DELETE FROM data WHERE mimetype = '{MEMBER}' AND data1 = ?");
        self.store.sql(env, &members, &own)?;
        let sql = "UPDATE groups SET deleted = 1, dirty = 1, version = version + 1 WHERE _id = ?";
        self.store.sql(env, sql, &own).map(drop)
    }

    /// Notes if somebody can be reached, and what that person says. Gives the row of the address that it is about.
    fn add_status(&self, env: &Env, row: &Row) -> Result<Option<i64>, Thrown> {
        let handle = text_of(row, "im_handle").filter(|h| !h.is_empty());
        let protocol = number(row, "protocol");
        let custom = text_of(row, "custom_protocol").filter(|c| !c.is_empty());
        if protocol == Some(CUSTOM_PROTOCOL) && custom.is_none() {
            let text = "CUSTOM_PROTOCOL is required when PROTOCOL=PROTOCOL_CUSTOM";
            return Err(env.throw_argument(text));
        }
        let of_data = "SELECT d._id, r.contact_id FROM data d JOIN raw_contacts r ON r._id = d.raw_contact_id WHERE \
                       r.contact_id IS NOT NULL AND ";
        let found = match (number(row, "presence_data_id"), handle, protocol) {
            (Some(id), ..) => self.store.first(env, &format!("{of_data} d._id = ?"), &[Value::Int(id)])?,
            (None, Some(handle), Some(protocol)) => {
                let sql = format!(
                    "{of_data} (d.mimetype = '{IM}' AND d.data5 = ?1 AND (?1 <> {CUSTOM_PROTOCOL} OR d.data6 = ?3) OR \
                     d.mimetype = '{EMAIL}' AND ?1 = 5) AND d.data1 = ?2 ORDER BY d._id LIMIT 1"
                );
                let values = [Value::Int(protocol), Value::from(handle.as_str()), Value::from(custom)];
                self.store.first(env, &sql, &values)?
            }
            _ => return Err(env.throw_argument("PROTOCOL and IM_HANDLE are required")),
        };
        let Some(found) = found else { return Ok(None) };
        let id = found[0].clone();
        let given =
            |column: &str| row.iter().find(|(name, _)| name == column).map(|(_, value)| value.clone());
        self.store.sql(
            env,
            "INSERT OR IGNORE INTO statuses (data_id) VALUES (?)",
            std::slice::from_ref(&id),
        )?;
        for column in ["mode", "chat_capability", "im_account", "im_handle", "protocol", "custom_protocol"] {
            if let Some(value) = given(column).filter(|v| !v.is_null()) {
                let sql = format!("UPDATE statuses SET {column} = ? WHERE data_id = ?");
                self.store.sql(env, &sql, &[value, id.clone()])?;
            }
        }
        if let Some(status) = given("status") {
            let is_empty = status.is_null() || status.to_text().is_empty();
            // Without a time from the caller, only a change of an older text has one.
            let old = self.store.first(
                env,
                "SELECT status, status_ts FROM statuses WHERE data_id = ?",
                std::slice::from_ref(&id),
            )?;
            let old = old.unwrap_or_else(|| vec![Value::Null, Value::Null]);
            let time = match given("status_ts").filter(|v| !v.is_null()) {
                Some(time) => time,
                None if old[0].is_null() || is_empty => Value::Null,
                None if old[0] == status => old[1].clone(),
                None => Value::Int(super::now(env)?),
            };
            let icon = |column: &str| given(column).unwrap_or(Value::Null);
            let values = [
                if is_empty { Value::Null } else { status },
                time,
                icon("status_res_package"),
                icon("status_label"),
                icon("status_icon"),
                id.clone(),
            ];
            let sql = "UPDATE statuses SET status = ?, status_ts = ?, status_res_package = ?, status_label = ?, status_icon \
                       = ? WHERE data_id = ?";
            self.store.sql(env, sql, &values)?;
        }
        self.touch_people([found[1].to_int()]);
        Ok(Some(id.to_int()))
    }

    fn change_status(&self, env: &Env, id: i64, row: &Row) -> Result<(), Thrown> {
        const COLUMNS: [&str; 7] = [
            "mode",
            "chat_capability",
            "status",
            "status_ts",
            "status_res_package",
            "status_label",
            "status_icon",
        ];
        for (column, value) in row.iter().filter(|(name, _)| COLUMNS.contains(&name.as_str())) {
            let sql = format!("UPDATE statuses SET {column} = ? WHERE data_id = ?");
            self.store.sql(env, &sql, &[value.clone(), Value::Int(id)])?;
        }
        self.touch_status(env, id)
    }

    fn touch_status(&self, env: &Env, id: i64) -> Result<(), Thrown> {
        let sql =
            "SELECT contact_id FROM status_updates WHERE presence_data_id = ? AND contact_id IS NOT NULL";
        let person = self.store.first(env, sql, &[Value::Int(id)])?;
        self.touch_people(person.map(|row| row[0].to_int()));
        Ok(())
    }

    /// An account has one row of these, so a new one takes the place of the old one.
    fn put_once(&self, env: &Env, table: &str, row: &Row) -> Result<i64, Thrown> {
        let mut own = ["account_name", "account_type"].map(|c| Value::from(text_of(row, c))).to_vec();
        let mut sql = format!("DELETE FROM {table} WHERE account_name IS ? AND account_type IS ?");
        if table == "settings" {
            sql += " AND data_set IS ?";
            own.push(Value::from(text_of(row, "data_set")));
        }
        self.store.sql(env, &sql, &own)?;
        self.store.insert(env, table, row)
    }

    /// Adds a row and gives its number. None when there is nothing to which it belongs.
    pub(super) fn add(
        &self,
        env: &Env,
        uri: &Uri,
        address: &Address,
        kind: Kind,
        mut row: Row,
        is_sync: bool,
    ) -> Result<Option<i64>, Thrown> {
        if matches!(kind, Kind::Raw | Kind::Groups | Kind::Settings | Kind::SyncState) {
            put_account(env, uri, &mut row)?;
        }
        Ok(Some(match kind {
            Kind::Raw => self.add_raw(env, row, address, is_sync)?,
            Kind::Data => {
                if let Some(owner) = address.owner {
                    set(&mut row, "raw_contact_id", Value::Int(owner));
                }
                self.add_data(env, row, is_sync)?
            }
            Kind::Groups => {
                row.retain(|(name, _)| !matches!(name.as_str(), "_id" | "account_type_and_data_set"));
                if is_sync && !is_named(&row, "dirty") {
                    set(&mut row, "dirty", Value::Int(0));
                }
                let id = self.store.insert(env, "groups", &row)?;
                self.touch_people([]);
                id
            }
            Kind::Settings => {
                row.retain(|(name, _)| !matches!(name.as_str(), "_id" | "any_unsynced"));
                let id = self.put_once(env, "settings", &row)?;
                self.touch_account(env, &row)?;
                id
            }
            Kind::SyncState => {
                row.retain(|(name, _)| !matches!(name.as_str(), "_id" | "data_set"));
                self.put_once(env, "syncstate", &row)?
            }
            Kind::Status => return self.add_status(env, &row),
            Kind::Contacts | Kind::Joins | Kind::Directories | Kind::Usage => return Ok(None),
        }))
    }

    /// Changes one row.
    pub(super) fn set(&self, env: &Env, kind: Kind, id: i64, row: &Row, is_sync: bool) -> Result<(), Thrown> {
        match kind {
            Kind::Contacts => self.change_person(env, id, row, is_sync),
            Kind::Raw => self.change_raw(env, id, row, is_sync),
            Kind::Data => self.change_data(env, id, row, is_sync),
            Kind::Groups => self.change_group(env, id, row, is_sync),
            Kind::Status => self.change_status(env, id, row),
            Kind::Settings | Kind::SyncState => {
                let table = if kind == Kind::Settings { "settings" } else { "syncstate" };
                let mut row = row.clone();
                row.retain(|(name, _)| !matches!(name.as_str(), "_id" | "any_unsynced"));
                self.store.update(env, table, id, &row)?;
                if kind == Kind::SyncState {
                    return Ok(());
                }
                let columns = ["account_name", "account_type"];
                let of = self.store.rows(env, &columns, "settings WHERE _id = ?", &[Value::Int(id)])?;
                of.first().map_or(Ok(()), |of| self.touch_account(env, of))
            }
            Kind::Joins | Kind::Directories | Kind::Usage => Ok(()),
        }
    }

    /// Deletes one row.
    pub(super) fn erase(&self, env: &Env, kind: Kind, id: i64, is_sync: bool) -> Result<(), Thrown> {
        let own = [Value::Int(id)];
        match kind {
            Kind::Contacts => {
                self.raws_of(env, id)?.into_iter().try_for_each(|raw| self.delete_raw(env, raw, is_sync))
            }
            Kind::Raw => self.delete_raw(env, id, is_sync),
            Kind::Data => {
                let raw = self.store.first(env, "SELECT raw_contact_id FROM data WHERE _id = ?", &own)?;
                self.store.sql(env, "DELETE FROM data WHERE _id = ?", &own)?;
                raw.into_iter().for_each(|row| self.touch(row[0].to_int(), is_sync));
                Ok(())
            }
            Kind::Groups => self.delete_group(env, id, is_sync),
            Kind::Settings => {
                let columns = ["account_name", "account_type"];
                let of = self.store.rows(env, &columns, "settings WHERE _id = ?", &own)?;
                self.store.sql(env, "DELETE FROM settings WHERE _id = ?", &own)?;
                of.first().map_or(Ok(()), |of| self.touch_account(env, of))
            }
            Kind::SyncState => self.store.sql(env, "DELETE FROM syncstate WHERE _id = ?", &own).map(drop),
            Kind::Status => {
                self.touch_status(env, id)?;
                self.store.sql(env, "DELETE FROM statuses WHERE data_id = ?", &own).map(drop)
            }
            Kind::Joins | Kind::Directories | Kind::Usage => Ok(()),
        }
    }

    /// Follows a caller who says that two entries are the same person, or are not. Gives the number of pairs.
    pub(super) fn set_join(&self, env: &Env, row: &Row) -> Result<i32, Thrown> {
        let of = |column: &str| number(row, column);
        let (Some(kind), Some(a), Some(b)) = (of("type"), of("raw_contact_id1"), of("raw_contact_id2"))
        else {
            return Ok(0);
        };
        if !(join::AUTOMATIC..=join::SEPARATE).contains(&kind) || a == b {
            return Err(env.throw_argument(&format!("{kind} is no type for the raw contacts {a} and {b}")));
        }
        self.join(env, a, b, kind)?;
        if kind == join::AUTOMATIC {
            self.join_by_name(env, a)?;
            self.join_by_name(env, b)?;
        }
        Ok(1)
    }

    /// Everything of an account goes when the account does.
    pub(super) fn forget_account(&self, env: &Env, name: &str, kind: &str) -> Result<(), Thrown> {
        let own = [Value::from(name), Value::from(kind)];
        self.change(env, || {
            let raws = "SELECT _id FROM raw_contacts WHERE account_name = ? AND account_type = ?";
            for row in self.store.sql(env, raws, &own)? {
                self.delete_raw(env, row[0].to_int(), true)?;
            }
            for table in ["groups", "settings", "syncstate"] {
                let sql = format!("DELETE FROM {table} WHERE account_name = ? AND account_type = ?");
                self.store.sql(env, &sql, &own)?;
            }
            self.sweep_photos(env)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(values: &[(&str, &str)]) -> Row {
        values.iter().map(|(n, v)| ((*n).to_owned(), Value::from(*v))).collect()
    }

    #[test]
    fn completes_postal_addresses() {
        let mut parts =
            row(&[("data4", "Main St 1"), ("data7", "Bern"), ("data9", "3011"), ("data10", "CH")]);
        complete_postal(&mut parts, &Row::new());
        assert_eq!(text_of(&parts, "data1").as_deref(), Some("Main St 1\nBern 3011\nCH"));
        let mut change = row(&[("data8", "BE")]);
        complete_postal(&mut change, &parts);
        assert_eq!(text_of(&change, "data1").as_deref(), Some("Main St 1\nBern, BE 3011\nCH"));
        let mut whole = row(&[("data1", "Moon 2")]);
        complete_postal(&mut whole, &parts);
        assert_eq!(text_of(&whole, "data4").as_deref(), Some("Moon 2"));
        assert!(is_named(&whole, "data7") && text_of(&whole, "data7").is_none());
    }

    #[test]
    fn accounts_have_conditions() {
        let account = Account { name: "a".into(), kind: "b".into(), set: None };
        let (sql, values) = account.condition("all_raws").unwrap();
        assert_eq!(sql, "account_name = ? AND account_type = ? AND data_set IS ?");
        assert_eq!(values, [Value::from("a"), Value::from("b"), Value::Null]);
        assert!(account.condition("contacts").unwrap().0.starts_with("_id IN (SELECT contact_id"));
        assert_eq!(account.condition("syncstate").unwrap().1.len(), 2);
        assert!(account.condition("phone_lookup").is_none());
    }
}
