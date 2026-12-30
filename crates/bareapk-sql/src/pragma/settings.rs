//! Pragmas that read or change a setting, and those that do something.

use super::Rows;
use super::lists::NAMES;
use crate::connection::{Connection, plain_tables};
use crate::error::{Error, Result};
use crate::exec::frame::Frame;
use crate::exec::{Core, Exec};
use crate::schema::{Table, same};
use crate::store::check::Check;
use crate::store::journal::JournalMode;
use crate::store::pager::{Pager, header};
use crate::store::{put_u32, u32_at};
use crate::value::Value;

/// The name of a pragma as a column, if there is such a pragma.
pub(super) fn own_name(name: &str) -> Option<&'static str> {
    NAMES.iter().find(|n| **n == name).copied()
}

fn one(value: impl Into<Value>) -> Rows {
    vec![vec![value.into()]]
}

fn truth(value: &str) -> bool {
    matches!(value.to_ascii_lowercase().as_str(), "on" | "yes" | "true")
        || value.parse::<i64>().is_ok_and(|n| n != 0)
}

fn number(value: &str) -> i64 {
    Value::from(value).to_int()
}

impl Connection {
    fn place(&self, schema: Option<&str>) -> Result<usize> {
        schema.map_or(Ok(0), |s| self.core.db(s))
    }

    /// A number in the header of the file.
    fn header_value(&mut self, db: usize, at: usize, new: Option<&str>) -> Result<Rows> {
        let Some(new) = new else {
            let value = self.reading(|c| {
                let pager = &mut c.core.dbs[db].pager;
                if pager.count() == 0 { Ok(0) } else { Ok(u32_at(&pager.page(1)?, at)) }
            })?;
            return Ok(one(Value::Int(i64::from(value as i32))));
        };
        let new = number(new) as u32;
        self.reading(|_| Ok(()))?;
        self.writing(|c| {
            c.core.begin_write(db)?;
            put_u32(c.core.dbs[db].pager.page_mut(1)?, at, new);
            if at == header::SCHEMA_COOKIE {
                c.core.forget_schema(db);
            }
            Ok(())
        })?;
        Ok(Vec::new())
    }

    fn flag(&mut self, value: Option<&str>, get: impl Fn(&mut Core) -> &mut bool) -> Rows {
        let own = get(&mut self.core);
        match value {
            Some(value) => {
                let value = truth(value);
                if *own != value {
                    *own = value;
                    // Plans can depend on settings.
                    self.core.new_generation();
                }
                Vec::new()
            }
            None => one(*own),
        }
    }

    pub(super) fn setting(&mut self, schema: Option<&str>, name: &str, value: Option<&str>) -> Result<Rows> {
        let db = self.place(schema)?;
        Ok(match name {
            "user_version" => self.header_value(db, header::USER_VERSION, value)?,
            "application_id" => self.header_value(db, header::APPLICATION, value)?,
            "schema_version" => self.header_value(db, header::SCHEMA_COOKIE, value)?,
            "freelist_count" => self.header_value(db, header::FREE_COUNT, None)?,
            "foreign_keys" => {
                // Within a transaction the setting does not change.
                if value.is_some() && !self.is_auto_commit() {
                    return Ok(Vec::new());
                }
                self.flag(value, |c| &mut c.settings.foreign_keys)
            }
            "defer_foreign_keys" => self.flag(value, |c| &mut c.settings.defer_foreign_keys),
            "ignore_check_constraints" => self.flag(value, |c| &mut c.settings.ignore_checks),
            "recursive_triggers" => self.flag(value, |c| &mut c.settings.recursive_triggers),
            "case_sensitive_like" => {
                if let Some(value) = value {
                    self.core.settings.case_sensitive_like = truth(value);
                    self.core.new_generation();
                }
                Vec::new()
            }
            "query_only" => self.flag(value, |c| &mut c.settings.query_only),
            "legacy_alter_table" => self.flag(value, |c| &mut c.settings.legacy_alter),
            "writable_schema" => self.flag(value, |c| &mut c.settings.writable_schema),
            "count_changes" => self.flag(value, |c| &mut c.settings.count_changes),
            "reverse_unordered_selects" => self.flag(value, |c| &mut c.settings.reverse_unordered),
            "journal_mode" => self.journal_mode(schema, value)?,
            "synchronous" => {
                let pager = &mut self.core.dbs[db].pager;
                let Some(value) = value else { return Ok(one(i64::from(pager.sync))) };
                pager.sync = match value.to_ascii_lowercase().as_str() {
                    "off" | "no" | "false" => 0,
                    "normal" | "on" | "yes" | "true" => 1,
                    "full" => 2,
                    "extra" => 3,
                    other => number(other).clamp(0, 3) as u8,
                };
                Vec::new()
            }
            "page_size" => {
                let pager = &mut self.core.dbs[db].pager;
                if let Some(value) = value {
                    let size = number(value);
                    if (512..=65536).contains(&size) && size.count_ones() == 1 {
                        pager.new_page_size = Some(size as usize);
                        self.reading(|c| {
                            c.core.dbs[db].pager.set_empty_page_size(size as usize);
                            Ok(())
                        })?;
                    }
                    return Ok(Vec::new());
                }
                self.reading(|c| Ok(one(c.core.dbs[db].pager.page_size as i64)))?
            }
            "page_count" => self.reading(|c| Ok(one(i64::from(c.core.dbs[db].pager.count()))))?,
            "max_page_count" => {
                if let Some(count) = value.map(number).filter(|count| *count > 0) {
                    self.core.dbs[db].pager.set_max_pages(count);
                }
                self.reading(|c| Ok(one(i64::from(c.core.dbs[db].pager.max_pages()))))?
            }
            "cache_size" => {
                let pager = &mut self.core.dbs[db].pager;
                let Some(value) = value else { return Ok(one(pager.cache_setting)) };
                pager.set_cache_size(number(value));
                Vec::new()
            }
            "encoding" => self.encoding(value)?,
            "auto_vacuum" => {
                let Some(value) = value else {
                    return self.reading(|c| Ok(one(i64::from(c.core.dbs[db].pager.auto_vacuum))));
                };
                let mode = match value.to_ascii_lowercase().as_str() {
                    "none" => 0,
                    "full" => 1,
                    "incremental" => 2,
                    other => number(other).clamp(0, 2) as u8,
                };
                self.reading(|c| {
                    let pager = &mut c.core.dbs[db].pager;
                    (pager.new_auto_vacuum, pager.next_auto_vacuum) = (mode, Some(mode));
                    Ok(())
                })?;
                Vec::new()
            }
            "incremental_vacuum" => {
                let most = value.map_or(0, number);
                self.reading(|_| Ok(()))?;
                self.writing(|c| {
                    if c.core.dbs[db].pager.auto_vacuum == 0 {
                        return Ok(());
                    }
                    c.core.begin_write(db)?;
                    let most = u32::try_from(most).ok().filter(|m| *m > 0);
                    crate::store::vacuum::shrink(&mut c.core.dbs[db].pager, most)
                })?;
                Vec::new()
            }
            "wal_checkpoint" => {
                let kind = value.unwrap_or("passive").to_ascii_lowercase();
                if !self.is_auto_commit()
                    && self.core.dbs[db].pager.access() == crate::store::pager::Access::Write
                {
                    return Err(Error::new(crate::code::LOCKED, "database table is locked"));
                }
                let pager = &mut self.core.dbs[db].pager;
                let (busy, log, done) = pager.checkpoint(kind == "truncate", kind != "passive")?;
                vec![vec![busy.into(), log.into(), done.into()]]
            }
            "wal_autocheckpoint" => {
                let pager = &mut self.core.dbs[db].pager;
                if let Some(value) = value {
                    pager.auto_checkpoint = number(value).clamp(0, i64::from(u32::MAX)) as u32;
                }
                one(i64::from(pager.auto_checkpoint))
            }
            "busy_timeout" => {
                if let Some(value) = value {
                    self.set_busy_timeout(std::time::Duration::from_millis(number(value).max(0) as u64));
                }
                one(self.core.dbs[db].pager.busy.as_millis() as i64)
            }
            "data_version" => self.reading(|c| Ok(one(c.core.dbs[db].pager.data_version)))?,
            "integrity_check" | "quick_check" => self.check(schema, value, name == "quick_check")?,
            "foreign_key_check" => self.reading(|c| foreign_key_check(&mut c.core, schema, value))?,
            // One process has the file, so the lock is always there and nobody sees a difference.
            "locking_mode" => one(match value {
                Some(value) if same(value, "exclusive") => "exclusive",
                _ => "normal",
            }),
            "temp_store" => {
                if value.is_some() {
                    Vec::new()
                } else {
                    one(2_i64)
                }
            }
            "journal_size_limit" => one(value.map_or(-1, number)),
            "secure_delete" => one(value.is_some_and(truth)),
            "mmap_size" | "threads" | "soft_heap_limit" | "hard_heap_limit" | "analysis_limit" => one(0_i64),
            "cell_size_check" | "fullfsync" | "checkpoint_fullfsync" | "full_column_names" => {
                if value.is_some() { Vec::new() } else { one(0_i64) }
            }
            "automatic_index" | "trusted_schema" | "short_column_names" => {
                if value.is_some() {
                    Vec::new()
                } else {
                    one(1_i64)
                }
            }
            "cache_spill" => {
                if value.is_some() {
                    Vec::new()
                } else {
                    one(2000_i64)
                }
            }
            // SQLite says nothing about pragmas that it does not know.
            _ => Vec::new(),
        })
    }

    fn journal_mode(&mut self, schema: Option<&str>, value: Option<&str>) -> Result<Rows> {
        let db = self.place(schema)?;
        let Some(mode) = value.and_then(JournalMode::of_name) else {
            return self.reading(|c| Ok(one(c.core.dbs[db].pager.mode.name())));
        };
        if !self.is_auto_commit() {
            let own = &self.core.dbs[db].pager;
            if (mode == JournalMode::Wal) != own.is_wal() && !own.is_memory() {
                let way = if mode == JournalMode::Wal { "into" } else { "out of" };
                return Err(Error::sql(format!("cannot change {way} wal mode from within a transaction")));
            }
            return Ok(one(own.mode.name()));
        }
        let mode = self.core.dbs[db].pager.set_journal_mode(mode)?;
        Ok(one(mode.name()))
    }

    fn encoding(&mut self, value: Option<&str>) -> Result<Rows> {
        let Some(value) = value else {
            return self.reading(|c| Ok(one(c.core.dbs[0].encoding.name())));
        };
        let number = match value.to_ascii_lowercase().replace('-', "").as_str() {
            "utf8" => 1,
            "utf16le" | "utf16" => 2,
            "utf16be" => 3,
            _ => return Err(Error::sql(format!("unsupported encoding: {value}"))),
        };
        // It counts only for a file that has no content yet.
        self.reading(|c| {
            for i in 0..c.core.dbs.len() {
                if c.core.dbs[i].pager.count() == 0 {
                    c.core.dbs[i].pager.new_encoding = number;
                    c.core.forget_schema(i);
                }
            }
            Ok(())
        })?;
        Ok(Vec::new())
    }

    fn check(&mut self, schema: Option<&str>, value: Option<&str>, quick: bool) -> Result<Rows> {
        let most = value.and_then(|v| v.parse::<usize>().ok()).filter(|n| *n > 0).unwrap_or(100);
        let only = value.filter(|v| v.parse::<i64>().is_err()).map(str::to_owned);
        let place = schema.map(|s| self.core.db(s)).transpose()?;
        self.reading(|c| {
            let mut problems = Vec::new();
            for db in 0..c.core.dbs.len() {
                if place.is_some_and(|p| p != db) || c.core.dbs[db].pager.count() == 0 {
                    continue;
                }
                let tables: Vec<_> = plain_tables(&c.core.dbs[db])
                    .into_iter()
                    .filter(|t| only.as_ref().is_none_or(|o| same(o, &t.name)))
                    .collect();
                pages(&mut c.core.dbs[db].pager, &tables, only.is_none(), most, &mut problems)?;
                for table in tables.iter().filter(|t| !t.is_system()) {
                    rows(&mut c.core, db, table, quick, &mut problems)?;
                }
            }
            problems.truncate(most);
            if problems.is_empty() {
                problems.push("ok".to_owned());
            }
            Ok(problems.into_iter().map(|p| vec![p.into()]).collect())
        })
    }
}

fn pages(
    pager: &mut Pager,
    tables: &[std::sync::Arc<Table>],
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
fn rows(
    core: &mut Core,
    db: usize,
    table: &std::sync::Arc<Table>,
    quick: bool,
    out: &mut Vec<String>,
) -> Result<()> {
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

fn foreign_key_check(core: &mut Core, schema: Option<&str>, name: Option<&str>) -> Result<Rows> {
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
