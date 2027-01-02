//! `SQLiteConnection`

use std::sync::{Arc, Weak};
use std::time::Duration;

use bareapk_os::Fd;
use bareapk_sql::{Aggregate, Connection, Error, Flags, Interrupt, OpenMode, Statement, Value, code};
use bareapk_vm::{Env, Global, Peer, Ref, Registry, Thrown, Vm};
use parking_lot::Mutex;

use super::errors::{throw, throw_done, throw_text, throw_too_big};
use super::files::DeviceFiles;
use super::window::{Window, bytes_of};
use super::{collations, errors};
use crate::session::session;

/// Constants of `SQLiteDatabase`.
const OPEN_READONLY: i32 = 1;
const CREATE_IF_NECESSARY: i32 = 0x1000_0000;
/// How long statements wait for another connection.
const BUSY: Duration = Duration::from_millis(2500);
/// Android makes files that shrink by themselves.
const AUTO_VACUUM: u8 = 1;
/// A locked database is tried again so often.
const RETRIES: usize = 50;

/// The Rust side of a connection.
struct Database {
    connection: Arc<Mutex<Connection>>,
    interrupt: Interrupt,
    loaded: collations::Loaded,
}

/// All open connections, each with what stops its statement.
#[derive(Default)]
struct Connections(Mutex<Vec<(Weak<Mutex<Connection>>, Interrupt)>>);

/// Drops what the connections keep to save reading. Gives the bytes. Those that work at this moment are left out.
pub(crate) fn release_memory(vm: &Vm) -> usize {
    let connections = vm.extension::<Connections>();
    let mut all = connections.0.lock();
    all.retain(|(c, _)| c.strong_count() > 0);
    let release = |c: Arc<Mutex<Connection>>| c.try_lock().map_or(0, |mut c| c.release_memory());
    all.iter().filter_map(|(c, _)| c.upgrade()).map(release).sum()
}

/// Undoes what the app was changing when its process ended, and lets other processes have its databases.
pub(crate) fn abandon(vm: &Vm) {
    let Some(connections) = vm.known_extension::<Connections>() else { return };
    let all: Vec<_> = {
        let all = connections.0.lock();
        // A statement that waits or works would keep its thread from its end.
        all.iter().for_each(|(_, interrupt)| interrupt.set());
        all.iter().filter_map(|(connection, _)| connection.upgrade()).collect()
    };
    for connection in all {
        if let Some(mut connection) = connection.try_lock_for(BUSY) {
            connection.abandon();
        }
    }
}

/// The Rust side of a prepared statement.
struct Prepared {
    statement: Mutex<Statement>,
    params: Mutex<Vec<Value>>,
}

type Db = Peer<Database>;
/// A text without a statement is null.
type Stmt = Option<Peer<Prepared>>;

/// The language in which texts are compared.
pub(crate) fn locale(env: &Env) -> Result<String, Thrown> {
    let locale = env.call_static::<Ref>("java/util/Locale", "getDefault", "()Ljava/util/Locale;", ())?;
    let tag = env.call::<Ref>(locale, "toLanguageTag", "()Ljava/lang/String;", ())?;
    env.string(tag)
}

fn open(
    env: &Env,
    path: String,
    flags: i32,
    _label: String,
    _trace: bool,
    _profile: bool,
    _lookaside_size: i32,
    _lookaside_count: i32,
) -> Result<Db, Thrown> {
    let mode = if flags & CREATE_IF_NECESSARY != 0 {
        OpenMode::Create
    } else if flags & OPEN_READONLY != 0 {
        OpenMode::Read
    } else {
        OpenMode::Write
    };
    // A path below `/proc` means something else in each process.
    let os = if path.starts_with("/proc/") { env.vm().os().clone() } else { session(env).databases.clone() };
    let files = Arc::new(DeviceFiles { os, vm: Arc::downgrade(env.vm()) });
    let locale = locale(env)?;
    let opened = env.blocking(|| {
        let mut connection = Connection::open_with(files, &path, Flags { mode, auto_vacuum: AUTO_VACUUM })?;
        connection.set_busy_timeout(BUSY);
        let loaded = collations::register(&mut connection, env.vm(), &locale)?;
        Ok::<_, Error>((connection, loaded))
    });
    let (connection, loaded) = opened.map_err(|e| {
        let unknown = Error::new(e.code, "unknown error");
        throw(env, &unknown, "Could not open database")
    })?;
    if mode != OpenMode::Read && connection.is_read_only() {
        let none = Error::new(0, "not an error");
        return Err(throw(env, &none, "Could not open the database in read/write mode."));
    }
    let interrupt = connection.interrupt();
    let connection = Arc::new(Mutex::new(connection));
    let connections = env.vm().extension::<Connections>();
    connections.0.lock().push((Arc::downgrade(&connection), interrupt.clone()));
    Ok(Peer::new(env, Database { connection, interrupt, loaded }))
}

/// Gives a function of the app to the database.
fn add_function(env: &Env, db: Db, name: String, function: Ref) {
    let (function, vm) = (env.global(function), Arc::downgrade(env.vm()));
    db.connection.lock().add_function(&name, Some(1), false, move |args| {
        let arg = args[0].to_text().text().into_owned();
        let arg = (!args[0].is_null()).then_some(arg);
        call_operator(&vm, &function, "(Ljava/lang/Object;)Ljava/lang/Object;", &[arg], "scalar")
    });
}

/// Calls `apply` of a `UnaryOperator` or a `BinaryOperator` with texts.
fn call_operator(
    vm: &std::sync::Weak<bareapk_vm::Vm>,
    function: &Global,
    descriptor: &str,
    args: &[Option<String>],
    kind: &str,
) -> bareapk_sql::Result<Value> {
    let failed = || Error::new(code::ERROR, format!("Exception thrown by custom {kind} function"));
    let vm = vm.upgrade().ok_or_else(failed)?;
    let env = vm.current().ok_or_else(failed)?;
    env.managed(|| {
        let result = (|| {
            let texts = env.ref_vec();
            for arg in args {
                texts.push(crate::java::text(env, arg.as_deref())?);
            }
            let first = texts.get(0).unwrap_or(Ref::NULL);
            let result = match texts.get(1) {
                Some(second) => env.call::<Ref>(function.get(env), "apply", descriptor, (first, second))?,
                None => env.call::<Ref>(function.get(env), "apply", descriptor, (first,))?,
            };
            if result.is_null() { Ok(Value::Null) } else { env.string(result).map(Value::from) }
        })();
        env.ignore(result).ok_or_else(failed)
    })
}

/// A function over many rows: each value is joined with the result of those before it.
struct Reduce {
    vm: std::sync::Weak<bareapk_vm::Vm>,
    function: Arc<Global>,
    result: Option<Value>,
}

impl Aggregate for Reduce {
    fn step(&mut self, args: &[Value]) -> bareapk_sql::Result<()> {
        let text = |v: &Value| (!v.is_null()).then(|| v.to_text().text().into_owned());
        self.result = Some(match &self.result {
            // The first value is the start.
            None | Some(Value::Null) => text(&args[0]).into(),
            Some(before) => {
                let descriptor = "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;";
                call_operator(
                    &self.vm,
                    &self.function,
                    descriptor,
                    &[text(before), text(&args[0])],
                    "aggregate",
                )?
            }
        });
        Ok(())
    }

    fn value(&self) -> bareapk_sql::Result<Value> {
        Ok(self.result.clone().unwrap_or_default())
    }
}

fn add_aggregate(env: &Env, db: Db, name: String, function: Ref) {
    let (function, vm) = (Arc::new(env.global(function)), Arc::downgrade(env.vm()));
    db.connection.lock().add_aggregate(&name, Some(1), move || {
        Box::new(Reduce { vm: vm.clone(), function: function.clone(), result: None })
    });
}

fn add_collators(env: &Env, db: Db, locale: String) -> Result<(), Thrown> {
    let result = collations::localized(&mut db.connection.lock(), &locale);
    result.map_err(|e| throw(env, &e, ""))
}

fn prepare(env: &Env, db: Db, sql: String) -> Result<i64, Thrown> {
    let result = env.blocking(|| db.connection.lock().prepare_first(&sql));
    match result {
        Ok((Some(statement), _)) => {
            let params = vec![Value::Null; statement.param_count()];
            let own = Prepared { statement: Mutex::new(statement), params: Mutex::new(params) };
            Ok(Peer::new(env, own).raw())
        }
        Ok((None, _)) => Ok(0),
        Err(e) => Err(errors::throw(env, &e, &format!(", while compiling: {sql}"))),
    }
}

fn bind(env: &Env, statement: Stmt, index: i32, value: Value) -> Result<(), Thrown> {
    let place = usize::try_from(index).ok().and_then(|i| i.checked_sub(1));
    let bound = statement.as_ref().is_some_and(|s| {
        let mut params = s.params.lock();
        let slot = place.and_then(|p| params.get_mut(p));
        slot.map(|slot| *slot = value).is_some()
    });
    if bound {
        return Ok(());
    }
    Err(throw(env, &Error::new(code::RANGE, "column index out of range"), ""))
}

/// Runs a statement and gives its rows to `each`. The thread touches no objects meanwhile.
fn run(
    env: &Env,
    db: &Db,
    statement: &Stmt,
    mut each: impl FnMut(&[Value]) -> bareapk_sql::Result<bool>,
) -> Result<(), Thrown> {
    let Some(statement) = statement else {
        // The bytes of a text with only blanks are no statement, and SQLite has no text for that.
        return Err(throw(env, &Error::new(0, "not an error"), ""));
    };
    let result = env.blocking(|| {
        let params = statement.params.lock().clone();
        let mut connection = db.connection.lock();
        connection.run(&mut statement.statement.lock(), &params, &mut each)?;
        collations::add_loaded(&mut connection, &db.loaded)
    });
    result.map_err(|e| throw(env, &e, ""))
}

/// Runs a statement that must not have a result.
fn run_plain(env: &Env, db: &Db, statement: &Stmt, is_pragma: bool) -> Result<(), Thrown> {
    let mut has_row = false;
    run(env, db, statement, |_| {
        has_row = true;
        Ok(is_pragma)
    })?;
    if has_row && !is_pragma {
        let text = "Queries can be performed using SQLiteDatabase query or rawQuery methods only.";
        return Err(throw_text(env, text));
    }
    Ok(())
}

/// The first value of the first row. The query must have one.
fn first_value(env: &Env, db: &Db, statement: &Stmt) -> Result<Value, Thrown> {
    let mut first = None;
    run(env, db, statement, |row| {
        first = Some(row.first().cloned().unwrap_or_default());
        Ok(false)
    })?;
    first.ok_or_else(|| throw_done(env))
}

fn for_string(env: &Env, db: Db, statement: Stmt) -> Result<Option<String>, Thrown> {
    let value = first_value(env, &db, &statement)?;
    Ok((!value.is_null()).then(|| value.to_text().text().into_owned()))
}

fn for_changes(env: &Env, db: Db, statement: Stmt) -> Result<i32, Thrown> {
    run_plain(env, &db, &statement, false)?;
    Ok(db.connection.lock().changes() as i32)
}

fn for_rowid(env: &Env, db: Db, statement: Stmt) -> Result<i64, Thrown> {
    run_plain(env, &db, &statement, false)?;
    let connection = db.connection.lock();
    Ok(if connection.changes() > 0 { connection.last_insert_rowid() } else { -1 })
}

/// The bytes of a value in memory that a descriptor names.
fn for_descriptor(env: &Env, db: Db, statement: Stmt) -> Result<Fd, Thrown> {
    let value = first_value(env, &db, &statement)?;
    if value.is_null() {
        return Ok(-1);
    }
    let made = env.vm().os().ashmem_with("SQLiteBlob", value.to_text().bytes());
    made.map_err(|error| env.throw_io(error.message()))
}

/// Fills a window with rows from `start` on, so that `required` is in it. Gives the first row in the window and how many
/// rows there are.
fn for_window(
    env: &Env,
    db: Db,
    statement: Stmt,
    window: Peer<Window>,
    start: i32,
    required: i32,
    count_all: bool,
) -> Result<i64, Thrown> {
    let columns = statement.as_ref().map_or(0, |s| s.statement.lock().columns().len());
    let (mut start, mut total, mut added, mut is_full) = (start, 0i32, 0i32, false);
    for retry in 0.. {
        window.clear();
        window.set_columns(columns);
        (total, added, is_full) = (0, 0, false);
        let result = run(env, &db, &statement, |row| {
            total += 1;
            if start >= total || is_full {
                return Ok(count_all || !is_full);
            }
            let mut fits = window.push(row);
            if !fits && added > 0 && start + added <= required {
                // The window is full before the row that is wanted, so it starts again here.
                window.clear();
                window.set_columns(columns);
                start += added;
                added = 0;
                fits = window.push(row);
            }
            if fits {
                added += 1;
            } else {
                is_full = true;
            }
            Ok(count_all || !is_full)
        });
        match result {
            Err(thrown) if is_locked(env) && retry < RETRIES && total == 0 => {
                env.catch(thrown);
                env.blocking(|| std::thread::sleep(Duration::from_millis(1)));
            }
            other => {
                other?;
                break;
            }
        }
    }
    let _ = is_full;
    if total > 0 && added == 0 && start < total {
        let text = format!("Row too big to fit into CursorWindow requiredPos={required}, totalRows={total}");
        return Err(throw_too_big(env, &text));
    }
    Ok(i64::from(start) << 32 | i64::from(total))
}

/// Whether the exception that was thrown says that another connection has the database.
fn is_locked(env: &Env) -> bool {
    let exception = env.exception();
    let class = "android/database/sqlite/SQLiteDatabaseLockedException";
    !exception.is_null() && env.find_class(class).is_ok_and(|c| env.is_instance(exception, c))
}

pub(super) fn register(reg: &mut Registry) {
    let mut class = reg.class("android/database/sqlite/SQLiteConnection");
    class
        .method("nativeOpen", "(Ljava/lang/String;ILjava/lang/String;ZZII)J", open)
        .method("nativeClose", "(J)V", |env: &Env, db: Db| env.blocking(|| db.free()))
        .method(
            "nativeRegisterCustomScalarFunction",
            "(JLjava/lang/String;Ljava/util/function/UnaryOperator;)V",
            add_function,
        )
        .method(
            "nativeRegisterCustomAggregateFunction",
            "(JLjava/lang/String;Ljava/util/function/BinaryOperator;)V",
            add_aggregate,
        )
        .method("nativeRegisterLocalizedCollators", "(JLjava/lang/String;)V", add_collators)
        .method("nativePrepareStatement", "(JLjava/lang/String;)J", prepare)
        .method("nativeFinalizeStatement", "(JJ)V", |_: &Env, _: Db, s: Stmt| {
            s.into_iter().for_each(Peer::free)
        })
        .method("nativeGetParameterCount", "(JJ)I", |_: &Env, _: Db, s: Stmt| {
            s.map_or(0, |s| s.params.lock().len() as i32)
        })
        .method("nativeIsReadOnly", "(JJ)Z", |_: &Env, _: Db, s: Stmt| {
            s.is_none_or(|s| s.statement.lock().is_read_only())
        })
        .method("nativeGetColumnCount", "(JJ)I", |_: &Env, _: Db, s: Stmt| {
            s.map_or(0, |s| s.statement.lock().columns().len() as i32)
        })
        .method("nativeGetColumnName", "(JJI)Ljava/lang/String;", |_: &Env, _: Db, s: Stmt, index: i32| {
            let index = usize::try_from(index).ok()?;
            s?.statement.lock().columns().get(index).map(|c| c.name.clone())
        })
        .method("nativeBindNull", "(JJI)V", |env: &Env, _: Db, s: Stmt, i: i32| bind(env, s, i, Value::Null))
        .method("nativeBindLong", "(JJIJ)V", |env: &Env, _: Db, s: Stmt, i: i32, v: i64| {
            bind(env, s, i, v.into())
        })
        .method("nativeBindDouble", "(JJID)V", |env: &Env, _: Db, s: Stmt, i: i32, v: f64| {
            bind(env, s, i, v.into())
        })
        .method(
            "nativeBindString",
            "(JJILjava/lang/String;)V",
            |env: &Env, _: Db, s: Stmt, i: i32, v: String| bind(env, s, i, v.into()),
        )
        .method("nativeBindBlob", "(JJI[B)V", |env: &Env, _: Db, s: Stmt, i: i32, v: Ref| {
            bind(env, s, i, Value::Blob(bytes_of(env, v)?.into()))
        })
        .method("nativeResetStatementAndClearBindings", "(JJ)V", |_: &Env, _: Db, s: Stmt| {
            s.into_iter().for_each(|s| s.params.lock().fill(Value::Null));
        })
        .method("nativeExecute", "(JJZ)V", |env: &Env, db: Db, s: Stmt, is_pragma: bool| {
            run_plain(env, &db, &s, is_pragma)
        })
        .method("nativeExecuteForLong", "(JJ)J", |env: &Env, db: Db, s: Stmt| {
            first_value(env, &db, &s).map(|v| v.to_int())
        })
        .method("nativeExecuteForString", "(JJ)Ljava/lang/String;", for_string)
        .method("nativeExecuteForBlobFileDescriptor", "(JJ)I", for_descriptor)
        .method("nativeExecuteForChangedRowCount", "(JJ)I", for_changes)
        .method("nativeExecuteForLastInsertedRowId", "(JJ)J", for_rowid)
        .method("nativeExecuteForCursorWindow", "(JJJIIZ)J", for_window)
        // There is no special memory for small values.
        .method("nativeGetDbLookaside", "(J)I", |_: &Env, _: Db| 0i32)
        .method("nativeCancel", "(J)V", |_: &Env, db: Db| db.interrupt.set())
        .method("nativeResetCancel", "(JZ)V", |_: &Env, db: Db, _cancelable: bool| db.interrupt.clear());
}
