//! Statements that change rows.

pub(crate) mod delete;
pub(crate) mod fk;
pub(crate) mod insert;
pub(crate) mod row;
pub(crate) mod trigger;
pub(crate) mod update;
pub(crate) mod writer;

use std::ops::Range;
use std::sync::Arc;

use crate::error::{Error, OnConflict, Result};
use crate::exec::eval::Ex;
use crate::exec::plan::{OutColumn, Query};
use crate::exec::{Exec, Sink};
use crate::schema::Table;
use crate::value::Value;
use row::RowKey;
use writer::{Row, Writer};

/// A statement that reads or changes rows.
pub(crate) enum Action {
    Query(Query),
    Insert(Box<Insert>),
    Update(Box<Update>),
    Delete(Box<Delete>),
}

/// `RETURNING`
pub(crate) struct Returning {
    pub columns: Vec<OutColumn>,
    pub outputs: Vec<Ex>,
    /// Where the expressions find the row.
    pub slots: Range<usize>,
}

/// Where the value of a column comes from.
pub(crate) enum ColumnSource {
    /// A column of the source.
    Source(usize),
    Default(Ex),
    /// It is computed.
    Generated,
}

pub(crate) struct Insert {
    pub db: usize,
    pub table: Arc<Table>,
    /// None is `DEFAULT VALUES`.
    pub source: Option<Query>,
    pub columns: Vec<ColumnSource>,
    /// The column of the source that has the row number.
    pub rowid: Option<usize>,
    pub action: Option<OnConflict>,
    pub upserts: Vec<Upsert>,
    pub returning: Option<Returning>,
}

pub(crate) struct Upsert {
    /// The index of the target, an empty name for the row number, or None for any.
    pub index: Option<String>,
    /// None is `DO NOTHING`.
    pub update: Option<UpsertUpdate>,
}

pub(crate) struct UpsertUpdate {
    pub set: Vec<(usize, Ex)>,
    pub filter: Option<Ex>,
    /// Where the expressions find the row that is there, and the one that did not fit.
    pub row: Range<usize>,
    pub excluded: Range<usize>,
}

pub(crate) struct Update {
    pub db: usize,
    pub table: Arc<Table>,
    pub action: Option<OnConflict>,
    /// Gives the key of each row, and with `has_values` also the new values.
    pub find: Query,
    /// The columns, the last number for the row number, and their values.
    pub set: Vec<(usize, Ex)>,
    pub has_values: bool,
    pub slots: Range<usize>,
    pub returning: Option<Returning>,
}

pub(crate) struct Delete {
    pub db: usize,
    pub table: Arc<Table>,
    pub find: Query,
    /// There is no condition.
    pub is_all: bool,
    pub returning: Option<Returning>,
}

impl Returning {
    fn row(&self, x: &mut Exec<'_>, row: &Row) -> Result<Vec<Value>> {
        for (slot, value) in self.slots.clone().zip(row) {
            x.frame.slots[slot] = value.clone();
        }
        self.outputs.iter().map(|o| o.eval(x)).collect()
    }
}

/// Collects the rows of `RETURNING` until all changes are done.
#[derive(Default)]
struct Returned(Vec<Vec<Value>>);

impl Returned {
    fn add(&mut self, x: &mut Exec<'_>, returning: Option<&Returning>, row: &Row) -> Result<()> {
        if let Some(returning) = returning {
            self.0.push(returning.row(x, row)?);
        }
        Ok(())
    }

    fn give(self, x: &mut Exec<'_>, sink: &mut Sink<'_>) -> Result<()> {
        for mut row in self.0 {
            if !sink(x, &mut row)? {
                break;
            }
        }
        Ok(())
    }
}

impl Action {
    /// The columns of the result.
    pub fn columns(&self) -> &[OutColumn] {
        let returning = match self {
            Action::Query(query) => return &query.columns,
            Action::Insert(insert) => &insert.returning,
            Action::Update(update) => &update.returning,
            Action::Delete(delete) => &delete.returning,
        };
        returning.as_ref().map_or(&[], |r| &r.columns)
    }

    /// The database that it changes.
    pub fn target(&self) -> Option<usize> {
        match self {
            Action::Query(_) => None,
            Action::Insert(insert) => Some(insert.db),
            Action::Update(update) => Some(update.db),
            Action::Delete(delete) => Some(delete.db),
        }
    }

    /// `OR REPLACE` and the like.
    pub fn on_conflict(&self) -> Option<OnConflict> {
        match self {
            Action::Insert(insert) => insert.action,
            Action::Update(update) => update.action,
            Action::Query(_) | Action::Delete(_) => None,
        }
    }

    pub fn is_read_only(&self) -> bool {
        matches!(self, Action::Query(_))
    }

    pub fn run(&self, x: &mut Exec<'_>, sink: &mut Sink<'_>) -> Result<()> {
        match self {
            Action::Query(query) => query.run(x, sink),
            Action::Insert(insert) => insert.run(x, sink),
            Action::Update(update) => update.run(x, sink),
            Action::Delete(delete) => delete.run(x, sink),
        }
    }
}

/// Notes that a statement has changed a row.
fn count_change(x: &mut Exec<'_>) {
    x.core.changes += 1;
    x.core.total_changes += 1;
}

/// The keys of the rows that a query finds, with the values after them.
fn found_keys(x: &mut Exec<'_>, find: &Query, writer: Option<&Writer>) -> Result<Vec<(RowKey, Vec<Value>)>> {
    let width = writer.and_then(|w| w.primary.as_ref()).map(|p| p.index.terms.len());
    let mut keys = Vec::new();
    find.run(x, &mut |_, row| {
        let mut key = std::mem::take(row);
        let rest = key.split_off(width.unwrap_or(1).min(key.len()));
        keys.push((if width.is_some() { RowKey::Key(key) } else { RowKey::Rowid(key[0].to_int()) }, rest));
        Ok(true)
    })?;
    Ok(keys)
}

fn read_only(table: &Table) -> Error {
    let kind = if table.is_view() {
        "cannot modify {} because it is a view"
    } else {
        "table {} may not be modified"
    };
    Error::sql(kind.replace("{}", &table.name))
}
