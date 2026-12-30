//! `DELETE`

use super::row::RowKey;
use super::trigger::{Event, Flow, fire};
use super::writer::{Row, Writer};
use super::{Delete, Returned, count_change, fk, found_keys, read_only};
use crate::error::Result;
use crate::exec::{Exec, Sink};
use crate::parse::ast::TriggerTime;
use crate::store::{btree, cursor};

/// Removes a row with its triggers and the keys that point to it. Gives false if a trigger keeps it.
pub(crate) fn delete_with_triggers(
    x: &mut Exec<'_>,
    writer: &Writer,
    mut old: Row,
    counts: bool,
) -> Result<bool> {
    let place = (writer.db, &writer.table);
    let before = x.core.triggers(writer.db, &writer.table, Event::Delete, TriggerTime::Before);
    if !before.is_empty() {
        if fire(x, place, Event::Delete, TriggerTime::Before, Some(&old), None)? == Flow::Skip {
            return Ok(false);
        }
        // The trigger can have changed or removed the row.
        match writer.read(x, &writer.key_of(&old))? {
            Some(row) => old = row,
            None => return Ok(false),
        }
    }
    fk::before_delete(x, writer, &mut old)?;
    writer.remove(x, &mut old)?;
    if counts {
        count_change(x);
    } else {
        x.core.total_changes += 1;
    }
    fk::after_delete(x, writer, &old)?;
    fire(x, place, Event::Delete, TriggerTime::After, Some(&old), None)?;
    Ok(true)
}

impl Delete {
    pub fn run(&self, x: &mut Exec<'_>, sink: &mut Sink<'_>) -> Result<()> {
        let table = &self.table;
        x.core.begin_write(self.db)?;
        let mut returned = Returned::default();
        if table.is_view() {
            return self.instead(x, sink);
        }
        if table.is_virtual() {
            let module = x.core.virtual_module(table)?;
            for (key, _) in found_keys(x, &self.find, None)? {
                let RowKey::Rowid(rowid) = key else { continue };
                module.change(x, self.db, Some(rowid), None, None)?;
                count_change(x);
            }
            return Ok(());
        }
        let writer = x.core.writer(self.db, table)?;
        writer.check_writable(x)?;
        let is_plain = self.returning.is_none()
            && !x.core.has_triggers(self.db, table, Event::Delete)
            && !fk::is_used(x, &writer);
        if self.is_all && is_plain {
            let pager = &mut x.core.dbs[self.db].pager;
            let root = writer.primary.as_ref().map_or(table.root, |p| p.index.root);
            let count = cursor::count(pager, root)?;
            btree::clear(pager, root)?;
            for index in &writer.indexes {
                btree::clear(pager, index.index.root)?;
            }
            x.core.changes += count;
            x.core.total_changes += count;
            return Ok(());
        }
        for (key, _) in found_keys(x, &self.find, Some(&writer))? {
            x.tick()?;
            let Some(old) = writer.read(x, &key)? else { continue };
            let copy = self.returning.as_ref().map(|_| old.clone());
            if delete_with_triggers(x, &writer, old, true)?
                && let Some(row) = copy
            {
                returned.add(x, self.returning.as_ref(), &row)?;
            }
        }
        returned.give(x, sink)
    }

    /// `DELETE` on a view, whose triggers do the work.
    fn instead(&self, x: &mut Exec<'_>, sink: &mut Sink<'_>) -> Result<()> {
        let table = &self.table;
        if x.core.triggers(self.db, table, Event::Delete, TriggerTime::Instead).is_empty() {
            return Err(read_only(table));
        }
        let mut rows = Vec::new();
        self.find.run(x, &mut |_, row| {
            rows.push(std::mem::take(row));
            Ok(true)
        })?;
        let mut returned = Returned::default();
        for mut row in rows {
            row.push(crate::value::Value::Null);
            fire(x, (self.db, table), Event::Delete, TriggerTime::Instead, Some(&row), None)?;
            count_change(x);
            returned.add(x, self.returning.as_ref(), &row)?;
        }
        returned.give(x, sink)
    }
}
