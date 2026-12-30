//! Errors with the numbers and texts that SQLite has, because Android makes its exceptions from them.

use std::fmt;

/// Result codes of SQLite. The lower 8 bits are the kind, the others say more.
pub mod code {
    #![allow(missing_docs)]
    pub const ERROR: i32 = 1;
    pub const INTERNAL: i32 = 2;
    pub const ABORT: i32 = 4;
    pub const BUSY: i32 = 5;
    pub const LOCKED: i32 = 6;
    pub const NOMEM: i32 = 7;
    pub const READONLY: i32 = 8;
    pub const INTERRUPT: i32 = 9;
    pub const IOERR: i32 = 10;
    pub const CORRUPT: i32 = 11;
    pub const FULL: i32 = 13;
    pub const CANTOPEN: i32 = 14;
    pub const SCHEMA: i32 = 17;
    pub const TOOBIG: i32 = 18;
    pub const CONSTRAINT: i32 = 19;
    pub const MISMATCH: i32 = 20;
    pub const MISUSE: i32 = 21;
    pub const RANGE: i32 = 25;
    pub const NOTADB: i32 = 26;

    pub const BUSY_SNAPSHOT: i32 = 5 | 2 << 8;
    pub const CONSTRAINT_CHECK: i32 = 19 | 1 << 8;
    pub const CONSTRAINT_FOREIGNKEY: i32 = 19 | 3 << 8;
    pub const CONSTRAINT_NOTNULL: i32 = 19 | 5 << 8;
    pub const CONSTRAINT_PRIMARYKEY: i32 = 19 | 6 << 8;
    pub const CONSTRAINT_TRIGGER: i32 = 19 | 7 << 8;
    pub const CONSTRAINT_UNIQUE: i32 = 19 | 8 << 8;
    pub const CONSTRAINT_ROWID: i32 = 19 | 10 << 8;
    pub const CONSTRAINT_DATATYPE: i32 = 19 | 12 << 8;
}

/// What a constraint that failed does to the statement and its transaction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum OnConflict {
    /// Undoes the statement and keeps the transaction.
    #[default]
    Abort,
    /// Undoes the whole transaction.
    Rollback,
    /// Stops the statement and keeps what it has done.
    Fail,
    /// Leaves out the row.
    Ignore,
    /// Removes the rows in the way.
    Replace,
}

/// Why a statement failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    /// One of [`code`], with its extended part.
    pub code: i32,
    /// The text, as SQLite gives it.
    pub message: String,
    pub(crate) action: OnConflict,
}

/// The result of all functions of this crate that can fail.
pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// Makes an error with a code and a text.
    pub fn new(code: i32, message: impl Into<String>) -> Error {
        Error { code, message: message.into(), action: OnConflict::Abort }
    }

    pub(crate) fn sql(message: impl Into<String>) -> Error {
        Error::new(code::ERROR, message)
    }

    pub(crate) fn corrupt() -> Error {
        Error::new(code::CORRUPT, "database disk image is malformed")
    }

    pub(crate) fn with_action(mut self, action: OnConflict) -> Error {
        self.action = action;
        self
    }

    /// The kind without the extended part.
    pub fn kind(&self) -> i32 {
        self.code & 0xff
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        match e.kind() {
            std::io::ErrorKind::StorageFull => Error::new(code::FULL, "database or disk is full"),
            _ => Error::new(code::IOERR, format!("disk I/O error: {e}")),
        }
    }
}
