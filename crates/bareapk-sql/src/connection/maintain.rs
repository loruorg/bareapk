//! Statements that work on whole databases.

use super::Connection;
use crate::compile::Compiler;
use crate::error::{Error, Result};
use crate::exec::frame::Frame;
use crate::exec::{Db, Exec};
use crate::parse::ast::{Expr, Statement as Ast};
use crate::parse::token::quote_name;
use crate::schema::{TableKind, same};
use crate::store::btree;
use crate::store::pager::{Access, Pager};
use crate::value::Value;
use crate::vfs::OpenMode;

/// SQLite has the same limit.
const MAX_ATTACHED: usize = 10;

impl Connection {
    pub(super) fn run_other(&mut self, ast: &Ast, sql: &str, params: &[Value]) -> Result<Vec<Vec<Value>>> {
        match ast {
            Ast::Begin(kind) => self.begin(*kind)?,
            Ast::Commit => self.explicit_commit()?,
            Ast::Rollback(None) => self.explicit_rollback()?,
            Ast::Rollback(Some(name)) => self.rollback_to(name)?,
            Ast::Savepoint(name) => self.savepoint(name)?,
            Ast::Release(name) => self.release(name)?,
            Ast::Pragma { schema, name, value } => {
                return self.pragma(schema.as_deref(), name, value.as_deref());
            }
            Ast::Attach { file, name } => self.attach(file, name, params)?,
            Ast::Detach(name) => self.detach(name, params)?,
            Ast::Vacuum { schema, into } => self.vacuum(schema.as_deref(), into.as_ref(), params)?,
            Ast::Reindex { schema, name } => self.reindex(schema.as_deref(), name.as_deref())?,
            Ast::Analyze { schema, name } => {
                self.begin_reading()?;
                self.writing(|c| crate::analyze::analyze(&mut c.core, schema.as_deref(), name.as_deref()))?;
            }
            Ast::Explain { statement, .. } => return self.explain(statement),
            other => {
                if self.auto_commit && !self.core.settings.query_only {
                    // Another writer must not come between the look at the schema and its change.
                    self.core.dbs[0].pager.begin_write()?;
                }
                if let Err(e) = self.begin_reading() {
                    if self.auto_commit { self.rollback() } else { self.leave() }
                    return Err(e);
                }
                self.writing(|c| c.core.define(other, sql))?;
            }
        }
        Ok(Vec::new())
    }

    /// The value of an expression that stands alone.
    fn constant(&mut self, expr: &Expr, params: &[Value]) -> Result<String> {
        // `ATTACH 'x' AS y` has a name where others have an expression.
        if let Expr::Column { schema: None, table: None, name, .. } = expr {
            return Ok(name.clone());
        }
        let mut compiler = Compiler::new(&self.core);
        let ex = compiler.expr(expr)?.ex;
        let size = compiler.size;
        let mut x = Exec::new(&mut self.core, params, Frame::new(size));
        Ok(ex.eval(&mut x)?.to_text().text().into_owned())
    }

    fn attach(&mut self, file: &Expr, name: &Expr, params: &[Value]) -> Result<()> {
        let (file, name) = (self.constant(file, params)?, self.constant(name, params)?);
        if !self.auto_commit {
            return Err(Error::sql("cannot ATTACH database within transaction"));
        }
        if self.core.dbs.len() >= MAX_ATTACHED + 2 {
            return Err(Error::sql(format!("too many attached databases - max {MAX_ATTACHED}")));
        }
        if self.core.dbs.iter().any(|d| same(&d.name, &name)) {
            return Err(Error::sql(format!("database {name} is already in use")));
        }
        let path = if file == ":memory:" { "" } else { &file };
        let main = &self.core.dbs[0].pager;
        let (busy, sync, mode) =
            (main.busy, main.sync, if main.read_only { OpenMode::Read } else { OpenMode::Create });
        let mut db = Db::open(&name, &self.core.vfs, path, mode, self.core.interrupted.clone())
            .map_err(|e| Error::new(e.code, format!("unable to open database: {file}")))?;
        (db.pager.busy, db.pager.sync) = (busy, sync);
        self.core.dbs.push(db);
        self.core.new_generation();
        // A file that is no database is an error here already.
        if let Err(e) = self.reading(|_| Ok(())) {
            self.core.dbs.pop();
            self.core.new_generation();
            return Err(e);
        }
        Ok(())
    }

    fn detach(&mut self, name: &Expr, params: &[Value]) -> Result<()> {
        let name = self.constant(name, params)?;
        let place = self.core.dbs.iter().position(|d| same(&d.name, &name));
        let place = place.ok_or_else(|| Error::sql(format!("no such database: {name}")))?;
        if place < 2 {
            return Err(Error::sql(format!("cannot detach database {name}")));
        }
        if self.core.dbs[place].pager.access() != Access::None {
            return Err(Error::sql(format!("database {name} is locked")));
        }
        self.core.dbs.remove(place);
        self.core.new_generation();
        Ok(())
    }

    /// Writes the database again without holes.
    fn vacuum(&mut self, schema: Option<&str>, into: Option<&Expr>, params: &[Value]) -> Result<()> {
        if !self.auto_commit {
            return Err(Error::sql("cannot VACUUM from within a transaction"));
        }
        let into = into.map(|e| self.constant(e, params)).transpose()?;
        let place = schema.map_or(Ok(0), |s| self.core.db(s))?;
        self.begin_reading()?;
        let result = self.copy_of(place, into.as_deref());
        match (result, into) {
            (Err(e), _) => {
                self.leave();
                Err(e)
            }
            (Ok(_), Some(_)) => {
                self.leave();
                Ok(())
            }
            (Ok(copy), None) => {
                let cookie = self.core.dbs[place].schema.cookie;
                let result = self.core.dbs[place].pager.replace(copy.core.take_main(cookie)?);
                if result.is_err() {
                    self.rollback();
                }
                self.leave();
                self.core.forget_schema(place);
                result
            }
        }
    }

    /// A connection to a new database with the same content.
    fn copy_of(&mut self, place: usize, into: Option<&str>) -> Result<Connection> {
        let mut copy =
            Connection::open_with(self.core.vfs.clone(), into.unwrap_or(""), super::Flags::default())?;
        let own = &mut self.core.dbs[place];
        if own.pager.count() == 0 {
            return Ok(copy);
        }
        let head = own.pager.page(1)?;
        {
            let new = &mut copy.core.dbs[0].pager;
            let size = own.pager.new_page_size.filter(|_| !own.pager.is_wal()).unwrap_or(own.pager.page_size);
            new.set_empty_page_size(size);
            new.new_encoding = crate::store::u32_at(&head, crate::store::pager::header::ENCODING).max(1);
            new.new_auto_vacuum = own.pager.next_auto_vacuum.unwrap_or(own.pager.auto_vacuum);
            new.sync = 0;
        }
        copy.core.functions.collations.clone_from(&self.core.functions.collations);
        let rows = self.core.schema_rows(place)?;
        let encoding = self.core.dbs[place].encoding;
        copy.begin_reading()?;
        copy.writing(|c| {
            c.core.begin_write(0)?;
            c.core.dbs[0].encoding = encoding;
            for row in rows {
                let mut root = 0;
                if row.root > 0 {
                    let from = &mut self.core.dbs[place].pager;
                    root = btree::copy(from, row.root, &mut c.core.dbs[0].pager)?;
                }
                c.core.add_schema_row(0, &row.kind, &row.name, &row.table, root, row.sql.as_deref())?;
            }
            use crate::store::pager::header;
            let page = c.core.dbs[0].pager.page_mut(1)?;
            for place in
                [header::USER_VERSION, header::APPLICATION, header::CACHE_SIZE, header::SCHEMA_COOKIE]
            {
                page[place..place + 4].copy_from_slice(&head[place..place + 4]);
            }
            Ok(())
        })?;
        Ok(copy)
    }

    fn reindex(&mut self, schema: Option<&str>, name: Option<&str>) -> Result<()> {
        self.begin_reading()?;
        let mut wanted = Vec::new();
        let is_collation = name.is_some_and(|n| schema.is_none() && self.core.functions.collation(n).is_ok());
        for (i, db) in self.core.dbs.iter().enumerate() {
            if schema.is_some_and(|s| !same(s, &db.name)) {
                continue;
            }
            for table in db.schema.tables.values() {
                for index in table.indexes.iter().filter(|x| x.root != table.root) {
                    let fits = name.is_none_or(|n| {
                        if is_collation {
                            index.terms.iter().any(|t| same(&t.collation, n))
                        } else {
                            same(&table.name, n) || same(&index.name, n)
                        }
                    });
                    if fits {
                        wanted.push((i, index.name.clone(), index.root));
                    }
                }
            }
        }
        if wanted.is_empty()
            && let (Some(name), false) = (name, is_collation)
            && self.core.find_table(schema, name, None).is_none()
        {
            self.leave();
            return Err(Error::sql("unable to identify the object to be reindexed"));
        }
        self.writing(|c| {
            for (db, name, root) in wanted {
                c.core.begin_write(db)?;
                btree::clear(&mut c.core.dbs[db].pager, root)?;
                c.core.fill_index(db, &name)?;
            }
            Ok(())
        })
    }

    fn explain(&mut self, statement: &Ast) -> Result<Vec<Vec<Value>>> {
        if !matches!(statement, Ast::Select(_) | Ast::Insert(_) | Ast::Update(_) | Ast::Delete(_)) {
            return Ok(Vec::new());
        }
        let program = self.reading(|c| crate::compile::write::compile(&c.core, statement))?;
        Ok(crate::exec::explain::lines(&program.plan))
    }
}

impl crate::exec::Core {
    /// The pages of the main database, whose transaction is complete.
    fn take_main(mut self, cookie: u32) -> Result<Pager> {
        let mut main = self.dbs.remove(0).pager;
        main.begin_write()?;
        let page = main.page_mut(1)?;
        crate::store::put_u32(page, crate::store::pager::header::SCHEMA_COOKIE, cookie.wrapping_add(1));
        main.commit()?;
        main.begin_read()?;
        Ok(main)
    }
}

/// The tables of a database that a check looks at.
pub(crate) fn plain_tables(db: &Db) -> Vec<std::sync::Arc<crate::schema::Table>> {
    let mut all: Vec<_> =
        db.schema.tables.values().filter(|t| matches!(t.kind, TableKind::Table)).cloned().collect();
    all.sort_by_key(|t| (t.root, quote_name(&t.name)));
    all
}
