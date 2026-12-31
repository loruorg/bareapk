//! Joins the entries of several accounts for the same person, and keeps what lists show of each person.

use std::collections::{BTreeMap, BTreeSet};

use bareapk_sql::Value;
use bareapk_vm::{Env, Thrown};

use super::super::rows::{Row, text_of};
use super::names::{Shown, name_key, section};
use super::schema::{EMAIL, IM, MEMBER, NAME, NICKNAME, NOTE, ORGANIZATION, PHONE, PHOTO, POSTAL, SIP};
use super::{Contacts, search};

/// `AggregationExceptions.TYPE_*`, and the reason that the provider finds itself.
pub(super) mod join {
    pub const AUTOMATIC: i64 = 0;
    pub const TOGETHER: i64 = 1;
    pub const SEPARATE: i64 = 2;
    /// Two accounts have somebody with the same name. No app sees this one.
    pub const BY_NAME: i64 = 3;
}

/// `RawContacts.AGGREGATION_MODE_DEFAULT`.
const JOINS_BY_ITSELF: i64 = 0;
/// `DisplayNameSources.STRUCTURED_NAME`.
const REAL_NAME: i64 = 40;

/// What a change has left to do until its end.
#[derive(Default)]
pub(super) struct Pending {
    /// Raw contacts with new rows, and if a server has to hear of it.
    raws: BTreeMap<i64, bool>,
    people: BTreeSet<i64>,
    /// If apps have to look again.
    pub is_news: bool,
    /// If a large picture can be without a row now.
    pub has_old_photos: bool,
}

fn list(ids: impl IntoIterator<Item = i64>) -> String {
    ids.into_iter().map(|id| id.to_string()).collect::<Vec<_>>().join(", ")
}

/// Raw contacts of one person after a change of the joins, with the number that the person keeps.
#[derive(Debug, PartialEq)]
struct Group {
    person: Option<i64>,
    raws: Vec<i64>,
}

/// Puts raw contacts, each with its present person, into groups. `pairs` have to stay together.
fn groups(raws: &[(i64, i64)], pairs: &[(i64, i64)]) -> Vec<Group> {
    let mut group: BTreeMap<i64, i64> = raws.iter().map(|(raw, _)| (*raw, *raw)).collect();
    for (a, b) in pairs {
        let (Some(a), Some(b)) = (group.get(a).copied(), group.get(b).copied()) else { continue };
        let (first, other) = (a.min(b), a.max(b));
        group.values_mut().filter(|g| **g == other).for_each(|g| *g = first);
    }
    let mut out: BTreeMap<i64, Vec<(i64, i64)>> = BTreeMap::new();
    for (raw, person) in raws {
        out.entry(group[raw]).or_default().push((*raw, *person));
    }
    let mut taken = BTreeSet::new();
    out.into_values()
        .map(|all| {
            let person = all.iter().map(|(_, person)| *person).filter(|p| !taken.contains(p)).min();
            taken.extend(person);
            Group { person, raws: all.into_iter().map(|(raw, _)| raw).collect() }
        })
        .collect()
}

/// A raw contact that can give a person its name.
#[derive(Clone, Debug, Default, PartialEq)]
struct Candidate {
    raw: i64,
    name: String,
    source: i64,
    /// If somebody has chosen it.
    is_chosen: bool,
}

/// The best name: the chosen one, or the one that says most.
fn best(all: &[Candidate]) -> i64 {
    let mut best: Option<&Candidate> = None;
    for next in all {
        let is_better = best.is_none_or(|b| {
            let value = |c: &Candidate| (!c.name.is_empty(), c.is_chosen, c.source, c.name.chars().count());
            value(next) > value(b)
        });
        if is_better {
            best = Some(next);
        }
    }
    best.map_or(0, |b| b.raw)
}

/// What a search looks at.
#[derive(Debug, Default, PartialEq)]
struct Known {
    /// Words of the names and firms.
    called: String,
    words: String,
    content: String,
}

fn known(rows: &[Row]) -> Known {
    let (mut called, mut numbers) = (Vec::new(), Vec::new());
    let mut content = Vec::new();
    for row in rows {
        let get = |column: &str| text_of(row, column).filter(|t| !t.trim().is_empty());
        let some = |columns: &[&str], between: &str| {
            columns.iter().filter_map(|c| get(c)).collect::<Vec<_>>().join(between)
        };
        match text_of(row, "mimetype").as_deref() {
            Some(NAME) => called.push(some(&["data1", "data7", "data8", "data9"], " ")),
            Some(NICKNAME) => {
                called.push(some(&["data1"], ""));
                content.push(some(&["data1"], ""));
            }
            Some(ORGANIZATION) => {
                let text = some(&["data4", "data5", "data1"], ", ");
                called.push(text.clone());
                content.push(text);
            }
            Some(PHONE) => {
                content.push(format!("{}{}", search::NUMBER, some(&["data1"], "")));
                numbers.push(some(&["digits"], ""));
                numbers.extend(get("data4").map(|n| search::digits(&n)));
            }
            Some(POSTAL) => content.push(some(&["data1"], "").lines().collect::<Vec<_>>().join(", ")),
            Some(EMAIL | IM | SIP | NOTE) => content.push(some(&["data1"], "")),
            _ => {}
        }
    }
    content.retain(|line| !line.is_empty());
    let (called, content) = (search::as_words(&called.join(" ")), content.join("\n"));
    let more = search::as_words(&format!("{content} {}", numbers.join(" ")));
    Known { words: format!("{called}{}", more.trim_start()), called, content }
}

impl Contacts {
    /// Notes a change of a raw contact.
    pub(super) fn touch(&self, raw: i64, is_sync: bool) {
        let mut pending = self.pending.lock();
        pending.is_news = true;
        *pending.raws.entry(raw).or_insert(false) |= !is_sync;
    }

    /// Notes that something about these people has to be looked up again.
    pub(super) fn touch_people(&self, people: impl IntoIterator<Item = i64>) {
        let mut pending = self.pending.lock();
        pending.is_news = true;
        pending.people.extend(people);
    }

    /// Brings names, joins and lists up to date with the changes so far.
    pub(super) fn settle(&self, env: &Env) -> Result<(), Thrown> {
        let raws = {
            let mut pending = self.pending.lock();
            if pending.raws.is_empty() && pending.people.is_empty() {
                return Ok(());
            }
            std::mem::take(&mut pending.raws)
        };
        let now = super::now(env)?;
        for (raw, is_dirty) in raws {
            let dirty = if is_dirty { "dirty = 1, " } else { "" };
            let sql = format!(
                "UPDATE raw_contacts SET version = version + 1, {dirty}changed = max(changed + 1, ?) WHERE _id = ?"
            );
            self.store.sql(env, &sql, &[Value::Int(now), Value::Int(raw)])?;
            self.refresh(env, raw)?;
            let person = "SELECT contact_id FROM raw_contacts WHERE _id = ? AND contact_id IS NOT NULL";
            let person = self.store.first(env, person, &[Value::Int(raw)])?;
            self.touch_people(person.map(|row| row[0].to_int()));
        }
        let people = std::mem::take(&mut self.pending.lock().people);
        people.into_iter().try_for_each(|person| self.rebuild(env, person, now))
    }

    /// Looks for the name of a raw contact in its rows.
    fn refresh(&self, env: &Env, raw: i64) -> Result<(), Thrown> {
        const COLUMNS: [&str; 12] = [
            "mimetype", "data1", "data2", "data3", "data4", "data5", "data6", "data7", "data8", "data9",
            "data10", "data11",
        ];
        let from = format!(
            "data WHERE raw_contact_id = ? AND mimetype IN ('{NAME}', '{NICKNAME}', '{ORGANIZATION}', '{PHONE}', \
             '{EMAIL}') ORDER BY is_super_primary DESC, is_primary DESC, _id"
        );
        let shown = Shown::of(&self.store.rows(env, &COLUMNS, &from, &[Value::Int(raw)])?);
        let label = |key: &Option<String>| Value::from(section(key.as_deref().unwrap_or_default()).as_str());
        let new = shown.name.as_deref().filter(|_| shown.source == REAL_NAME).map(name_key);
        let sql = "SELECT name_key FROM raw_contacts WHERE _id = ?";
        let Some(old) = self.store.first(env, sql, &[Value::Int(raw)])? else { return Ok(()) };
        let old = (!old[0].is_null()).then(|| old[0].to_text().text().into_owned());
        let values = [
            Value::from(shown.name.clone()),
            Value::from(shown.other),
            Value::Int(shown.source),
            Value::from(shown.phonetic),
            Value::Int(shown.phonetic_style),
            label(&shown.key),
            label(&shown.other_key),
            Value::from(shown.key),
            Value::from(shown.other_key),
            Value::from(new.clone()),
            Value::Int(raw),
        ];
        let sql = "UPDATE raw_contacts SET display_name = ?, display_name_alt = ?, display_name_source = ?, \
                   phonetic_name = ?, phonetic_name_style = ?, phonebook_label = ?, phonebook_label_alt = ?, \
                   sort_key = ?, sort_key_alt = ?, name_key = ? WHERE _id = ?";
        self.store.sql(env, sql, &values)?;
        if old == new { Ok(()) } else { self.join_by_name(env, raw) }
    }

    /// Joins a raw contact with the only person of the same name in other accounts, and leaves the one of its old name.
    pub(super) fn join_by_name(&self, env: &Env, raw: i64) -> Result<(), Thrown> {
        let own = [Value::Int(raw)];
        let left = "DELETE FROM joins WHERE type = 3 AND (raw_contact_id1 = ?1 OR raw_contact_id2 = ?1)";
        self.store.sql(env, left, &own)?;
        self.regroup(env, &[raw])?;
        // The person has entries of other accounts only, and nobody said that they are two.
        let sql = format!(
            "SELECT o.contact_id, min(o._id) FROM raw_contacts r JOIN raw_contacts o ON o.name_key = r.name_key AND \
             o.contact_id <> r.contact_id WHERE r._id = ?1 AND r.name_key <> '' AND r.aggregation_mode = \
             {JOINS_BY_ITSELF} AND o.aggregation_mode = {JOINS_BY_ITSELF} AND r.is_profile = 0 AND o.is_profile = 0 \
             AND r.deleted = 0 AND o.deleted = 0 AND NOT EXISTS (SELECT 1 FROM raw_contacts s WHERE s.contact_id = \
             o.contact_id AND s.account_name IS r.account_name AND s.account_type IS r.account_type AND s.data_set \
             IS r.data_set) AND NOT EXISTS (SELECT 1 FROM joins j JOIN raw_contacts s ON s.contact_id = o.contact_id \
             WHERE j.type = {} AND (j.raw_contact_id1 = r._id AND j.raw_contact_id2 = s._id OR j.raw_contact_id2 = \
             r._id AND j.raw_contact_id1 = s._id)) GROUP BY o.contact_id",
            join::SEPARATE
        );
        match &self.store.sql(env, &sql, &own)?[..] {
            [only] => self.join(env, raw, only[1].to_int(), join::BY_NAME),
            _ => Ok(()),
        }
    }

    /// Says that two raw contacts are the same person or are not.
    pub(super) fn join(&self, env: &Env, a: i64, b: i64, kind: i64) -> Result<(), Thrown> {
        let pair = [Value::Int(a.min(b)), Value::Int(a.max(b))];
        let old = "DELETE FROM joins WHERE raw_contact_id1 = ? AND raw_contact_id2 = ?";
        self.store.sql(env, old, &pair)?;
        if kind != join::AUTOMATIC {
            let sql = format!("INSERT INTO joins (type, raw_contact_id1, raw_contact_id2) VALUES ({kind}, ?, ?)");
            self.store.sql(env, &sql, &pair)?;
        }
        self.regroup(env, &[a, b])
    }

    /// Finds out again which raw contacts are the same person, among those of the people behind some.
    fn regroup(&self, env: &Env, raws: &[i64]) -> Result<(), Thrown> {
        let sql = format!(
            "SELECT _id, contact_id FROM raw_contacts WHERE is_profile = 0 AND contact_id IN (SELECT contact_id FROM \
             raw_contacts WHERE _id IN ({}))",
            list(raws.iter().copied())
        );
        let number = |row: &Vec<Value>| (row[0].to_int(), row[1].to_int());
        let raws: Vec<(i64, i64)> = self.store.sql(env, &sql, &[])?.iter().map(number).collect();
        let all = list(raws.iter().map(|(raw, _)| *raw));
        let sql = format!(
            "SELECT raw_contact_id1, raw_contact_id2 FROM joins WHERE type <> {} AND raw_contact_id1 IN ({all}) AND \
             raw_contact_id2 IN ({all})",
            join::SEPARATE
        );
        let pairs: Vec<(i64, i64)> = self.store.sql(env, &sql, &[])?.iter().map(number).collect();
        for group in groups(&raws, &pairs) {
            let person = match group.person {
                Some(person) => person,
                None => self.store.insert(env, "people", &Row::new())?,
            };
            let old: BTreeSet<i64> =
                raws.iter().filter(|(raw, _)| group.raws.contains(raw)).map(|(_, person)| *person).collect();
            if old.len() == 1 && old.contains(&person) {
                continue;
            }
            let sql = format!("UPDATE raw_contacts SET contact_id = ? WHERE _id IN ({})", list(group.raws));
            self.store.sql(env, &sql, &[Value::Int(person)])?;
            // Two chosen rows of a kind are none.
            let own = "raw_contact_id IN (SELECT _id FROM raw_contacts WHERE contact_id = ?1)";
            let sql = format!(
                "UPDATE data SET is_super_primary = 0 WHERE {own} AND mimetype IN (SELECT mimetype FROM data WHERE \
                 {own} AND is_super_primary = 1 GROUP BY mimetype HAVING count(*) > 1)"
            );
            self.store.sql(env, &sql, &[Value::Int(person)])?;
            self.touch_people(old.into_iter().chain([person]));
        }
        Ok(())
    }

    /// Writes down that a person is gone, for apps that keep a copy of the list.
    fn forget_person(&self, env: &Env, person: i64, now: i64) -> Result<(), Thrown> {
        let sql = "INSERT OR REPLACE INTO gone SELECT _id, max(changed + 1, ?) FROM people WHERE _id = ?";
        self.store.sql(env, sql, &[Value::Int(now), Value::Int(person)])?;
        self.store.sql(env, "DELETE FROM people WHERE _id = ?", &[Value::Int(person)]).map(drop)
    }

    /// Puts together what lists show of a person.
    fn rebuild(&self, env: &Env, person: i64, now: i64) -> Result<(), Thrown> {
        let own = [Value::Int(person)];
        let sql = format!(
            "SELECT r._id, r.display_name, r.display_name_source, EXISTS (SELECT 1 FROM data d WHERE \
             d.raw_contact_id = r._id AND d.mimetype = '{NAME}' AND d.is_super_primary = 1) FROM raw_contacts r WHERE \
             r.contact_id = ? ORDER BY r._id"
        );
        let raws = self.store.sql(env, &sql, &own)?;
        if raws.is_empty() {
            return self.forget_person(env, person, now);
        }
        let candidate = |row: &Vec<Value>| Candidate {
            raw: row[0].to_int(),
            name: if row[1].is_null() { String::new() } else { row[1].to_text().text().into_owned() },
            source: row[2].to_int(),
            is_chosen: row[3].to_int() != 0,
        };
        let name = best(&raws.iter().map(candidate).collect::<Vec<_>>());
        let key: Vec<String> = raws.iter().map(|row| format!("0r{}", row[0].to_int())).collect();
        let of_raws = "raw_contact_id IN (SELECT _id FROM raw_contacts WHERE contact_id = ?)";
        let sql = format!(
            "SELECT _id, data14 FROM data WHERE {of_raws} AND mimetype = '{PHOTO}' AND length(data15) > 0 ORDER BY \
             is_super_primary DESC, raw_contact_id = {name} DESC, data14 IS NULL, is_primary DESC, _id LIMIT 1"
        );
        let photo = self.store.first(env, &sql, &own)?.unwrap_or_else(|| vec![Value::Null, Value::Null]);
        const COLUMNS: [&str; 9] =
            ["mimetype", "data1", "data4", "data5", "data7", "data8", "data9", "digits", "raw_contact_id"];
        let from = format!("data WHERE {of_raws} AND mimetype <> '{PHOTO}' ORDER BY raw_contact_id, _id");
        let rows = self.store.rows(env, &COLUMNS, &from, &own)?;
        let has_phone = rows.iter().any(|row| text_of(row, "mimetype").as_deref() == Some(PHONE));
        let known = known(&rows);
        let status = "SELECT t.data_id, t.mode, t.chat_capability, t.status FROM statuses t JOIN data d ON d._id = \
                      t.data_id JOIN raw_contacts r ON r._id = d.raw_contact_id WHERE r.contact_id = ? ORDER BY \
                      t.status_ts DESC, t.data_id";
        let status = self.store.sql(env, status, &own)?;
        let presence = status.iter().max_by_key(|row| row[1].to_int());
        let of_presence = |at: usize| presence.map_or(Value::Null, |row| row[at].clone());
        let says = status.iter().find(|row| !row[3].is_null()).map_or(Value::Null, |row| row[0].clone());
        let values = [
            Value::Int(name),
            Value::from(key.join(".").as_str()),
            photo[0].clone(),
            photo[1].clone(),
            Value::from(has_phone),
            of_presence(1),
            of_presence(2),
            says,
            Value::Int(now),
            Value::from(known.words.as_str()),
            Value::from(known.called.as_str()),
            Value::from(known.content.as_str()),
            Value::Int(person),
        ];
        // The place of a person that somebody has put first is the first one of all entries.
        let sql = format!(
            "UPDATE people SET name_raw_contact_id = ?1, lookup = ?2, photo_id = ?3, photo_file_id = ?4, \
             has_phone_number = ?5, presence = ?6, chat_capability = ?7, status_data_id = ?8, changed = \
             max(changed + 1, ?9), words = ?10, called = ?11, content = ?12, (starred, pinned, custom_ringtone, \
             send_to_voicemail, is_profile, in_visible_group) = (SELECT max(r.starred), coalesce(min(CASE WHEN \
             r.pinned > 0 THEN r.pinned END), max(r.pinned)), max(r.custom_ringtone), min(r.send_to_voicemail), \
             max(r.is_profile), max(CASE WHEN r.account_type IS NULL THEN 1 ELSE coalesce((SELECT \
             max(g.group_visible) FROM data d JOIN groups g ON g._id = d.data1 WHERE d.raw_contact_id = r._id AND \
             d.mimetype = '{MEMBER}'), (SELECT s.ungrouped_visible FROM settings s WHERE s.account_name = \
             r.account_name AND s.account_type = r.account_type AND s.data_set IS r.data_set), 0) END) FROM \
             raw_contacts r WHERE r.contact_id = ?13) WHERE _id = ?13"
        );
        self.store.sql(env, &sql, &values).map(drop)
    }

    /// Fills in what an older layout of the tables did not have.
    pub(super) fn repair(&self, env: &Env) -> Result<(), Thrown> {
        let old = "SELECT _id FROM raw_contacts WHERE display_name_source IS NULL AND deleted = 0";
        let old = self.store.sql(env, old, &[])?;
        if old.is_empty() {
            return Ok(());
        }
        let work = || -> Result<(), Thrown> {
            let phones = format!("SELECT _id, data1 FROM data WHERE mimetype = '{PHONE}' AND digits IS NULL");
            for row in self.store.sql(env, &phones, &[])? {
                let digits = search::digits(&row[1].to_text().text());
                let values = [Value::from(search::tail(&digits)), Value::from(digits.as_str()), row[0].clone()];
                self.store.sql(env, "UPDATE data SET tail = ?, digits = ? WHERE _id = ?", &values)?;
            }
            old.iter().for_each(|row| self.touch(row[0].to_int(), true));
            Ok(())
        };
        self.change(env, work)
    }

    /// People who can be the same as `person`, or as somebody with one of `names`.
    pub(super) fn similar(&self, env: &Env, person: i64, names: &[String]) -> Result<Vec<i64>, Thrown> {
        let keys: Vec<Value> = names.iter().map(|n| Value::from(name_key(n).as_str())).collect();
        let marks = vec!["?"; keys.len()].join(", ");
        let sql = if names.is_empty() {
            // The same name, number or address.
            let own = format!("SELECT _id FROM raw_contacts WHERE contact_id = {person}");
            format!(
                "SELECT DISTINCT o.contact_id FROM raw_contacts o WHERE o.name_key <> '' AND o.name_key IN (SELECT \
                 name_key FROM raw_contacts WHERE contact_id = {person}) OR o._id IN (SELECT d.raw_contact_id FROM \
                 data d WHERE d.mimetype = '{PHONE}' AND d.tail IN (SELECT tail FROM data WHERE raw_contact_id IN \
                 ({own})) OR d.mimetype = '{EMAIL}' AND d.data1 IN (SELECT data1 FROM data WHERE mimetype = \
                 '{EMAIL}' AND raw_contact_id IN ({own})))"
            )
        } else {
            format!("SELECT DISTINCT contact_id FROM raw_contacts WHERE name_key IN ({marks})")
        };
        let found = self.store.sql(env, &sql, &keys)?;
        Ok(found.iter().map(|row| row[0].to_int()).filter(|id| *id != 0 && *id != person).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_make_people() {
        let group = |person, raws: &[i64]| Group { person, raws: raws.to_vec() };
        // Joined: the first number stays.
        assert_eq!(groups(&[(1, 1), (4, 4)], &[(1, 4)]), [group(Some(1), &[1, 4])]);
        // Taken apart: the first entry keeps the number.
        assert_eq!(groups(&[(1, 1), (4, 1)], &[]), [group(Some(1), &[1]), group(None, &[4])]);
        let chain = groups(&[(1, 7), (2, 5), (3, 6)], &[(2, 3), (1, 2)]);
        assert_eq!(chain, [group(Some(5), &[1, 2, 3])]);
        assert_eq!(groups(&[], &[(1, 2)]), []);
    }

    #[test]
    fn the_best_name_wins() {
        let c = |raw, name: &str, source, is_chosen| Candidate { raw, name: name.into(), source, is_chosen };
        assert_eq!(best(&[]), 0);
        assert_eq!(best(&[c(1, "", 0, false)]), 1);
        assert_eq!(best(&[c(1, "a@b", 10, false), c(2, "Ada", 40, false)]), 2);
        assert_eq!(best(&[c(1, "Ada King", 40, false), c(2, "Ada", 40, false)]), 1);
        assert_eq!(best(&[c(1, "Ada King", 40, false), c(2, "Ada", 40, true)]), 2);
        assert_eq!(best(&[c(1, "Ada", 40, false), c(2, "Eve", 40, false)]), 1);
    }

    #[test]
    fn a_search_knows_words_and_numbers() {
        let row = |values: &[(&str, &str)]| -> Row {
            values.iter().map(|(n, v)| ((*n).to_owned(), Value::from(*v))).collect()
        };
        let rows = [
            row(&[("mimetype", NAME), ("data1", "Zoë Kay")]),
            row(&[("mimetype", PHONE), ("data1", "030 1234"), ("digits", "0301234"), ("data4", "+49301234")]),
            row(&[("mimetype", ORGANIZATION), ("data1", "Doe Corp")]),
            row(&[("mimetype", POSTAL), ("data1", "Main Street 1\nBerlin")]),
        ];
        let known = known(&rows);
        assert_eq!(known.called, " zoe kay doe corp ");
        assert_eq!(known.content, "\u{1}030 1234\nDoe Corp\nMain Street 1, Berlin");
        assert!(known.words.starts_with(" zoe kay doe corp 030 1234 ") && known.words.contains(" 49301234 "));
    }
}
