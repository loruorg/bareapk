//! Pragmas that change a setting, and those that do something.

use super::lists::NAMES;
use super::{Rows, check, values};
use crate::connection::Connection;
use crate::error::{Error, Result};
use crate::exec::Core;
use crate::store::journal::JournalMode;
use crate::store::pager::header;
use crate::store::put_u32;
use crate::value::Value;

/// The name of a pragma as a column, if there is such a pragma.
pub(super) fn own_name(name: &str) -> Option<&'static str> {
    NAMES.iter().find(|n| **n == name).copied()
}

fn one(value: impl Into<Value>) -> Rows {
    vec![vec![value.into()]]
}

pub(super) fn truth(value: &str) -> bool {
    matches!(value.to_ascii_lowercase().as_str(), "on" | "yes" | "true")
        || value.parse::<i64>().is_ok_and(|n| n != 0)
}

pub(super) fn number(value: &str) -> i64 {
    Value::from(value).to_int()
}

impl Connection {
    fn place(&self, schema: Option<&str>) -> Result<usize> {
        schema.map_or(Ok(0), |s| self.core.db(s))
    }

    /// A number in the header of the file.
    fn set_header_value(&mut self, db: usize, at: usize, new: &str) -> Result<()> {
        let new = number(new) as u32;
        self.reading(|_| Ok(()))?;
        self.writing(|c| {
            c.core.begin_write(db)?;
            put_u32(c.core.dbs[db].pager.page_mut(1)?, at, new);
            if at == header::SCHEMA_COOKIE {
                c.core.forget_schema(db);
            }
            Ok(())
        })
    }

    fn set_flag(&mut self, value: &str, get: impl Fn(&mut Core) -> &mut bool) {
        let (own, value) = (get(&mut self.core), truth(value));
        if *own != value {
            *own = value;
            // Plans can depend on settings.
            self.core.new_generation();
        }
    }

    /// The value of a setting.
    fn told(&mut self, schema: Option<&str>, name: &str) -> Result<Rows> {
        let value = if values::is_in_file(name) {
            self.reading(|c| values::read(&mut c.core, schema, name))?
        } else {
            values::read(&mut self.core, schema, name)?
        };
        // SQLite says nothing about pragmas that it does not know.
        Ok(value.map(one).unwrap_or_default())
    }

    pub(super) fn setting(&mut self, schema: Option<&str>, name: &str, value: Option<&str>) -> Result<Rows> {
        let db = self.place(schema)?;
        match name {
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
                return Ok(Vec::new());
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
                return Ok(vec![vec![busy.into(), log.into(), done.into()]]);
            }
            "integrity_check" | "quick_check" => {
                return self.reading(|c| check::integrity(&mut c.core, schema, value, name == "quick_check"));
            }
            "foreign_key_check" => {
                return self.reading(|c| check::foreign_keys(&mut c.core, schema, value));
            }
            _ => {}
        }
        let Some(value) = value else { return self.told(schema, name) };
        match name {
            "user_version" => self.set_header_value(db, header::USER_VERSION, value)?,
            "application_id" => self.set_header_value(db, header::APPLICATION, value)?,
            "schema_version" => self.set_header_value(db, header::SCHEMA_COOKIE, value)?,
            // Within a transaction the setting does not change.
            "foreign_keys" if !self.is_auto_commit() => {}
            "foreign_keys" => self.set_flag(value, |c| &mut c.settings.foreign_keys),
            "defer_foreign_keys" => self.set_flag(value, |c| &mut c.settings.defer_foreign_keys),
            "ignore_check_constraints" => self.set_flag(value, |c| &mut c.settings.ignore_checks),
            "recursive_triggers" => self.set_flag(value, |c| &mut c.settings.recursive_triggers),
            "case_sensitive_like" => {
                self.core.settings.case_sensitive_like = truth(value);
                self.core.new_generation();
            }
            "query_only" => self.set_flag(value, |c| &mut c.settings.query_only),
            "legacy_alter_table" => self.set_flag(value, |c| &mut c.settings.legacy_alter),
            "writable_schema" => self.set_flag(value, |c| &mut c.settings.writable_schema),
            "count_changes" => self.set_flag(value, |c| &mut c.settings.count_changes),
            "reverse_unordered_selects" => self.set_flag(value, |c| &mut c.settings.reverse_unordered),
            "journal_mode" => return self.set_journal_mode(db, value),
            "synchronous" => {
                self.core.dbs[db].pager.sync = match value.to_ascii_lowercase().as_str() {
                    "off" | "no" | "false" => 0,
                    "normal" | "on" | "yes" | "true" => 1,
                    "full" => 2,
                    "extra" => 3,
                    other => number(other).clamp(0, 3) as u8,
                }
            }
            "page_size" => {
                let size = number(value);
                if (512..=65536).contains(&size) && size.count_ones() == 1 {
                    self.core.dbs[db].pager.new_page_size = Some(size as usize);
                    self.reading(|c| {
                        c.core.dbs[db].pager.set_empty_page_size(size as usize);
                        Ok(())
                    })?;
                }
            }
            "max_page_count" => {
                if number(value) > 0 {
                    self.core.dbs[db].pager.set_max_pages(number(value));
                }
                return self.told(schema, name);
            }
            "cache_size" => self.core.dbs[db].pager.set_cache_size(number(value)),
            "encoding" => self.set_encoding(value)?,
            "auto_vacuum" => {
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
            }
            "wal_autocheckpoint" => {
                self.core.dbs[db].pager.auto_checkpoint = number(value).clamp(0, i64::from(u32::MAX)) as u32;
                return self.told(schema, name);
            }
            "busy_timeout" => {
                self.set_busy_timeout(std::time::Duration::from_millis(number(value).max(0) as u64));
                return self.told(schema, name);
            }
            // These answer whether they get a value or not.
            "freelist_count" | "page_count" | "data_version" | "locking_mode" | "journal_size_limit"
            | "secure_delete" | "mmap_size" | "threads" | "soft_heap_limit" | "hard_heap_limit"
            | "analysis_limit" => {
                return match values::answer(name, value) {
                    Some(value) => Ok(one(value)),
                    None => self.told(schema, name),
                };
            }
            _ => {}
        }
        Ok(Vec::new())
    }

    fn set_journal_mode(&mut self, db: usize, value: &str) -> Result<Rows> {
        let Some(mode) = JournalMode::of_name(value) else {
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

    fn set_encoding(&mut self, value: &str) -> Result<()> {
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
        })
    }
}
