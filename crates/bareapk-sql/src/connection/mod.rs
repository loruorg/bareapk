//! Connections, statements and transactions.

mod maintain;
mod transaction;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::compile::write::compile;
use crate::error::{Error, OnConflict, Result, code};
use crate::exec::frame::Frame;
use crate::exec::plan::{OutColumn, Program};
use crate::exec::{Core, Exec};
use crate::func::{Aggregate, Body, Function};
use crate::parse::ast::{self, Statement as Ast};
use crate::parse::{Parsed, parse};
use crate::store::pager::Access;
use crate::value::{Collation, Value};
use crate::vfs::{HostFiles, OpenMode, Vfs};
use crate::write::Action;
pub(crate) use maintain::plain_tables;
use transaction::Mark;

/// How a database is opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flags {
    /// Whether the file can be changed, and whether it is made if it is missing.
    pub mode: OpenMode,
    /// `PRAGMA auto_vacuum` of a new file: 0 is off, 1 is on, 2 is on request.
    pub auto_vacuum: u8,
}

impl Default for Flags {
    fn default() -> Flags {
        Flags { mode: OpenMode::Create, auto_vacuum: 0 }
    }
}

/// A connection to a database.
pub struct Connection {
    pub(crate) core: Core,
    auto_commit: bool,
    savepoints: Vec<Mark>,
}

/// A column of a result.
#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    /// Its name.
    pub name: String,
    /// The type in the `CREATE TABLE`, if it is a column of a table.
    pub type_name: Option<String>,
}

/// A statement that is ready to run.
pub struct Statement {
    sql: String,
    ast: Arc<Ast>,
    params: Vec<Option<String>>,
    /// The plan, and the state of the schema that it is for.
    program: Option<(u64, Arc<Program<Action>>)>,
    columns: Vec<Column>,
}

/// Lets another thread stop what a connection does.
#[derive(Clone, Debug)]
pub struct Interrupt(Arc<AtomicBool>);

impl Interrupt {
    /// Ends the statement that runs now with the error `INTERRUPT`.
    pub fn set(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    /// Lets statements run again.
    pub fn clear(&self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

impl Statement {
    /// The text of the statement, without what comes after it.
    pub fn sql(&self) -> &str {
        &self.sql
    }

    /// The columns of the result. None if the statement gives no rows.
    pub fn columns(&self) -> &[Column] {
        &self.columns
    }

    /// How many parameters it has.
    pub fn param_count(&self) -> usize {
        self.params.len()
    }

    /// The number of a parameter with a name such as `:a`, from 1 on.
    pub fn param_index(&self, name: &str) -> Option<usize> {
        self.params.iter().position(|p| p.as_deref() == Some(name)).map(|i| i + 1)
    }

    /// Whether it changes nothing in the database files.
    pub fn is_read_only(&self) -> bool {
        match &*self.ast {
            Ast::Select(_)
            | Ast::Explain { .. }
            | Ast::Begin(ast::Begin::Deferred)
            | Ast::Commit
            | Ast::Rollback(_) => true,
            Ast::Savepoint(_) | Ast::Release(_) | Ast::Attach { .. } | Ast::Detach(_) => true,
            Ast::Pragma { name, value, .. } => crate::pragma::is_read_only(name, value.is_some()),
            _ => false,
        }
    }
}

fn out_column(column: &OutColumn) -> Column {
    Column { name: column.name.clone(), type_name: column.type_name.clone() }
}

/// Statements that say nothing about the file do not wait for a connection that writes.
fn needs_schema(ast: &Ast) -> bool {
    !matches!(ast, Ast::Pragma { name, .. } if name.eq_ignore_ascii_case("page_size"))
}

impl Connection {
    /// Opens a file of this computer. An empty path or `:memory:` is a database in memory.
    pub fn open(path: &str) -> Result<Connection> {
        Connection::open_with(Arc::new(HostFiles), path, Flags::default())
    }

    /// Opens a file of a [`Vfs`].
    pub fn open_with(vfs: Arc<dyn Vfs>, path: &str, flags: Flags) -> Result<Connection> {
        let path = if path == ":memory:" { "" } else { path };
        let mut core = Core::new(vfs, path, flags.mode)?;
        core.dbs[0].pager.new_auto_vacuum = flags.auto_vacuum.min(2);
        Ok(Connection { core, auto_commit: true, savepoints: Vec::new() })
    }

    /// Drops the pages that are only in memory to save reading. Gives their bytes. Statements that run are not disturbed.
    pub fn release_memory(&mut self) -> usize {
        self.core.dbs.iter_mut().map(|db| db.pager.release_memory()).sum()
    }

    /// Undoes what is not committed and gives all locks back, for an owner that is gone. Each later statement fails.
    pub fn abandon(&mut self) {
        self.rollback();
        self.core.dbs.iter_mut().for_each(|db| db.pager.abandon());
    }

    /// Whether each statement is a transaction of its own.
    pub fn is_auto_commit(&self) -> bool {
        self.auto_commit
    }

    /// Whether the main database can only be read.
    pub fn is_read_only(&self) -> bool {
        self.core.dbs[0].pager.read_only
    }

    /// Rows that the last `INSERT`, `UPDATE` or `DELETE` has changed.
    pub fn changes(&self) -> i64 {
        self.core.changes
    }

    /// Rows that all statements of this connection have changed, with their triggers.
    pub fn total_changes(&self) -> i64 {
        self.core.total_changes
    }

    /// The number of the row that was added last.
    pub fn last_insert_rowid(&self) -> i64 {
        self.core.last_rowid
    }

    /// How long statements wait for other connections.
    pub fn set_busy_timeout(&mut self, time: Duration) {
        self.core.dbs.iter_mut().for_each(|db| db.pager.busy = time);
    }

    /// The switch that other threads can use.
    pub fn interrupt(&self) -> Interrupt {
        Interrupt(self.core.interrupted.clone())
    }

    /// Adds a function. `args` is None for any count of arguments.
    pub fn add_function(
        &mut self,
        name: &str,
        args: Option<usize>,
        deterministic: bool,
        body: impl Fn(&[Value]) -> Result<Value> + Send + Sync + 'static,
    ) {
        let body = Body::Scalar(Arc::new(move |_: &mut crate::func::Context<'_>, args: &[Value]| body(args)));
        self.add_any_function(name, args, deterministic, body);
    }

    /// Adds a function over many rows. `make` gives the state for a group.
    pub fn add_aggregate(
        &mut self,
        name: &str,
        args: Option<usize>,
        make: impl Fn() -> Box<dyn Aggregate> + Send + Sync + 'static,
    ) {
        self.add_any_function(name, args, true, Body::Aggregate(Arc::new(move |_: &Collation| make())));
    }

    /// Makes `LIKE`, `upper` and `lower` know the letters of all languages. Without this they know only ASCII.
    pub fn use_unicode(&mut self) {
        crate::func::unicode::register(&mut self.core.functions);
        self.core.new_generation();
    }

    fn add_any_function(&mut self, name: &str, args: Option<usize>, deterministic: bool, body: Body) {
        let name = name.to_ascii_lowercase();
        self.core.functions.add(Function {
            name,
            least: args.unwrap_or(0),
            most: args,
            deterministic,
            pattern: None,
            gives_json: false,
            body,
        });
        self.core.new_generation();
    }

    /// Adds an order of texts for `COLLATE`.
    pub fn add_collation(&mut self, collation: Collation) {
        self.core.functions.collations.insert(collation.name().to_ascii_uppercase(), collation);
        self.core.new_generation();
    }

    /// Compiles the first statement of a text. Gives also where the next one starts. There is no statement if only
    /// blanks and comments are left.
    pub fn prepare_first(&mut self, sql: &str) -> Result<(Option<Statement>, usize)> {
        let Parsed { statement, end, params } = parse(sql)?;
        let Some(ast) = statement else { return Ok((None, end)) };
        let mut own = Statement {
            sql: sql[..end].to_owned(),
            ast: Arc::new(ast),
            params,
            program: None,
            columns: Vec::new(),
        };
        if needs_schema(&own.ast) {
            self.reading(|c| c.compile(&mut own))?
        } else {
            self.compile(&mut own)?
        }
        Ok((Some(own), end))
    }

    /// Compiles a statement. Text after it does not count.
    pub fn prepare(&mut self, sql: &str) -> Result<Statement> {
        self.prepare_first(sql)?.0.ok_or_else(|| Error::new(code::MISUSE, "not an error"))
    }

    /// Does something that needs only the schemas.
    pub(crate) fn reading<T>(&mut self, inner: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let idle: Vec<bool> = self.core.dbs.iter().map(|d| d.pager.access() == Access::None).collect();
        let result = self.begin_reading().and_then(|()| inner(self));
        for (db, idle) in self.core.dbs.iter_mut().zip(idle) {
            if idle && db.pager.access() == Access::Read {
                db.pager.end();
            }
        }
        result
    }

    fn begin_reading(&mut self) -> Result<()> {
        self.core.dbs.iter_mut().try_for_each(|db| db.pager.begin_read())?;
        self.core.refresh()
    }

    /// Makes or renews the plan of a statement.
    fn compile(&mut self, statement: &mut Statement) -> Result<()> {
        if statement.program.as_ref().is_some_and(|(g, _)| *g == self.core.generation) {
            return Ok(());
        }
        match &*statement.ast {
            ast @ (Ast::Select(_) | Ast::Insert(_) | Ast::Update(_) | Ast::Delete(_)) => {
                let program = compile(&self.core, ast)?;
                statement.columns = program.plan.columns().iter().map(out_column).collect();
                statement.program = Some((self.core.generation, Arc::new(program)));
            }
            Ast::Pragma { name, value, .. } => {
                let names = crate::pragma::columns(name, value.is_some());
                statement.columns =
                    names.iter().map(|n| Column { name: (*n).to_owned(), type_name: None }).collect();
            }
            Ast::Explain { .. } => {
                let names = ["id", "parent", "notused", "detail"];
                statement.columns =
                    names.iter().map(|n| Column { name: (*n).to_owned(), type_name: None }).collect();
            }
            _ => {}
        }
        Ok(())
    }

    /// Runs a statement and gives each row to `each`, which says if it wants more.
    pub fn run(
        &mut self,
        statement: &mut Statement,
        params: &[Value],
        mut each: impl FnMut(&[Value]) -> Result<bool>,
    ) -> Result<()> {
        self.core.now = None;
        let ast = statement.ast.clone();
        match &*ast {
            Ast::Select(_) | Ast::Insert(_) | Ast::Update(_) | Ast::Delete(_) => {
                self.run_action(statement, params, &mut |row| each(row))
            }
            other => {
                let rows = self.run_other(other, &statement.sql, params)?;
                for row in rows {
                    if !each(&row)? {
                        break;
                    }
                }
                Ok(())
            }
        }
    }

    /// Runs a statement and gives all its rows.
    pub fn rows(&mut self, statement: &mut Statement, params: &[Value]) -> Result<Vec<Vec<Value>>> {
        let mut rows = Vec::new();
        self.run(statement, params, |row| {
            rows.push(row.to_vec());
            Ok(true)
        })?;
        Ok(rows)
    }

    /// Compiles and runs a statement, and gives all its rows.
    pub fn query(&mut self, sql: &str, params: &[Value]) -> Result<Vec<Vec<Value>>> {
        let mut statement = self.prepare(sql)?;
        self.rows(&mut statement, params)
    }

    /// Runs all statements of a text and drops their rows.
    pub fn execute(&mut self, mut sql: &str) -> Result<()> {
        loop {
            let (statement, end) = self.prepare_first(sql)?;
            let Some(mut statement) = statement else { return Ok(()) };
            self.run(&mut statement, &[], |_| Ok(true))?;
            sql = &sql[end..];
        }
    }

    fn run_action(
        &mut self,
        statement: &mut Statement,
        params: &[Value],
        each: &mut dyn FnMut(&[Value]) -> Result<bool>,
    ) -> Result<()> {
        // A statement that writes takes its lock at once. If it read first, another writer could come between.
        let target = statement.program.as_ref().and_then(|(_, p)| p.plan.target());
        let is_free =
            |c: &Connection, db: usize| c.core.dbs.get(db).is_some_and(|d| d.pager.access() == Access::None);
        if let Some(db) = target.filter(|db| is_free(self, *db) && !self.core.settings.query_only) {
            self.core.dbs[db].pager.begin_write()?;
        }
        let ready = self.begin_reading().and_then(|()| self.compile(statement));
        if let Err(e) = ready {
            if self.auto_commit {
                self.rollback()
            } else {
                self.leave()
            }
            return Err(e);
        }
        let Some((_, program)) = statement.program.clone() else { return Err(Error::corrupt()) };
        if program.plan.is_read_only() {
            let mut x = Exec::new(&mut self.core, params, Frame::new(program.size));
            let result = program.plan.run(&mut x, &mut |_, row| each(row));
            self.leave();
            return result.map_err(public_error);
        }
        if self.core.settings.query_only {
            self.leave();
            return Err(Error::new(code::READONLY, "attempt to write a readonly database"));
        }
        // Rows of `RETURNING` come after all changes, so a row that nobody takes changes nothing.
        let mut rows = Vec::new();
        self.writing(|c| {
            c.core.changes = 0;
            c.core.begin_write(program.plan.target().unwrap_or(0))?;
            c.core.outer_action = program.plan.on_conflict();
            let mut x = Exec::new(&mut c.core, params, Frame::new(program.size));
            let result = program.plan.run(&mut x, &mut |_, row| {
                rows.push(std::mem::take(row));
                Ok(true)
            });
            c.core.outer_action = None;
            c.core.active_triggers.clear();
            result?;
            crate::write::fk::check_statement(&mut c.core)
        })?;
        for row in rows {
            if !each(&row)? {
                break;
            }
        }
        Ok(())
    }

    /// Runs something that changes a database. If it fails, its changes are undone.
    pub(crate) fn writing<T>(&mut self, inner: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.core.marks = vec![None; self.core.dbs.len()];
        let violations = self.core.violations;
        let result = inner(self).map_err(public_error);
        let keeps = match &result {
            Ok(_) => true,
            Err(e) => e.action == OnConflict::Fail && e.kind() == code::CONSTRAINT,
        };
        let marks = std::mem::take(&mut self.core.marks);
        for (db, mark) in self.core.dbs.iter_mut().zip(marks) {
            let Some(mark) = mark else { continue };
            if !keeps {
                db.pager.rollback_to(mark);
            }
            db.pager.release(mark);
        }
        if !keeps {
            self.core.violations = violations;
            self.core.pending.clear();
        }
        self.core.violations.immediate = 0;
        match result {
            Err(e) if e.action == OnConflict::Rollback && e.kind() == code::CONSTRAINT => {
                self.rollback();
                Err(e)
            }
            Err(e) => {
                if self.auto_commit {
                    if keeps { self.commit()? } else { self.rollback() }
                }
                Err(e)
            }
            Ok(value) => {
                if self.auto_commit {
                    self.commit().inspect_err(|_| self.rollback())?;
                }
                Ok(value)
            }
        }
    }

    /// Ends the read of a statement that is a transaction of its own.
    fn leave(&mut self) {
        if self.auto_commit {
            self.core.dbs.iter_mut().filter(|d| d.pager.access() == Access::Read).for_each(|d| d.pager.end());
        }
        self.core.matches.clear();
    }
}

/// `RAISE(IGNORE)` outside of a trigger that leaves out a row ends the statement without an error in SQLite. Here it
/// never gets so far, but its internal code must not either.
fn public_error(e: Error) -> Error {
    if e.code == crate::exec::frame::IGNORE_ROW { Error::sql("RAISE(IGNORE) without a row") } else { e }
}
