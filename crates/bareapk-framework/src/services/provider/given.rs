//! The rows that the phone of the option `device` has from the start: its contacts, messages, calls and events. They stand beside the
//! rows that apps make.
//!
//! A table in the file of the provider says which row each entry of a list has become. An app can change or delete such a row as any
//! other one, and then it stays like this. The row goes when the phone does not have its entry any more. A file gets the table with
//! the first entry, so nobody else pays for it.

use std::collections::HashMap;

use bareapk_sql::Value;
use bareapk_vm::{Env, Thrown};
use serde::Serialize;

use super::rows::Store;

const TABLE: &str = "CREATE TABLE IF NOT EXISTS given (row INTEGER NOT NULL, entry TEXT NOT NULL)";

/// A provider with a list of the phone.
pub(super) trait List {
    type Entry: Serialize;

    /// If new rows come before old ones go, so that something that both belong to stays the same.
    const ADDS_FIRST: bool = false;

    fn store(&self) -> &Store;

    /// What the phone has now, in the order in which a phone would have got it.
    fn entries(&self) -> Vec<Self::Entry>;

    /// Makes the row of an entry and gives its number.
    fn add(&self, env: &Env, entry: &Self::Entry) -> Result<i64, Thrown>;

    /// Deletes a row of an entry. It can be gone already.
    fn remove(&self, env: &Env, row: i64) -> Result<(), Thrown>;

    /// Runs changes as one, and tells nobody.
    fn at_once(&self, env: &Env, work: &dyn Fn() -> Result<(), Thrown>) -> Result<(), Thrown> {
        self.store().change(env, work, |_| Ok(()))
    }
}

/// An entry that has a row.
#[derive(Clone, Debug, PartialEq)]
struct Known {
    /// The number in the table of entries.
    id: i64,
    row: i64,
    entry: String,
}

/// What leads the rows to a list.
#[derive(Debug, PartialEq)]
struct Steps<E> {
    gone: Vec<Known>,
    new: Vec<(String, E)>,
}

impl<E> Steps<E> {
    /// An entry can be in a list twice, and then it has two rows.
    fn between(known: Vec<Known>, list: Vec<(String, E)>) -> Self {
        let mut rest: HashMap<String, Vec<Known>> = HashMap::new();
        known.into_iter().rev().for_each(|one| rest.entry(one.entry.clone()).or_default().push(one));
        let new = list.into_iter().filter(|(text, _)| rest.get_mut(text).and_then(Vec::pop).is_none());
        let new = new.collect();
        let mut gone: Vec<Known> = rest.into_values().flatten().collect();
        gone.sort_unstable_by_key(|one| one.id);
        Self { gone, new }
    }
}

fn steps<L: List>(env: &Env, list: &L) -> Result<Steps<L::Entry>, Thrown> {
    let store = list.store();
    let has_table = "SELECT 1 FROM sqlite_master WHERE name = 'given'";
    let rows = match store.first(env, has_table, &[])? {
        Some(_) => store.sql(env, "SELECT rowid, row, entry FROM given ORDER BY rowid", &[])?,
        None => Vec::new(),
    };
    let known = rows.iter().map(|row| Known {
        id: row[0].to_int(),
        row: row[1].to_int(),
        entry: row[2].to_text().text().into_owned(),
    });
    let text = |entry: L::Entry| match serde_json::to_string(&entry) {
        Ok(text) => Ok((text, entry)),
        Err(error) => Err(env.throw_argument(&format!("an entry of the phone cannot be written: {error}"))),
    };
    let entries = list.entries().into_iter().map(text).collect::<Result<_, _>>()?;
    Ok(Steps::between(known.collect(), entries))
}

/// Brings the rows to what the phone has now.
pub(super) fn follow<L: List>(env: &Env, list: &L) -> Result<(), Thrown> {
    let Steps { gone, new } = steps(env, list)?;
    if gone.is_empty() && new.is_empty() {
        return Ok(());
    }
    list.at_once(env, &|| {
        let store = list.store();
        store.sql(env, TABLE, &[])?;
        // Only from here on nobody else changes the file.
        let Steps { gone, new } = steps(env, list)?;
        let add = || {
            new.iter().try_for_each(|(text, entry)| {
                let values = [Value::Int(list.add(env, entry)?), Value::from(text.as_str())];
                store.sql(env, "INSERT INTO given (row, entry) VALUES (?, ?)", &values).map(drop)
            })
        };
        if L::ADDS_FIRST {
            add()?;
        }
        for one in gone {
            list.remove(env, one.row)?;
            store.sql(env, "DELETE FROM given WHERE rowid = ?", &[Value::Int(one.id)])?;
        }
        if L::ADDS_FIRST { Ok(()) } else { add() }
    })
}

/// Milliseconds since 1970, as tables have them.
pub(super) fn time(at: u64) -> i64 {
    i64::try_from(at).unwrap_or(i64::MAX)
}

/// A number as a network knows it, without the signs that only make it easier to read. The name of a sender stays as it is.
pub(super) fn dialed(number: &str) -> String {
    let is_for_readers = |c: char| matches!(c, ' ' | '-' | '.' | '/' | '(' | ')');
    if number.chars().all(|c| c.is_ascii_digit() || matches!(c, '+' | '*' | '#') || is_for_readers(c)) {
        number.chars().filter(|c| !is_for_readers(*c)).collect()
    } else {
        number.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_differs_changes() {
        let known = |id, entry: &str| Known { id, row: id * 10, entry: entry.into() };
        let list = |all: &[&'static str]| all.iter().map(|e| ((*e).to_owned(), *e)).collect::<Vec<_>>();
        let steps = Steps::between(vec![known(1, "a"), known(2, "b"), known(3, "a")], list(&["c", "a", "d"]));
        assert_eq!(steps, Steps { gone: vec![known(2, "b"), known(3, "a")], new: list(&["c", "d"]) });
        let same = Steps::between(vec![known(1, "a"), known(2, "a")], list(&["a", "a"]));
        assert_eq!(same, Steps { gone: vec![], new: vec![] });
        assert_eq!(Steps::between(vec![known(1, "a")], list(&["a", "a"])).new, list(&["a"]));
    }

    #[test]
    fn a_network_knows_numbers_without_blanks() {
        assert_eq!(dialed("+1 (555) 555-0101"), "+15555550101");
        assert_eq!(dialed("*100#"), "*100#");
        assert_eq!(dialed("Blue Bank"), "Blue Bank");
    }
}
