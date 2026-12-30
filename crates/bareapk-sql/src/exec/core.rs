//! The state of a connection that statements work on.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use super::plan::Program;
use crate::error::{Error, OnConflict, Result, code};
use crate::func::Functions;
use crate::schema::{Schema, SchemaRow, Table, lower, same};
use crate::store::cursor::Cursor;
use crate::store::pager::{Pager, header};
use crate::store::record::{Encoding, decode};
use crate::store::u32_at;
use crate::value::Value;
use crate::vfs::{OpenMode, Vfs};
use crate::virt::{self, VirtualTable};
use crate::write::fk::Links;
use crate::write::trigger::TriggerProgram;
use crate::write::writer::Writer;

/// One of the databases of a connection.
pub(crate) struct Db {
    pub name: String,
    pub pager: Pager,
    pub schema: Arc<Schema>,
    pub encoding: Encoding,
    is_loaded: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Settings {
    pub foreign_keys: bool,
    pub defer_foreign_keys: bool,
    pub ignore_checks: bool,
    pub recursive_triggers: bool,
    pub case_sensitive_like: bool,
    pub query_only: bool,
    pub writable_schema: bool,
    pub count_changes: bool,
    pub reverse_unordered: bool,
    /// `RENAME TO` leaves views and triggers as they are.
    pub legacy_alter: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            foreign_keys: false,
            defer_foreign_keys: false,
            ignore_checks: false,
            recursive_triggers: false,
            case_sensitive_like: false,
            query_only: false,
            writable_schema: false,
            count_changes: false,
            reverse_unordered: false,
            // Android builds SQLite with this default.
            legacy_alter: true,
        }
    }
}

/// What a savepoint must also bring back.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Violations {
    /// Of keys that are checked at `COMMIT`.
    pub deferred: i64,
    /// Of keys that are checked at the end of the statement.
    pub immediate: i64,
}

/// What a wish to write does.
#[derive(Default)]
pub(crate) enum Locking {
    #[default]
    Take,
    /// Nothing is changed. It keeps the database that would be.
    Ask(Option<usize>),
}

pub(crate) struct Core {
    /// `main`, `temp`, and those that were attached.
    pub dbs: Vec<Db>,
    pub functions: Functions,
    pub vfs: Arc<dyn Vfs>,
    pub interrupted: Arc<AtomicBool>,
    pub settings: Settings,
    pub changes: i64,
    pub total_changes: i64,
    pub last_rowid: i64,
    /// Another number after each change of a schema or a function. Plans of others are old.
    pub generation: u64,
    pub writers: HashMap<(usize, String), Arc<Writer>>,
    pub links: HashMap<(usize, String), Arc<Links>>,
    pub programs: HashMap<(usize, String), Arc<Program<TriggerProgram>>>,
    /// For each database the savepoint of the current statement, once it has changed something.
    pub marks: Vec<Option<usize>>,
    pub locking: Locking,
    /// The names of the triggers that run now.
    pub active_triggers: Vec<String>,
    /// What the statement around a trigger does when a constraint fails.
    pub outer_action: Option<OnConflict>,
    pub violations: Violations,
    /// The time that all functions of a statement see.
    pub now: Option<i64>,
    /// State that virtual tables keep until the end of the transaction.
    pub pending: HashMap<(usize, String), Box<dyn virt::Pending>>,
    /// The library itself runs a statement, so reserved names are fine.
    pub is_internal: bool,
    /// The rows that full-text functions look at.
    pub matches: Vec<Option<Box<dyn std::any::Any + Send>>>,
}

pub(crate) const MAIN: usize = 0;
pub(crate) const TEMP: usize = 1;

impl Db {
    pub fn open(
        name: &str,
        vfs: &Arc<dyn Vfs>,
        path: &str,
        mode: OpenMode,
        interrupted: Arc<AtomicBool>,
    ) -> Result<Db> {
        Ok(Db {
            name: name.to_owned(),
            pager: Pager::open(vfs.clone(), path, mode, interrupted)?,
            schema: Arc::default(),
            encoding: Encoding::Utf8,
            is_loaded: false,
        })
    }

    /// The name of its schema table.
    fn schema_name(&self) -> &'static str {
        if self.name == "temp" { "sqlite_temp_master" } else { "sqlite_master" }
    }
}

impl Core {
    pub fn new(vfs: Arc<dyn Vfs>, path: &str, mode: OpenMode) -> Result<Core> {
        let interrupted = Arc::new(AtomicBool::new(false));
        let main = Db::open("main", &vfs, path, mode, interrupted.clone())?;
        let temp = Db::open("temp", &vfs, "", OpenMode::Create, interrupted.clone())?;
        Ok(Core {
            dbs: vec![main, temp],
            functions: Functions::new(),
            vfs,
            interrupted,
            settings: Settings::default(),
            changes: 0,
            total_changes: 0,
            last_rowid: 0,
            generation: 0,
            writers: HashMap::new(),
            links: HashMap::new(),
            programs: HashMap::new(),
            marks: Vec::new(),
            locking: Locking::Take,
            active_triggers: Vec::new(),
            outer_action: None,
            violations: Violations::default(),
            now: None,
            pending: HashMap::new(),
            is_internal: false,
            matches: Vec::new(),
        })
    }

    pub fn db(&self, name: &str) -> Result<usize> {
        let found = self.dbs.iter().position(|d| same(&d.name, name));
        found.ok_or_else(|| Error::sql(format!("unknown database {name}")))
    }

    /// Reads the schemas that other connections have changed. All databases must be open for reading.
    pub fn refresh(&mut self) -> Result<()> {
        for i in 0..self.dbs.len() {
            self.refresh_one(i)?;
        }
        Ok(())
    }

    fn refresh_one(&mut self, i: usize) -> Result<()> {
        let db = &mut self.dbs[i];
        let cookie =
            if db.pager.count() == 0 { 0 } else { u32_at(&db.pager.page(1)?, header::SCHEMA_COOKIE) };
        if !db.is_loaded || db.schema.cookie != cookie {
            self.load(i)?;
        }
        Ok(())
    }

    /// Reads the schema of a database.
    pub fn load(&mut self, i: usize) -> Result<()> {
        let rows = self.schema_rows(i)?;
        let db = &self.dbs[i];
        let mut schema = Schema::load(&rows, db.schema_name(), i, self)?;
        let db = &mut self.dbs[i];
        if db.pager.count() > 0 {
            schema.cookie = u32_at(&db.pager.page(1)?, header::SCHEMA_COOKIE);
        }
        db.schema = Arc::new(schema);
        db.is_loaded = true;
        self.new_generation();
        crate::analyze::load_stats(self, i)
    }

    /// Plans and everything else that was made from the old schemas is out of date.
    pub fn new_generation(&mut self) {
        self.generation += 1;
        self.writers.clear();
        self.links.clear();
        self.programs.clear();
    }

    /// Forgets the schema of a database, so that the next statement reads it again.
    pub fn forget_schema(&mut self, i: usize) {
        self.dbs[i].is_loaded = false;
        self.new_generation();
    }

    /// Forgets the schema if it is not the one of the file any more.
    pub fn forget_if_changed(&mut self, i: usize) {
        let db = &mut self.dbs[i];
        let is_same = db.pager.count() > 0
            && db.pager.page(1).is_ok_and(|p| u32_at(&p, header::SCHEMA_COOKIE) == db.schema.cookie);
        if !is_same {
            self.forget_schema(i);
        }
    }

    /// Notes that the schema has changed, for this connection and others.
    pub fn bump_cookie(&mut self, i: usize) -> Result<()> {
        let db = &mut self.dbs[i];
        let page = db.pager.page_mut(1)?;
        let cookie = u32_at(page, header::SCHEMA_COOKIE).wrapping_add(1);
        crate::store::put_u32(page, header::SCHEMA_COOKIE, cookie);
        Arc::make_mut(&mut db.schema).cookie = cookie;
        self.new_generation();
        Ok(())
    }

    /// All rows of a schema table.
    pub fn schema_rows(&mut self, i: usize) -> Result<Vec<SchemaRow>> {
        let db = &mut self.dbs[i];
        if db.pager.count() == 0 {
            db.encoding = Encoding::of_header(db.pager.new_encoding);
            return Ok(Vec::new());
        }
        let head = db.pager.page(1)?;
        db.encoding = Encoding::of_header(u32_at(&head, header::ENCODING));
        if u32_at(&head, header::SCHEMA_FORMAT) > 4 {
            return Err(Error::sql("unsupported file format"));
        }
        let mut cursor = Cursor::new(1);
        let mut out = Vec::new();
        let mut valid = cursor.first(&mut db.pager)?;
        while valid {
            let row = decode(cursor.payload(&mut db.pager, 5)?, db.encoding)?;
            let text = |i: usize| match row.get(i) {
                None | Some(Value::Null) => None,
                Some(value) => Some(value.to_text().text().into_owned()),
            };
            out.push(SchemaRow {
                kind: text(0).unwrap_or_default(),
                name: text(1).unwrap_or_default(),
                table: text(2).unwrap_or_default(),
                root: row.get(3).map_or(0, |v| v.to_int() as u32),
                sql: text(4),
            });
            valid = cursor.next(&mut db.pager)?;
        }
        Ok(out)
    }

    /// Finds a table. Without a schema `temp` comes first, then `main` and the others. `home` comes before all.
    pub fn find_table(
        &self,
        schema: Option<&str>,
        name: &str,
        home: Option<usize>,
    ) -> Option<(usize, Arc<Table>)> {
        let is_schema_name = |i: usize| match lower(name).as_str() {
            "sqlite_master" | "sqlite_schema" => true,
            "sqlite_temp_master" | "sqlite_temp_schema" => i == TEMP,
            _ => false,
        };
        let look = |i: usize| -> Option<(usize, Arc<Table>)> {
            let db = &self.dbs[i];
            if is_schema_name(i) {
                return db.schema.table(db.schema_name()).map(|t| (i, t.clone()));
            }
            db.schema.table(name).map(|t| (i, t.clone()))
        };
        if let Some(schema) = schema {
            return look(self.dbs.iter().position(|d| same(&d.name, schema))?);
        }
        if lower(name) == "sqlite_master" || lower(name) == "sqlite_schema" {
            return look(home.unwrap_or(MAIN));
        }
        let others = 2..self.dbs.len();
        home.into_iter().chain([TEMP, MAIN]).chain(others).find_map(look)
    }

    /// The error for a table that does not exist.
    pub fn no_table(schema: Option<&str>, name: &str) -> Error {
        Error::sql(match schema {
            Some(schema) => format!("no such table: {schema}.{name}"),
            None => format!("no such table: {name}"),
        })
    }

    pub fn virtual_module(&self, table: &Table) -> Result<Arc<dyn VirtualTable>> {
        match &table.kind {
            crate::schema::TableKind::Virtual(module) => Ok(module.clone()),
            _ => Err(Error::new(code::INTERNAL, "not a virtual table")),
        }
    }

    /// The time of the statement in milliseconds since 1970.
    pub fn time(&mut self) -> i64 {
        *self.now.get_or_insert_with(|| self.vfs.now())
    }
}
