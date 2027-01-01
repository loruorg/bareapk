//! Pragmas that look for faults in the files.

use std::sync::Arc;

use super::Rows;
use crate::connection::plain_tables;
use crate::error::Result;
use crate::exec::frame::Frame;
use crate::exec::{Core, Exec};
use crate::schema::{Table, same};
use crate::store::check::Check;
use crate::store::pager::Pager;
use crate::value::Value;

/// `PRAGMA integrity_check` and `quick_check`.
pub(super) fn integrity(
    core: &mut Core,
    schema: Option<&str>,
    value: Option<&str>,
    quick: bool,
) -> Result<Rows> {
    let most = value.and_then(|v| v.parse::<usize>().ok()).filter(|n| *n > 0).unwrap_or(100);
    let only = value.filter(|v| v.parse::<i64>().is_err());
    let place = schema.map(|s| core.db(s)).transpose()?;
    let mut problems = Vec::new();
    for db in 0..core.dbs.len() {
        if place.is_some_and(|p| p != db) || core.dbs[db].pager.count() == 0 {
            continue;
        }
        let mut tables = plain_tables(&core.dbs[db]);
        tables.retain(|t| only.is_none_or(|o| same(o, &t.name)));
        pages(&mut core.dbs[db].pager, &tables, only.is_none(), most, &mut problems)?;
        for table in tables.iter().filter(|t| !t.is_system()) {
            rows(core, db, table, quick, &mut problems)?;
        }
    }
    problems.truncate(most);
    if problems.is_empty() {
        problems.push("ok".to_owned());
    }
    Ok(problems.into_iter().map(|p| vec![p.into()]).collect())
}

fn pages(
    pager: &mut Pager,
    tables: &[Arc<Table>],
    all: bool,
    most: usize,
    out: &mut Vec<String>,
) -> Result<()> {
    let mut check = Check::new(pager, most);
    if all {
        check.free_list()?;
    }
    for table in tables {
        let mut roots = vec![table.root];
        roots.extend(table.indexes.iter().map(|i| i.root).filter(|r| *r != table.root));
        for root in roots {
            check.tree(root)?;
        }
    }
    if all {
        check.unused()?;
    }
    out.append(&mut check.problems);
    Ok(())
}

/// Checks the constraints of the rows, and that each index has an entry for each row.
fn rows(core: &mut Core, db: usize, table: &Arc<Table>, quick: bool, out: &mut Vec<String>) -> Result<()> {
    let writer = core.writer(db, table)?;
    let mut x = Exec::new(core, &[], Frame::default());
    let mut counts = vec![0_i64; writer.indexes.len()];
    let mut number = 0;
    writer.each_row(&mut x, &mut |x, row| {
        number += 1;
        for (value, column) in row.iter().zip(&table.columns) {
            if value.is_null() && column.not_null.is_some() && column.generated.is_none() {
                out.push(format!("NULL value in {}.{}", table.name, column.name));
            }
        }
        let mut copy = row.clone();
        if let Err(e) = writer.check_row(x, &mut copy, None, None)
            && e.code == crate::code::CONSTRAINT_CHECK
        {
            out.push(format!("CHECK constraint failed in {}", table.name));
        }
        if quick {
            return Ok(true);
        }
        for (index, count) in writer.indexes.iter().zip(&mut counts) {
            let Some(entry) = writer.entry(x, index, row)? else { continue };
            *count += 1;
            let pager = &mut x.core.dbs[db].pager;
            let mut cursor = crate::store::cursor::Cursor::new(index.index.root);
            let found = cursor.seek_key(pager, &entry, &index.order, false)?
                && cursor.compare(pager, &entry, &index.order)?.is_eq();
            if !found {
                out.push(format!("row {number} missing from index {}", index.index.name));
            }
        }
        Ok(true)
    })?;
    if !quick {
        for (index, count) in writer.indexes.iter().zip(counts) {
            if crate::store::cursor::count(&mut x.core.dbs[db].pager, index.index.root)? != count {
                out.push(format!("wrong # of entries in index {}", index.index.name));
            }
        }
    }
    Ok(())
}

/// `PRAGMA foreign_key_check`
pub(super) fn foreign_keys(core: &mut Core, schema: Option<&str>, name: Option<&str>) -> Result<Rows> {
    let mut out = Vec::new();
    for db in 0..core.dbs.len() {
        if schema.is_some_and(|s| !same(s, &core.dbs[db].name)) {
            continue;
        }
        let mut tables = plain_tables(&core.dbs[db]);
        tables.retain(|t| name.is_none_or(|n| same(n, &t.name)) && !t.foreign_keys.is_empty());
        for table in tables {
            crate::write::fk::orphans(core, db, &table, &mut |rowid, parent, id| {
                out.push(vec![table.name.as_str().into(), rowid, parent.into(), Value::Int(id)]);
            })?;
        }
    }
    Ok(out)
}
