//! Transactions and savepoints.

use super::Connection;
use crate::error::{Error, Result};
use crate::exec::Core;
use crate::exec::core::{Locking, Violations};
use crate::parse::ast::Begin;
use crate::schema::same;
use crate::store::pager::Access;
use crate::write::fk;

/// `SAVEPOINT`
pub(super) struct Mark {
    name: String,
    /// For each database its savepoint. None if nothing was changed until then.
    pagers: Vec<Option<usize>>,
    violations: Violations,
    /// It has started the transaction.
    is_transaction: bool,
}

impl Core {
    /// Starts to change a database, for the current statement.
    pub fn begin_write(&mut self, db: usize) -> Result<()> {
        if let Locking::Ask(wanted) = &mut self.locking {
            *wanted = Some(db);
            return Err(Error::new(crate::error::code::BUSY, "a lock is needed"));
        }
        let pager = &mut self.dbs[db].pager;
        pager.begin_write()?;
        if let Some(mark @ None) = self.marks.get_mut(db) {
            *mark = Some(pager.savepoint());
        }
        Ok(())
    }

    /// Lets virtual tables write what they have kept.
    pub fn flush(&mut self) -> Result<()> {
        for (_, mut table) in std::mem::take(&mut self.pending) {
            table.write(self)?;
        }
        Ok(())
    }
}

impl Connection {
    /// Runs something that may change a database. The lock is taken before the look at the schema that counts, because
    /// another writer could come between. What changes nothing, such as `CREATE TABLE IF NOT EXISTS` for a table that
    /// exists, takes no lock, so it does not wait for a writer.
    pub(super) fn writing_first(&mut self, inner: impl Fn(&mut Core) -> Result<()>) -> Result<()> {
        if self.core.dbs[0].pager.access() == Access::None {
            self.core.locking = Locking::Ask(None);
            let looked = self.begin_reading().and_then(|()| inner(&mut self.core));
            let Locking::Ask(Some(db)) = std::mem::take(&mut self.core.locking) else {
                if looked.is_err() {
                    self.leave();
                }
                return looked;
            };
            self.core.dbs.iter_mut().filter(|d| d.pager.access() == Access::Read).for_each(|d| d.pager.end());
            self.core.dbs[db].pager.begin_write()?;
        }
        if let Err(e) = self.begin_reading() {
            if self.auto_commit {
                self.rollback()
            } else {
                self.leave()
            }
            return Err(e);
        }
        self.writing(|c| inner(&mut c.core))
    }

    pub(super) fn begin(&mut self, kind: Begin) -> Result<()> {
        if !self.auto_commit {
            return Err(Error::sql("cannot start a transaction within a transaction"));
        }
        if kind != Begin::Deferred {
            for i in 0..self.core.dbs.len() {
                let pager = &mut self.core.dbs[i].pager;
                if pager.read_only {
                    pager.begin_read()?;
                    continue;
                }
                if let Err(e) = pager.begin_write() {
                    self.rollback();
                    return Err(e);
                }
            }
        }
        self.auto_commit = false;
        Ok(())
    }

    /// Makes all changes permanent.
    pub(super) fn commit(&mut self) -> Result<()> {
        if self.core.dbs.iter().any(|d| d.pager.access() == Access::Write) {
            fk::check_commit(&self.core)?;
            self.core.flush()?;
        }
        for db in &mut self.core.dbs {
            db.pager.commit()?;
        }
        self.end_transaction();
        Ok(())
    }

    fn end_transaction(&mut self) {
        self.auto_commit = true;
        self.savepoints.clear();
        self.core.violations = Violations::default();
        self.core.settings.defer_foreign_keys = false;
        self.core.pending.clear();
        self.core.matches.clear();
    }

    /// Undoes all changes of the transaction.
    pub(super) fn rollback(&mut self) {
        for i in 0..self.core.dbs.len() {
            let had_changes = self.core.dbs[i].pager.access() == Access::Write;
            self.core.dbs[i].pager.rollback();
            if had_changes {
                self.core.forget_if_changed(i);
            }
        }
        self.end_transaction();
    }

    pub(super) fn explicit_commit(&mut self) -> Result<()> {
        if self.auto_commit {
            return Err(Error::sql("cannot commit - no transaction is active"));
        }
        self.commit()
    }

    pub(super) fn explicit_rollback(&mut self) -> Result<()> {
        if self.auto_commit {
            return Err(Error::sql("cannot rollback - no transaction is active"));
        }
        self.rollback();
        Ok(())
    }

    pub(super) fn savepoint(&mut self, name: &str) -> Result<()> {
        self.core.flush()?;
        let is_transaction = self.auto_commit;
        self.auto_commit = false;
        let writes =
            |d: &mut crate::exec::Db| (d.pager.access() == Access::Write).then(|| d.pager.savepoint());
        let pagers = self.core.dbs.iter_mut().map(writes).collect();
        let violations = self.core.violations;
        self.savepoints.push(Mark { name: name.to_owned(), pagers, violations, is_transaction });
        Ok(())
    }

    fn find_savepoint(&self, name: &str) -> Result<usize> {
        let found = self.savepoints.iter().rposition(|m| same(&m.name, name));
        found.ok_or_else(|| Error::sql(format!("no such savepoint: {name}")))
    }

    pub(super) fn release(&mut self, name: &str) -> Result<()> {
        let place = self.find_savepoint(name)?;
        if self.savepoints[place].is_transaction {
            return self.commit();
        }
        self.core.flush()?;
        for (db, mark) in self.core.dbs.iter_mut().zip(&self.savepoints[place].pagers) {
            if let Some(mark) = mark {
                db.pager.release(*mark);
            }
        }
        self.savepoints.truncate(place);
        Ok(())
    }

    pub(super) fn rollback_to(&mut self, name: &str) -> Result<()> {
        let place = self.find_savepoint(name)?;
        self.savepoints.truncate(place + 1);
        self.core.pending.clear();
        let mark = &self.savepoints[place];
        self.core.violations = mark.violations;
        let marks = mark.pagers.clone();
        for i in 0..self.core.dbs.len() {
            let pager = &mut self.core.dbs[i].pager;
            if pager.access() == Access::Write {
                pager.rollback_to(marks.get(i).copied().flatten().unwrap_or(0));
                self.core.forget_if_changed(i);
            }
        }
        Ok(())
    }
}
