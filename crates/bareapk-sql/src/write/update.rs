//! `UPDATE`

use std::sync::Arc;

use super::row::Verdict;
use super::trigger::{Event, Flow, action_in, fire};
use super::writer::{Row, Writer};
use super::{Returned, Update, count_change, fk, found_keys, read_only};
use crate::error::{Error, OnConflict, Result, code};
use crate::exec::{Exec, Sink};
use crate::parse::ast::TriggerTime;
use crate::value::{Affinity, Value};
use crate::virt::NewRow;

/// Gives a row new values, with constraints, triggers and foreign keys. Gives the row as it is then, or None if it was
/// left out.
pub(crate) fn change_row(
    x: &mut Exec<'_>,
    writer: &Arc<Writer>,
    mut old: Row,
    mut new: Row,
    set: &[usize],
    action: Option<OnConflict>,
) -> Result<Option<Row>> {
    let table = &writer.table;
    let place = (writer.db, table);
    let last = new.len() - 1;
    writer.apply_types(&mut new)?;
    if table.has_rowid() {
        if new[last].is_null() || !matches!(new[last].clone().apply(Affinity::Integer), Value::Int(_)) {
            return Err(Error::new(code::MISMATCH, "datatype mismatch"));
        }
        new[last] = std::mem::take(&mut new[last]).apply(Affinity::Integer);
        if let Some(column) = table.rowid_column {
            new[column] = new[last].clone();
        }
    }
    writer.generate(x, &mut new)?;
    writer.compute(x, &mut new)?;
    if !x.core.triggers(writer.db, table, Event::Update(set), TriggerTime::Before).is_empty() {
        if fire(x, place, Event::Update(set), TriggerTime::Before, Some(&old), Some(&new))? == Flow::Skip {
            return Ok(None);
        }
        // Columns that the statement does not set keep what the trigger wrote.
        let Some(now) = writer.read(x, &writer.key_of(&old))? else { return Ok(None) };
        for i in 0..last {
            if !set.contains(&i) && table.columns[i].generated.is_none() {
                new[i] = now[i].clone();
            }
        }
        old = now;
        writer.generate(x, &mut new)?;
        writer.compute(x, &mut new)?;
    }
    let changed: Vec<bool> =
        (0..last).map(|i| set.contains(&i) || table.columns[i].generated.is_some()).collect();
    if matches!(writer.check_row(x, &mut new, action, Some(&changed))?, Verdict::Skip) {
        return Ok(None);
    }
    let key = writer.key_of(&old);
    if matches!(writer.check_unique(x, &mut new, Some(&key), action, &[])?, Verdict::Skip) {
        return Ok(None);
    }
    fk::before_update(x, writer, &old, &new)?;
    writer.change(x, &mut old, &mut new)?;
    fk::after_update(x, writer, &old, &new)?;
    fire(x, place, Event::Update(set), TriggerTime::After, Some(&old), Some(&new))?;
    Ok(Some(new))
}

impl Update {
    pub fn run(&self, x: &mut Exec<'_>, sink: &mut Sink<'_>) -> Result<()> {
        let table = &self.table;
        x.core.begin_write(self.db)?;
        if table.is_view() {
            return self.instead(x, sink);
        }
        let set: Vec<usize> = self.set.iter().map(|(c, _)| *c).collect();
        let action = action_in(x, self.action);
        let mut returned = Returned::default();
        if table.is_virtual() {
            return self.run_virtual(x);
        }
        let writer = x.core.writer(self.db, table)?;
        writer.check_writable(x)?;
        for (key, values) in found_keys(x, &self.find, Some(&writer))? {
            x.tick()?;
            let Some(old) = writer.read(x, &key)? else { continue };
            let new = self.new_values(x, &old, values)?;
            if let Some(row) = change_row(x, &writer, old, new, &set, action)? {
                count_change(x);
                returned.add(x, self.returning.as_ref(), &row)?;
            }
        }
        returned.give(x, sink)
    }

    fn new_values(&self, x: &mut Exec<'_>, old: &Row, values: Vec<Value>) -> Result<Row> {
        let mut new = old.clone();
        let last = new.len() - 1;
        let values = if self.has_values {
            values
        } else {
            for (slot, value) in self.slots.clone().zip(old) {
                x.frame.slots[slot] = value.clone();
            }
            self.set.iter().map(|(_, ex)| ex.eval(x)).collect::<Result<_>>()?
        };
        for ((column, _), value) in self.set.iter().zip(values) {
            if self.table.rowid_column == Some(*column) {
                new[last] = value.clone();
            }
            new[*column] = value;
        }
        Ok(new)
    }

    fn run_virtual(&self, x: &mut Exec<'_>) -> Result<()> {
        let module = x.core.virtual_module(&self.table)?;
        let mut rows = Vec::new();
        self.find.run(x, &mut |_, row| {
            rows.push(std::mem::take(row));
            Ok(true)
        })?;
        for mut row in rows {
            // The row number is first, then all columns, then the new values.
            let rowid = row[0].to_int();
            let values = row.split_off(self.table.columns.len() + 1);
            let mut old: Row = row.split_off(1);
            old.push(Value::Int(rowid));
            let mut new = self.new_values(x, &old, values)?;
            let new_rowid = new.pop().map_or(rowid, |v| v.to_int());
            module.change(
                x,
                self.db,
                Some(rowid),
                Some(NewRow { rowid: Some(new_rowid), values: new }),
                self.action,
            )?;
            count_change(x);
        }
        Ok(())
    }

    /// `UPDATE` of a view, whose triggers do the work.
    fn instead(&self, x: &mut Exec<'_>, sink: &mut Sink<'_>) -> Result<()> {
        let table = &self.table;
        let set: Vec<usize> = self.set.iter().map(|(c, _)| *c).collect();
        if x.core.triggers(self.db, table, Event::Update(&set), TriggerTime::Instead).is_empty() {
            return Err(read_only(table));
        }
        let mut rows = Vec::new();
        self.find.run(x, &mut |_, row| {
            rows.push(std::mem::take(row));
            Ok(true)
        })?;
        let mut returned = Returned::default();
        for mut old in rows {
            let values = old.split_off(table.columns.len());
            old.push(Value::Null);
            let new = self.new_values(x, &old, values)?;
            fire(x, (self.db, table), Event::Update(&set), TriggerTime::Instead, Some(&old), Some(&new))?;
            count_change(x);
            returned.add(x, self.returning.as_ref(), &new)?;
        }
        returned.give(x, sink)
    }
}
