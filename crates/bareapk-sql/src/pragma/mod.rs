//! `PRAGMA`

mod lists;
mod settings;
pub(crate) mod table;

use crate::connection::Connection;
use crate::error::Result;
use crate::value::Value;

type Rows = Vec<Vec<Value>>;

/// The names of the columns that a pragma gives.
pub(crate) fn columns(name: &str, has_value: bool) -> Vec<&'static str> {
    if let Some(columns) = lists::columns(name) {
        return columns.to_vec();
    }
    match name {
        "wal_checkpoint" => vec!["busy", "log", "checkpointed"],
        "busy_timeout" => vec!["timeout"],
        "foreign_key_check" => vec!["table", "rowid", "parent", "fkid"],
        "journal_mode" | "journal_size_limit" | "wal_autocheckpoint" | "locking_mode" | "integrity_check"
        | "quick_check" | "max_page_count" | "mmap_size" | "threads" | "analysis_limit"
        | "soft_heap_limit" | "hard_heap_limit" | "secure_delete" | "freelist_count" | "page_count"
        | "data_version" => settings::own_name(name).into_iter().collect(),
        _ if has_value => Vec::new(),
        _ => settings::own_name(name).into_iter().collect(),
    }
}

/// Whether a pragma only tells something.
pub(crate) fn is_read_only(name: &str, has_value: bool) -> bool {
    lists::columns(name).is_some()
        || matches!(name, "integrity_check" | "quick_check" | "foreign_key_check")
        || !has_value && !matches!(name, "wal_checkpoint" | "incremental_vacuum" | "optimize")
}

impl Connection {
    pub(crate) fn pragma(&mut self, schema: Option<&str>, name: &str, value: Option<&str>) -> Result<Rows> {
        if lists::columns(name).is_some() {
            return self.reading(|c| lists::rows(&mut c.core, schema, name, value));
        }
        self.setting(schema, name, value)
    }
}

#[cfg(test)]
mod tests {
    use crate::Connection;

    /// The reader of a result makes room for the columns that the statement names.
    #[test]
    fn a_row_has_the_columns_that_were_named() {
        for name in super::lists::NAMES {
            for value in ["", " = 0", " = 1", " = off", "(t)"] {
                let mut connection = Connection::open(":memory:").unwrap();
                connection.execute("CREATE TABLE t(a, b); CREATE INDEX i ON t(a)").unwrap();
                let sql = format!("PRAGMA {name}{value}");
                // Some do not take every value.
                let Ok(mut statement) = connection.prepare(&sql) else { continue };
                let columns = statement.columns().len();
                let Ok(rows) = connection.rows(&mut statement, &[]) else { continue };
                assert!(rows.iter().all(|row| row.len() == columns), "{sql}: {columns} columns, {rows:?}");
            }
        }
    }
}
