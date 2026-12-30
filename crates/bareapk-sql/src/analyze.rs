//! `ANALYZE` counts rows, so that better plans are chosen.

use std::sync::Arc;

use crate::error::{Error, Result};
use crate::exec::frame::Frame;
use crate::exec::{Core, Exec};
use crate::parse::token::quote_name;
use crate::schema::{Table, TableKind, same};
use crate::store::cursor::{Cursor, count};
use crate::store::record::decode;
use crate::value::Value;

/// Counts the rows of tables and writes the results to `sqlite_stat1`.
pub(crate) fn analyze(core: &mut Core, schema: Option<&str>, name: Option<&str>) -> Result<()> {
    // One name can be a database, a table or an index.
    let as_db =
        name.filter(|_| schema.is_none()).and_then(|n| core.dbs.iter().position(|d| same(&d.name, n)));
    let name = name.filter(|_| as_db.is_none());
    let mut found = name.is_none();
    for db in 0..core.dbs.len() {
        let is_wanted =
            schema.is_none_or(|s| same(&core.dbs[db].name, s)) && as_db.is_none_or(|own| own == db);
        if !is_wanted
            || db == crate::exec::core::TEMP && as_db != Some(db) && schema.is_none() && name.is_none()
        {
            continue;
        }
        let tables: Vec<Arc<Table>> = crate::connection::plain_tables(&core.dbs[db])
            .into_iter()
            .filter(|t| !t.name.to_ascii_lowercase().starts_with("sqlite_"))
            .filter(|t| name.is_none_or(|n| same(&t.name, n) || t.indexes.iter().any(|i| same(&i.name, n))))
            .collect();
        if tables.is_empty() && name.is_some() {
            continue;
        }
        found = true;
        core.begin_write(db)?;
        let place = quote_name(&core.dbs[db].name);
        if core.dbs[db].schema.table("sqlite_stat1").is_none() {
            core.internal(&format!("CREATE TABLE {place}.sqlite_stat1(tbl,idx,stat)"), &[])?;
        }
        for table in tables {
            core.internal(
                &format!("DELETE FROM {place}.sqlite_stat1 WHERE tbl = ?"),
                &[table.name.as_str().into()],
            )?;
            for (index, stat) in stats_of(core, db, &table)? {
                let row = [table.name.as_str().into(), index.into(), stat.into()];
                core.internal(&format!("INSERT INTO {place}.sqlite_stat1 VALUES (?, ?, ?)"), &row)?;
            }
        }
        core.load(db)?;
    }
    if !found {
        let name = name.unwrap_or_default();
        return Err(Error::sql(format!("no such table: {name}")));
    }
    Ok(())
}

/// The lines for a table: the name of an index and its counts.
fn stats_of(core: &mut Core, db: usize, table: &Arc<Table>) -> Result<Vec<(Option<String>, String)>> {
    let writer = core.writer(db, table)?;
    let mut out = Vec::new();
    let mut x = Exec::new(core, &[], Frame::default());
    for index in writer.primary.iter().chain(&writer.indexes) {
        let terms = index.index.terms.len();
        let mut changes = vec![0u64; terms];
        let (mut rows, mut last): (u64, Option<Vec<Value>>) = (0, None);
        let mut cursor = Cursor::new(index.index.root);
        let mut valid = cursor.first(&mut x.core.dbs[db].pager)?;
        while valid {
            x.tick()?;
            let own = &mut x.core.dbs[db];
            let mut entry = decode(cursor.payload(&mut own.pager, terms)?, own.encoding)?;
            entry.truncate(terms);
            rows += 1;
            let equal = last.as_ref().map_or(0, |last| {
                let same = |((a, b), p): ((&Value, &Value), &crate::store::record::KeyPart)| {
                    a.compare(b, &p.collation).is_eq()
                };
                last.iter().zip(&entry).zip(&index.order.parts).take_while(|z| same(*z)).count()
            });
            changes[equal..].iter_mut().for_each(|c| *c += 1);
            last = Some(entry);
            valid = cursor.next(&mut own.pager)?;
        }
        if rows > 0 {
            let counts: Vec<String> =
                changes.iter().map(|c| rows.div_ceil((*c).max(1)).to_string()).collect();
            let name = if table.without_rowid && index.index.origin == crate::schema::Origin::PrimaryKey {
                table.name.clone()
            } else {
                index.index.name.clone()
            };
            out.push((Some(name), format!("{rows} {}", counts.join(" "))));
        }
    }
    if writer.primary.is_none() && writer.indexes.is_empty() {
        let rows = count(&mut x.core.dbs[db].pager, table.root)?;
        if rows > 0 {
            out.push((None, rows.to_string()));
        }
    }
    Ok(out)
}

/// Puts the counts of `sqlite_stat1` into the schema.
pub(crate) fn load_stats(core: &mut Core, db: usize) -> Result<()> {
    let own = &mut core.dbs[db];
    let Some(root) = own.schema.table("sqlite_stat1").map(|t| t.root) else { return Ok(()) };
    let mut cursor = Cursor::new(root);
    let mut rows = Vec::new();
    let mut valid = cursor.first(&mut own.pager)?;
    while valid {
        rows.push(decode(cursor.payload(&mut own.pager, 3)?, own.encoding)?);
        valid = cursor.next(&mut own.pager)?;
    }
    let schema = Arc::make_mut(&mut own.schema);
    for row in rows {
        let [table, index, stat] = &row[..] else { continue };
        let Some(old) = schema.table(&table.to_text().text()).filter(|t| matches!(t.kind, TableKind::Table))
        else {
            continue;
        };
        let stat = stat.to_text().text().into_owned();
        let counts: Vec<f64> = stat.split(' ').map_while(|n| n.parse().ok()).collect();
        let Some((rows, each)) = counts.split_first() else { continue };
        let mut table = old.copy();
        table.row_count = Some(rows.max(1.0));
        let name = index.to_text().text().into_owned();
        let name =
            if same(&name, &table.name) { table.primary().map_or(name, |p| p.name.clone()) } else { name };
        if let Some(own) = table.indexes.iter_mut().find(|i| same(&i.name, &name)) {
            let mut index = own.copy();
            index.stats = Some(each.to_vec());
            *own = Arc::new(index);
        }
        schema.put_table(table);
    }
    Ok(())
}
