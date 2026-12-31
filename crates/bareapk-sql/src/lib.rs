//! A SQL database that reads and writes SQLite 3 files.

mod analyze;
mod compile;
mod connection;
mod define;
mod error;
mod exec;
mod fts;
mod func;
mod key;
mod number;
mod parse;
mod pragma;
mod schema;
mod store;
mod value;
mod vfs;
mod virt;
mod write;

pub use connection::{Column, Connection, Flags, Interrupt, Statement};
pub use error::{Error, OnConflict, Result, code};
pub use fts::{Word, words};
pub use func::Aggregate;
pub use number::short_text;
pub use value::{Affinity, Collation, Str, Value};
pub use vfs::{File, HostFiles, OpenMode, Vfs, watch_waits};
