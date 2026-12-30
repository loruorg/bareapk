//! `INSERT`

use std::sync::Arc;

use super::row::{RowKey, Verdict};
use super::trigger::{Event, Flow, action_in, fire};
use super::update::change_row;
use super::writer::{Row, Writer};
use super::{ColumnSource, Insert, Returned, UpsertUpdate, count_change, fk, read_only};
use crate::error::{Error, OnConflict, Result, code};
use crate::exec::{Exec, Sink};
use crate::parse::ast::TriggerTime;
use crate::store::btree;
use crate::store::cursor::Cursor;
use crate::store::record::{decode, encode};
use crate::value::{Affinity, Value};
use crate::virt::NewRow;

impl Insert {
    pub fn run(&self, x: &mut Exec<'_>, sink: &mut Sink<'_>) -> Result<()> {
        let table = &self.table;
        x.core.begin_write(self.db)?;
        let mut rows = Vec::new();
        match &self.source {
            // The rows are read first, because the source can be the table itself.
            Some(source) => source.run(x, &mut |_, row| {
                rows.push(std::mem::take(row));
                Ok(true)
            })?,
            None => rows.push(Vec::new()),
        }
        let mut returned = Returned::default();
        if table.is_view() {
            let instead = x.core.triggers(self.db, table, Event::Insert, TriggerTime::Instead);
            if instead.is_empty() {
                return Err(read_only(table));
            }
            for source in rows {
                let (row, _) = self.row(x, source)?;
                fire(x, (self.db, table), Event::Insert, TriggerTime::Instead, None, Some(&row))?;
                count_change(x);
                returned.add(x, self.returning.as_ref(), &row)?;
            }
            return returned.give(x, sink);
        }
        if table.is_virtual() {
            let module = x.core.virtual_module(table)?;
            for source in rows {
                let (mut values, _) = self.row(x, source)?;
                let rowid = match values.pop().unwrap_or_default().apply(Affinity::Integer) {
                    Value::Int(rowid) => Some(rowid),
                    _ => None,
                };
                x.core.last_rowid =
                    module.change(x, self.db, None, Some(NewRow { rowid, values }), self.action)?;
                count_change(x);
            }
            return Ok(());
        }
        let writer = x.core.writer(self.db, table)?;
        writer.check_writable(x)?;
        let action = action_in(x, self.action);
        let upserts: Vec<Option<String>> = self.upserts.iter().map(|u| u.index.clone()).collect();
        for source in rows {
            x.tick()?;
            let (row, has_rowid) = self.row(x, source)?;
            if let Some(row) = self.one(x, &writer, row, has_rowid, action, &upserts)? {
                count_change(x);
                returned.add(x, self.returning.as_ref(), &row)?;
            }
        }
        returned.give(x, sink)
    }

    /// The values for all columns, and whether the row number is given.
    fn row(&self, x: &mut Exec<'_>, mut source: Vec<Value>) -> Result<(Row, bool)> {
        let table = &self.table;
        let mut row = Vec::with_capacity(table.columns.len() + 1);
        for column in &self.columns {
            row.push(match column {
                ColumnSource::Source(i) => std::mem::take(&mut source[*i]),
                ColumnSource::Default(ex) => ex.eval(x)?,
                ColumnSource::Generated => Value::Null,
            });
        }
        let rowid = match (self.rowid, table.rowid_column) {
            (Some(i), _) => std::mem::take(&mut source[i]),
            (None, Some(column)) => row[column].clone(),
            _ => Value::Null,
        };
        let has_rowid = !rowid.is_null();
        row.push(rowid);
        Ok((row, has_rowid))
    }

    fn one(
        &self,
        x: &mut Exec<'_>,
        writer: &Arc<Writer>,
        mut row: Row,
        has_rowid: bool,
        action: Option<OnConflict>,
        upserts: &[Option<String>],
    ) -> Result<Option<Row>> {
        let table = &self.table;
        let place = (self.db, table);
        let last = row.len() - 1;
        if !x.core.triggers(self.db, table, Event::Insert, TriggerTime::Before).is_empty() {
            let mut new = row.clone();
            writer.apply_types(&mut new)?;
            new[last] = if has_rowid { new[last].clone().apply(Affinity::Integer) } else { Value::Int(-1) };
            if let Some(column) = table.rowid_column {
                new[column] = new[last].clone();
            }
            writer.generate(x, &mut new)?;
            writer.compute(x, &mut new)?;
            if fire(x, place, Event::Insert, TriggerTime::Before, None, Some(&new))? == Flow::Skip {
                return Ok(None);
            }
        }
        writer.apply_types(&mut row)?;
        let mut sequence = None;
        if table.has_rowid() {
            if has_rowid {
                row[last] = std::mem::take(&mut row[last]).apply(Affinity::Integer);
                if !matches!(row[last], Value::Int(_)) {
                    return Err(Error::new(code::MISMATCH, "datatype mismatch"));
                }
                if table.autoincrement {
                    let known = read_sequence(x, writer)?;
                    if row[last].to_int() > known.1 {
                        sequence = Some(known.0);
                    }
                }
            } else {
                let (rowid, number) = new_rowid(x, writer)?;
                row[last] = Value::Int(rowid);
                sequence = number;
            }
            if let Some(column) = table.rowid_column {
                row[column] = row[last].clone();
            }
        }
        writer.generate(x, &mut row)?;
        writer.compute(x, &mut row)?;
        if matches!(writer.check_row(x, &mut row, action, None)?, Verdict::Skip) {
            return Ok(None);
        }
        match writer.check_unique(x, &mut row, None, action, upserts)? {
            Verdict::Good => {}
            Verdict::Skip => return Ok(None),
            Verdict::Conflict(key, i) => {
                let Some(update) = &self.upserts[i].update else { return Ok(None) };
                return self.upsert(x, writer, update, &key, &row);
            }
        }
        writer.add(x, &mut row)?;
        if let Some(number) = sequence {
            write_sequence(x, writer, number, row[last].to_int())?;
        }
        if table.has_rowid() {
            x.core.last_rowid = row[last].to_int();
        }
        fk::after_insert(x, writer, &row)?;
        fire(x, place, Event::Insert, TriggerTime::After, None, Some(&row))?;
        Ok(Some(row))
    }

    fn upsert(
        &self,
        x: &mut Exec<'_>,
        writer: &Arc<Writer>,
        update: &UpsertUpdate,
        key: &RowKey,
        excluded: &Row,
    ) -> Result<Option<Row>> {
        let Some(old) = writer.read(x, key)? else { return Ok(None) };
        for (slots, row) in [(&update.row, &old), (&update.excluded, excluded)] {
            for (slot, value) in slots.clone().zip(row) {
                x.frame.slots[slot] = value.clone();
            }
        }
        if let Some(filter) = &update.filter
            && filter.test(x)? != Some(true)
        {
            return Ok(None);
        }
        let mut new = old.clone();
        let last = new.len() - 1;
        for (column, ex) in &update.set {
            let value = ex.eval(x)?;
            if self.table.rowid_column == Some(*column) {
                new[last] = value.clone();
            }
            new[*column] = value;
        }
        let set: Vec<usize> = update.set.iter().map(|(c, _)| *c).collect();
        change_row(x, writer, old, new, &set, None)
    }
}

/// Chooses the number of a new row. For `AUTOINCREMENT` gives also the row of the sequence table.
fn new_rowid(x: &mut Exec<'_>, writer: &Writer) -> Result<(i64, Option<Option<i64>>)> {
    let mut cursor = Cursor::new(writer.table.root);
    let pager = &mut x.core.dbs[writer.db].pager;
    let highest = if cursor.last(pager)? { cursor.rowid() } else { 0 };
    if writer.table.autoincrement {
        let (number, known) = read_sequence(x, writer)?;
        let next = highest
            .max(known)
            .checked_add(1)
            .ok_or_else(|| Error::new(code::FULL, "database or disk is full"))?;
        return Ok((next, Some(number)));
    }
    if highest < i64::MAX {
        return Ok((highest + 1, None));
    }
    // The highest number is taken, so any free one will do.
    for _ in 0..100 {
        let rowid = (crate::vfs::random() >> 2) as i64;
        if rowid > 0 && !cursor.seek_row(&mut x.core.dbs[writer.db].pager, rowid)? {
            return Ok((rowid, None));
        }
    }
    Err(Error::new(code::FULL, "database or disk is full"))
}

/// The row of a table in `sqlite_sequence`, if there is one, and the highest number that the table had.
fn read_sequence(x: &mut Exec<'_>, writer: &Writer) -> Result<(Option<i64>, i64)> {
    let db = &mut x.core.dbs[writer.db];
    let Some(root) = db.schema.table("sqlite_sequence").map(|t| t.root) else { return Err(Error::corrupt()) };
    let mut cursor = Cursor::new(root);
    let mut valid = cursor.first(&mut db.pager)?;
    while valid {
        let row = decode(cursor.payload(&mut db.pager, 2)?, db.encoding)?;
        if row.first().is_some_and(|n| n.to_text().bytes() == writer.table.name.as_bytes()) {
            return Ok((Some(cursor.rowid()), row.get(1).map_or(0, Value::to_int)));
        }
        valid = cursor.next(&mut db.pager)?;
    }
    Ok((None, 0))
}

fn write_sequence(x: &mut Exec<'_>, writer: &Writer, number: Option<i64>, highest: i64) -> Result<()> {
    let db = &mut x.core.dbs[writer.db];
    let Some(root) = db.schema.table("sqlite_sequence").map(|t| t.root) else { return Err(Error::corrupt()) };
    let number = match number {
        Some(number) => number,
        None => {
            let mut cursor = Cursor::new(root);
            if cursor.last(&mut db.pager)? { cursor.rowid() + 1 } else { 1 }
        }
    };
    let mut record = Vec::new();
    let row = [Value::from(writer.table.name.as_str()), Value::Int(highest)];
    encode(row.iter(), db.encoding, &mut record);
    btree::insert_row(&mut db.pager, root, number, &record)
}
