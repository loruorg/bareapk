//! Errors of the database as exceptions of Android.

use bareapk_sql::{Error, code};
use bareapk_vm::{Env, Thrown};

/// The names of the result codes, for the text of an exception.
const NAMES: [(i32, &str); 44] = [
    (0, "OK"),
    (1, "ERROR"),
    (2, "INTERNAL"),
    (3, "PERM"),
    (4, "ABORT"),
    (5, "BUSY"),
    (6, "LOCKED"),
    (7, "NOMEM"),
    (8, "READONLY"),
    (9, "INTERRUPT"),
    (10, "IOERR"),
    (11, "CORRUPT"),
    (12, "NOTFOUND"),
    (13, "FULL"),
    (14, "CANTOPEN"),
    (15, "PROTOCOL"),
    (16, "EMPTY"),
    (17, "SCHEMA"),
    (18, "TOOBIG"),
    (19, "CONSTRAINT"),
    (20, "MISMATCH"),
    (21, "MISUSE"),
    (22, "NOLFS"),
    (23, "AUTH"),
    (24, "FORMAT"),
    (25, "RANGE"),
    (26, "NOTADB"),
    (27, "NOTICE"),
    (28, "WARNING"),
    (100, "ROW"),
    (101, "DONE"),
    (261, "BUSY_RECOVERY"),
    (275, "CONSTRAINT_CHECK"),
    (517, "BUSY_SNAPSHOT"),
    (531, "CONSTRAINT_COMMITHOOK"),
    (787, "CONSTRAINT_FOREIGNKEY"),
    (1043, "CONSTRAINT_FUNCTION"),
    (1299, "CONSTRAINT_NOTNULL"),
    (1555, "CONSTRAINT_PRIMARYKEY"),
    (1811, "CONSTRAINT_TRIGGER"),
    (2067, "CONSTRAINT_UNIQUE"),
    (2323, "CONSTRAINT_VTAB"),
    (2579, "CONSTRAINT_ROWID"),
    (3091, "CONSTRAINT_DATATYPE"),
];

/// A query that must have a row has none.
const DONE: i32 = 101;

fn class_of(code: i32) -> &'static str {
    match code & 0xff {
        code::IOERR => "android/database/sqlite/SQLiteDiskIOException",
        // A file in an unknown format counts as a broken one.
        code::CORRUPT | code::NOTADB => "android/database/sqlite/SQLiteDatabaseCorruptException",
        code::CONSTRAINT => "android/database/sqlite/SQLiteConstraintException",
        code::ABORT => "android/database/sqlite/SQLiteAbortException",
        DONE => "android/database/sqlite/SQLiteDoneException",
        code::FULL => "android/database/sqlite/SQLiteFullException",
        code::MISUSE => "android/database/sqlite/SQLiteMisuseException",
        code::BUSY => "android/database/sqlite/SQLiteDatabaseLockedException",
        code::LOCKED => "android/database/sqlite/SQLiteTableLockedException",
        code::READONLY => "android/database/sqlite/SQLiteReadOnlyDatabaseException",
        code::CANTOPEN => "android/database/sqlite/SQLiteCantOpenDatabaseException",
        code::TOOBIG => "android/database/sqlite/SQLiteBlobTooBigException",
        code::RANGE => "android/database/sqlite/SQLiteBindOrColumnIndexOutOfRangeException",
        code::NOMEM => "android/database/sqlite/SQLiteOutOfMemoryException",
        code::MISMATCH => "android/database/sqlite/SQLiteDatatypeMismatchException",
        code::INTERRUPT => "android/os/OperationCanceledException",
        _ => "android/database/sqlite/SQLiteException",
    }
}

fn code_text(code: i32) -> String {
    match NAMES.iter().find(|(own, _)| *own == code) {
        Some((_, name)) => format!("{code} SQLITE_{name}"),
        None => code.to_string(),
    }
}

/// The exception for an error of the database, with more text after it.
pub(super) fn throw(env: &Env, error: &Error, more: &str) -> Thrown {
    let more = if more.is_empty() { String::new() } else { format!(": {more}") };
    let text = format!("{} (code {}){more}", error.message, code_text(error.code));
    env.throw(class_of(error.code), &text)
}

/// The exception for something that is no error of the database itself.
pub(super) fn throw_text(env: &Env, text: &str) -> Thrown {
    throw(env, &Error::new(0, "unknown error"), text)
}

/// The exception for a query without a row.
pub(super) fn throw_done(env: &Env) -> Thrown {
    match env.new_object(class_of(DONE), "()V", ()) {
        Ok(exception) => env.throw_object(exception),
        Err(thrown) => thrown,
    }
}

/// The exception for a row that no window can hold.
pub(super) fn throw_too_big(env: &Env, text: &str) -> Thrown {
    env.throw(class_of(code::TOOBIG), text)
}
