//! Runs triggers.

use std::sync::Arc;

use super::Action;
use super::writer::Row;
use crate::error::{Error, OnConflict, Result};
use crate::exec::eval::Ex;
use crate::exec::frame::{Frame, IGNORE_ROW};
use crate::exec::plan::Program;
use crate::exec::{Core, Exec};
use crate::parse::ast::{TriggerEvent, TriggerTime};
use crate::schema::{Table, Trigger, same};
use crate::value::Value;

/// SQLite has the same limit.
const MAX_DEPTH: usize = 1000;

/// A compiled trigger. The first slots are the old row, then comes the new one.
pub(crate) struct TriggerProgram {
    pub when: Option<Ex>,
    pub steps: Vec<Action>,
}

/// What happens to the row of a trigger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Flow {
    Go,
    /// `RAISE(IGNORE)`
    Skip,
}

/// What a statement does to a row.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Event<'e> {
    Insert,
    Delete,
    /// The columns after `SET`.
    Update(&'e [usize]),
}

impl Event<'_> {
    fn fits(&self, table: &Table, event: &TriggerEvent) -> bool {
        match (self, event) {
            (Event::Insert, TriggerEvent::Insert) | (Event::Delete, TriggerEvent::Delete) => true,
            (Event::Update(set), TriggerEvent::Update(columns)) => {
                columns.is_empty()
                    || columns.iter().any(|c| match table.column(c) {
                        Some(column) => {
                            set.contains(&column)
                                || table.rowid_column == Some(column) && set.contains(&table.columns.len())
                        }
                        None => false,
                    })
            }
            _ => false,
        }
    }
}

impl Core {
    /// The triggers of a table for an event.
    pub fn triggers(
        &self,
        db: usize,
        table: &Table,
        event: Event<'_>,
        time: TriggerTime,
    ) -> Vec<Arc<Trigger>> {
        let mut out = Vec::new();
        for i in [crate::exec::core::TEMP, db] {
            let own = self.dbs[i].schema.triggers_of(db, &table.name);
            out.extend(own.filter(|t| t.create.time == time && event.fits(table, &t.create.event)).cloned());
            if db == crate::exec::core::TEMP {
                break;
            }
        }
        out
    }

    /// Whether any trigger must see the rows of an event.
    pub fn has_triggers(&self, db: usize, table: &Table, event: Event<'_>) -> bool {
        [TriggerTime::Before, TriggerTime::After, TriggerTime::Instead]
            .iter()
            .any(|time| !self.triggers(db, table, event, *time).is_empty())
    }
}

/// Runs the triggers of a table for one row.
pub(crate) fn fire(
    x: &mut Exec<'_>,
    (db, table): (usize, &Arc<Table>),
    event: Event<'_>,
    time: TriggerTime,
    old: Option<&Row>,
    new: Option<&Row>,
) -> Result<Flow> {
    for trigger in x.core.triggers(db, table, event, time) {
        let is_active = x.core.active_triggers.iter().any(|t| same(t, &trigger.name));
        if is_active && !x.core.settings.recursive_triggers {
            continue;
        }
        if x.depth >= MAX_DEPTH {
            return Err(Error::sql("too many levels of trigger recursion"));
        }
        let program = x.core.trigger_program(db, table, &trigger)?;
        x.core.active_triggers.push(trigger.name.clone());
        let result = run(x, &program, table.columns.len() + 1, old, new);
        x.core.active_triggers.pop();
        match result {
            Err(e) if e.code == IGNORE_ROW => return Ok(Flow::Skip),
            other => other?,
        }
    }
    Ok(Flow::Go)
}

fn run(
    x: &mut Exec<'_>,
    program: &Program<TriggerProgram>,
    width: usize,
    old: Option<&Row>,
    new: Option<&Row>,
) -> Result<()> {
    let mut frame = Frame::new(program.size);
    for (start, row) in [(0, old), (width, new)] {
        for (i, value) in row.into_iter().flatten().enumerate() {
            frame.slots[start + i] = value.clone();
        }
    }
    std::mem::swap(&mut x.frame, &mut frame);
    x.depth += 1;
    let (changes, rowid) = (x.core.changes, x.core.last_rowid);
    let params = std::mem::replace(&mut x.params, &[]);
    let result = (|| {
        if let Some(when) = &program.plan.when
            && when.test(x)? != Some(true)
        {
            return Ok(());
        }
        for step in &program.plan.steps {
            if !step.is_read_only() {
                x.core.changes = 0;
            }
            step.run(x, &mut |_, _: &mut Vec<Value>| Ok(true))?;
        }
        Ok(())
    })();
    x.params = params;
    (x.core.changes, x.core.last_rowid) = (changes, rowid);
    x.depth -= 1;
    std::mem::swap(&mut x.frame, &mut frame);
    result
}

/// The action of a statement in a trigger. That of the statement around it wins.
pub(crate) fn action_in(x: &Exec<'_>, own: Option<OnConflict>) -> Option<OnConflict> {
    x.core.outer_action.or(own)
}
