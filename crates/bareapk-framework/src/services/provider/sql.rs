//! Providers whose data is in a database: questions of apps become statements.

use std::borrow::Cow;

use bareapk_sql::{Connection, Value};
use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::Mutex;

use super::Query;
use crate::java;

pub(super) fn failed(env: &Env, error: bareapk_sql::Error) -> Thrown {
    env.throw("java/lang/IllegalArgumentException", &format!("the database refuses: {}", error.message))
}

/// `ContentValues` as names and values.
pub(super) fn values_of(env: &Env, values: Ref) -> Result<Vec<(String, Value)>, Thrown> {
    let mut out = Vec::new();
    if values.is_null() {
        return Ok(out);
    }
    let keys: Ref = env.call(values, "keySet", "()Ljava/util/Set;", ())?;
    let keys = env.new_object("java/util/ArrayList", "(Ljava/util/Collection;)V", (keys,))?;
    java::for_each(env, keys, |key| {
        let value: Ref = env.call(values, "get", "(Ljava/lang/String;)Ljava/lang/Object;", (key,))?;
        let text = java::string(env, value)?;
        let value = match text {
            None => Value::Null,
            Some(t) if t == "true" || t == "false" => Value::Int(i64::from(t == "true")),
            Some(t) => t.parse().map_or_else(|_| Value::from(t.as_str()), Value::Int),
        };
        out.push((env.string(key)?.to_lowercase(), value));
        Ok(())
    })?;
    Ok(out)
}

pub(super) fn text_value<'a>(values: &'a [(String, Value)], name: &str) -> Option<Cow<'a, str>> {
    let value = &values.iter().find(|(n, _)| n == name)?.1;
    (!matches!(value, Value::Null)).then(|| value.to_text().text().into_owned().into())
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
            other => env.new_string(&other.to_text().text()),
        })?;
        env.call::<()>(cursor, "addRow", "([Ljava/lang/Object;)V", (cells,))?;
    }
    Ok(cursor)
}

/// The rows of a table or view as a `Cursor`. `condition` begins with ` WHERE`.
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
    let mut sql = format!("SELECT {columns} FROM {table}{condition}");
    if let Some(order) = query.order.as_deref().filter(|o| !o.trim().is_empty()) {
        sql += &format!(" ORDER BY {order}");
    }
    if let Some(limit) = query.limit {
        sql += &format!(" LIMIT {limit} OFFSET {}", query.offset.unwrap_or(0));
    }
    let result = {
        let mut base = base.lock();
        base.prepare(&sql).and_then(|mut statement| {
            let rows = base.rows(&mut statement, values)?;
            Ok((statement.columns().iter().map(|c| c.name.clone()).collect::<Vec<_>>(), rows))
        })
    };
    let (names, rows) = result.map_err(|e| failed(env, e))?;
    cursor(env, &names, rows)
}
