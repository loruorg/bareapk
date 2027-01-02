//! Tables of a database in the profile, as content providers show them.

use std::cell::Cell;
use std::path::Path;
use std::sync::Arc;

use bareapk_os::Os;
use bareapk_sql::{Connection, File, Flags, HostFiles, OpenMode, Value, Vfs};
use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::{Mutex, ReentrantMutex};

use super::Query;
use crate::java;
use crate::natives::database;

/// `ContentValues` as names in small letters and values.
pub(super) type Row = Vec<(String, Value)>;

pub(super) fn failed(env: &Env, error: &bareapk_sql::Error) -> Thrown {
    env.throw("java/lang/IllegalArgumentException", &format!("the provider refuses: {}", error.message))
}

pub(super) fn values_of(env: &Env, values: Ref) -> Result<Row, Thrown> {
    let mut out = Vec::new();
    if values.is_null() {
        return Ok(out);
    }
    let keys: Ref = env.call(values, "keySet", "()Ljava/util/Set;", ())?;
    let keys = env.new_object("java/util/ArrayList", "(Ljava/util/Collection;)V", (keys,))?;
    java::for_each(env, keys, |key| {
        let value: Ref = env.call(values, "get", "(Ljava/lang/String;)Ljava/lang/Object;", (key,))?;
        let name = env.string(key)?.to_lowercase();
        out.push((name, value_of(env, value)?));
        Ok(())
    })?;
    Ok(out)
}

fn value_of(env: &Env, object: Ref) -> Result<Value, Thrown> {
    if object.is_null() {
        return Ok(Value::Null);
    }
    Ok(match env.class_of(object).name().as_ref() {
        "java.lang.Boolean" => Value::Int(env.call::<bool>(object, "booleanValue", "()Z", ())?.into()),
        "java.lang.Byte" | "java.lang.Short" | "java.lang.Integer" | "java.lang.Long" => {
            Value::Int(env.call(object, "longValue", "()J", ())?)
        }
        "java.lang.Float" | "java.lang.Double" => Value::Real(env.call(object, "doubleValue", "()D", ())?),
        "byte[]" | "[B" => {
            Value::Blob(env.read_array::<i8>(object)?.into_iter().map(|b| b as u8).collect::<Vec<_>>().into())
        }
        _ => Value::from(java::string(env, object)?.unwrap_or_default().as_str()),
    })
}

/// The text of a value, or None for null and for values that are not there.
pub(super) fn text_of(row: &[(String, Value)], name: &str) -> Option<String> {
    let value = &row.iter().find(|(n, _)| n == name)?.1;
    (!matches!(value, Value::Null)).then(|| value.to_text().text().into_owned())
}

pub(super) fn set(row: &mut Row, name: &str, value: Value) {
    row.retain(|(n, _)| n != name);
    row.push((name.to_owned(), value));
}

/// A cursor with the rows of a statement.
pub(super) fn cursor(env: &Env, names: &[String], rows: Vec<Vec<Value>>) -> Result<Ref, Thrown> {
    let array = env.new_string_array(names)?;
    let types = "([Ljava/lang/String;I)V";
    let cursor = env.new_object("android/database/MatrixCursor", types, (array, rows.len() as i32))?;
    for row in rows {
        let cells = java::array(env, "java/lang/Object", row, |value| match value {
            Value::Null => Ok(Ref::NULL),
            Value::Int(n) => env.call_static("java/lang/Long", "valueOf", "(J)Ljava/lang/Long;", (n,)),
            Value::Real(n) => env.call_static("java/lang/Double", "valueOf", "(D)Ljava/lang/Double;", (n,)),
            Value::Blob(bytes) => env.new_array_from::<i8>(bytemuck::cast_slice(bytes.bytes())),
            other => env.new_string(&other.to_text().text()),
        })?;
        env.call::<()>(cursor, "addRow", "([Ljava/lang/Object;)V", (cells,))?;
    }
    Ok(cursor)
}

/// Works with a database while collections go on, because a write can wait for the disk for seconds. The lock is taken and given
/// back in here: a thread that has it must not wait for a collection, and one that waits for it must not hold one up.
pub(super) fn ask<R>(env: &Env, base: &Mutex<Connection>, f: impl FnOnce(&mut Connection) -> R) -> R {
    env.blocking(|| f(&mut base.lock()))
}

/// The rows of a table or view as a `Cursor`. `condition` begins with ` WHERE`, and has that of the query.
pub(super) fn answer(
    env: &Env,
    base: &Mutex<Connection>,
    table: &str,
    condition: &str,
    values: &[Value],
    query: &Query,
) -> Result<Ref, Thrown> {
    let columns = match &query.columns {
        Some(columns) if !columns.is_empty() => columns.join(", "),
        _ => "*".into(),
    };
    let mut sql = format!("SELECT {columns} FROM {table}{condition}{}", query.group);
    if let Some(order) = query.order.as_deref().filter(|o| !o.trim().is_empty()) {
        sql += &format!(" ORDER BY {order}");
    }
    if let Some(limit) = query.limit {
        sql += &format!(" LIMIT {limit} OFFSET {}", query.offset.unwrap_or(0));
    }
    let result = ask(env, base, |base| {
        let mut statement = base.prepare(&sql)?;
        let rows = base.rows(&mut statement, values)?;
        Ok((statement.columns().iter().map(|c| c.name.clone()).collect::<Vec<_>>(), rows))
    });
    let (names, rows) = result.map_err(|e| failed(env, &e))?;
    let cursor = cursor(env, &names, rows)?;
    if !query.honored.is_empty() {
        // Lists that load page by page look here if they got one page or everything.
        let names: Vec<String> = query.honored.iter().map(|n| format!("android:query-arg-{n}")).collect();
        let extras = env.new_object("android/os/Bundle", "()V", ())?;
        let types = "(Ljava/lang/String;[Ljava/lang/String;)V";
        let key = env.new_string("android.content.extra.HONORED_ARGS")?;
        env.call::<()>(extras, "putStringArray", types, (key, env.new_string_array(&names)?))?;
        env.call::<()>(cursor, "setExtras", "(Landroid/os/Bundle;)V", (extras,))?;
    }
    Ok(cursor)
}

/// A condition of the provider itself, with its values.
#[derive(Clone, Debug, Default)]
pub(super) struct Condition {
    pub sql: String,
    pub values: Vec<Value>,
}

impl Condition {
    pub fn new(sql: impl Into<String>, values: Vec<Value>) -> Self {
        Self { sql: sql.into(), values }
    }

    pub fn number(column: &str, value: i64) -> Self {
        Self::new(format!("{column} = {value}"), Vec::new())
    }

    /// This condition and that of the caller, from `WHERE` on.
    pub fn with(&self, query: &Query) -> (String, Vec<Value>) {
        let own = if self.sql.is_empty() { "1" } else { &self.sql };
        let theirs = query.selection.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or("1");
        // The condition of the caller comes last, because old apps close its bracket to add a `GROUP BY`.
        let sql = format!(" WHERE ({own}) AND ({theirs})");
        let given = query.arguments.iter().map(|a| Value::from(a.as_str()));
        (sql, self.values.iter().cloned().chain(given).collect())
    }
}

/// A name that can stand in a statement as it is.
fn is_plain(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Opens the file of a provider, or makes it. Its commits do not wait for the disk, because the main thread of an app asks a provider
/// too. After a power cut the last changes can be missing, but the file is whole.
pub(super) fn open_base(os: &Arc<Os>, path: &str) -> bareapk_sql::Result<Connection> {
    without_waits(Connection::open_with(Arc::new(ByPhone(os.clone())), path, Flags::default())?)
}

/// Files of the computer, and the clock of the phone for statements that ask for the time.
struct ByPhone(Arc<Os>);

impl Vfs for ByPhone {
    fn open(&self, path: &str, mode: OpenMode) -> std::io::Result<Arc<dyn File>> {
        HostFiles.open(path, mode)
    }

    fn delete(&self, path: &str) -> std::io::Result<()> {
        HostFiles.delete(path)
    }

    fn exists(&self, path: &str) -> bool {
        HostFiles.exists(path)
    }

    fn full_path(&self, path: &str) -> String {
        HostFiles.full_path(path)
    }

    fn identity(&self) -> usize {
        HostFiles.identity()
    }

    fn now(&self) -> i64 {
        self.0.wall_millis()
    }
}

fn without_waits(mut base: Connection) -> bareapk_sql::Result<Connection> {
    base.query("PRAGMA journal_mode = WAL", &[])?;
    base.query("PRAGMA synchronous = NORMAL", &[])?;
    Ok(base)
}

/// Makes tables with one commit for all of them.
pub(super) fn make_tables(base: &mut Connection, tables: &str) -> bareapk_sql::Result<()> {
    base.execute("BEGIN")?;
    base.execute(tables)?;
    base.execute("COMMIT")
}

pub(super) struct Store {
    base: Mutex<Connection>,
    /// Belongs to the thread that changes something, and says if a transaction runs.
    changing: ReentrantMutex<Cell<bool>>,
}

impl Store {
    /// Opens a file and makes the tables that it lacks. `upgrades` has the statements that lead an older file to each layout.
    /// They run for a new file too. The file keeps the number of its layout as `user_version`.
    pub fn open(env: &Env, file: &Path, tables: &str, upgrades: &[(i64, &str)]) -> Result<Self, Thrown> {
        let locale = database::locale(env)?;
        let opened = env.blocking(|| {
            let mut base = open_base(env.vm().os(), &file.to_string_lossy())?;
            database::add_functions(&mut base, env.vm(), &locale)?;
            let layout = base.query("PRAGMA user_version", &[])?[0][0].to_int();
            for (to, change) in upgrades.iter().filter(|(to, _)| *to > layout) {
                base.execute("BEGIN")?;
                base.execute(change)?;
                base.execute(&format!("PRAGMA user_version = {to}"))?;
                base.execute("COMMIT")?;
            }
            make_tables(&mut base, tables)?;
            Ok(base)
        });
        let store = |base| Self { base: Mutex::new(base), changing: ReentrantMutex::default() };
        opened.map(store).map_err(|e| failed(env, &e))
    }

    pub fn sql(&self, env: &Env, sql: &str, values: &[Value]) -> Result<Vec<Vec<Value>>, Thrown> {
        ask(env, &self.base, |base| base.query(sql, values)).map_err(|e| failed(env, &e))
    }

    /// The first row of an answer.
    pub fn first(&self, env: &Env, sql: &str, values: &[Value]) -> Result<Option<Vec<Value>>, Thrown> {
        Ok(self.sql(env, sql, values)?.into_iter().next())
    }

    /// Some columns with their names. `from` begins with the table.
    pub fn rows(
        &self,
        env: &Env,
        columns: &[&str],
        from: &str,
        values: &[Value],
    ) -> Result<Vec<Row>, Thrown> {
        let rows = self.sql(env, &format!("SELECT {} FROM {from}", columns.join(", ")), values)?;
        let named = |row: Vec<Value>| columns.iter().map(|c| (*c).to_owned()).zip(row).collect::<Vec<_>>();
        Ok(rows.into_iter().map(named).collect())
    }

    /// Runs changes that belong together as one transaction. An exception takes all of them back. A change inside of
    /// another one belongs to it. `finish` runs once at the end, and hears if everything went well.
    pub fn change<R>(
        &self,
        env: &Env,
        work: impl FnOnce() -> Result<R, Thrown>,
        finish: impl Fn(bool) -> Result<(), Thrown>,
    ) -> Result<R, Thrown> {
        let runs = env.blocking(|| self.changing.lock());
        if runs.get() {
            return work();
        }
        self.sql(env, "BEGIN IMMEDIATE", &[])?;
        runs.set(true);
        let result = work().and_then(|result| {
            finish(true)?;
            self.sql(env, "COMMIT", &[])?;
            Ok(result)
        });
        runs.set(false);
        if result.is_err() {
            // The caller hears the first reason. A transaction that is over already has nothing to take back.
            let _ = ask(env, &self.base, |base| base.query("ROLLBACK", &[]));
            finish(false)?;
        }
        result
    }

    /// If this thread is inside of [`change`](Self::change), where it sees what is not finished yet.
    pub fn is_changing(&self) -> bool {
        self.changing.is_owned_by_current_thread()
    }

    /// Answers a question to a table or view with a `Cursor`.
    pub fn select(
        &self,
        env: &Env,
        table: &str,
        own: &Condition,
        query: &Query,
        order: &str,
        limit: Option<i64>,
    ) -> Result<Ref, Thrown> {
        let (condition, values) = own.with(query);
        let order = query.order.clone().filter(|o| !o.trim().is_empty()).unwrap_or_else(|| order.to_owned());
        let query = Query { order: Some(order), limit: query.limit.or(limit), ..query.clone() };
        answer(env, &self.base, table, &condition, &values, &query)
    }

    /// Adds a row and gives its number.
    pub fn insert(&self, env: &Env, table: &str, row: &Row) -> Result<i64, Thrown> {
        if let Some((name, _)) = row.iter().find(|(n, _)| !is_plain(n)) {
            return Err(env.throw_argument(&format!("{name} is not the name of a column")));
        }
        let names: Vec<&str> = row.iter().map(|(n, _)| n.as_str()).collect();
        let marks = vec!["?"; names.len()].join(", ");
        let sql = if names.is_empty() {
            format!("INSERT INTO {table} DEFAULT VALUES")
        } else {
            format!("INSERT INTO {table} ({}) VALUES ({marks})", names.join(", "))
        };
        let values: Vec<Value> = row.iter().map(|(_, v)| v.clone()).collect();
        let result = ask(env, &self.base, |base| base.query(&sql, &values).map(|_| base.last_insert_rowid()));
        result.map_err(|e| failed(env, &e))
    }

    /// Changes a row with a number.
    pub fn update(&self, env: &Env, table: &str, id: i64, row: &Row) -> Result<(), Thrown> {
        if row.is_empty() {
            return Ok(());
        }
        if let Some((name, _)) = row.iter().find(|(n, _)| !is_plain(n)) {
            return Err(env.throw_argument(&format!("{name} is not the name of a column")));
        }
        let names: Vec<String> = row.iter().map(|(n, _)| format!("{n} = ?")).collect();
        let values: Vec<Value> = row.iter().map(|(_, v)| v.clone()).collect();
        self.sql(env, &format!("UPDATE {table} SET {} WHERE _id = {id}", names.join(", ")), &values).map(drop)
    }

    /// Numbers in a column of the rows that fit.
    pub fn numbers(
        &self,
        env: &Env,
        column: &str,
        table: &str,
        own: &Condition,
        query: &Query,
    ) -> Result<Vec<i64>, Thrown> {
        let (condition, values) = own.with(query);
        let rows = self.sql(env, &format!("SELECT DISTINCT {column} FROM {table}{condition}"), &values)?;
        Ok(rows.iter().map(|r| r[0].to_int()).collect())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    use bareapk_sql::{File, Flags, HostFiles, OpenMode, Vfs};

    use super::*;

    /// The files of the computer, with a count of the waits for the disk.
    struct Counted(Arc<AtomicUsize>);

    struct CountedFile(Arc<dyn File>, Arc<AtomicUsize>);

    impl Vfs for Counted {
        fn open(&self, path: &str, mode: OpenMode) -> std::io::Result<Arc<dyn File>> {
            Ok(Arc::new(CountedFile(HostFiles.open(path, mode)?, self.0.clone())))
        }

        fn delete(&self, path: &str) -> std::io::Result<()> {
            HostFiles.delete(path)
        }

        fn exists(&self, path: &str) -> bool {
            HostFiles.exists(path)
        }

        fn full_path(&self, path: &str) -> String {
            HostFiles.full_path(path)
        }
    }

    impl File for CountedFile {
        fn read(&self, at: u64, buffer: &mut [u8]) -> std::io::Result<usize> {
            self.0.read(at, buffer)
        }

        fn write(&self, at: u64, bytes: &[u8]) -> std::io::Result<()> {
            self.0.write(at, bytes)
        }

        fn set_len(&self, len: u64) -> std::io::Result<()> {
            self.0.set_len(len)
        }

        fn len(&self) -> std::io::Result<u64> {
            self.0.len()
        }

        fn sync(&self) -> std::io::Result<()> {
            self.1.fetch_add(1, Relaxed);
            self.0.sync()
        }
    }

    #[test]
    fn a_change_does_not_wait_for_the_disk() {
        let folder = std::env::temp_dir().join(format!("bareapk-rows-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("a.db").to_string_lossy().into_owned();
        let waits = Arc::new(AtomicUsize::new(0));
        let base = Connection::open_with(Arc::new(Counted(waits.clone())), &file, Flags::default()).unwrap();
        let mut base = without_waits(base).unwrap();
        make_tables(&mut base, "CREATE TABLE a (n INTEGER); CREATE TABLE b (n INTEGER);").unwrap();
        let before = waits.load(Relaxed);
        for n in 0..20 {
            base.query("INSERT INTO a VALUES (?)", &[Value::Int(n)]).unwrap();
        }
        assert_eq!(waits.load(Relaxed), before);
        drop(base);
        let mut again = without_waits(Connection::open(&file).unwrap()).unwrap();
        assert_eq!(again.query("SELECT count(*) FROM a", &[]).unwrap()[0][0], Value::Int(20));
        drop(again);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_collection_does_not_wait_for_a_database() {
        let Some(env) = crate::tests::runtime() else { return };
        crate::tests::others_go_on(&env, |env, slow| {
            let base = Mutex::new(Connection::open(":memory:").unwrap());
            ask(env, &base, |_| slow.wait());
        });
    }

    #[test]
    fn joins_conditions() {
        let query = Query {
            selection: Some("a=?) GROUP BY (b".into()),
            arguments: vec!["x".into()],
            ..Query::default()
        };
        let own = Condition::new("c = ?", vec![Value::Int(3)]);
        let (sql, values) = own.with(&query);
        assert_eq!(sql, " WHERE (c = ?) AND (a=?) GROUP BY (b)");
        assert_eq!(values, [Value::Int(3), Value::from("x")]);
        assert_eq!(Condition::default().with(&Query::default()).0, " WHERE (1) AND (1)");
        assert!(is_plain("data1") && !is_plain("a = 1; --") && !is_plain(""));
    }
}
