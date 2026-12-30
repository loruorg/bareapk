//! Pragmas that list what a database has.

use super::Rows;
use crate::error::Result;
use crate::exec::Core;
use crate::func::Body;
use crate::parse::ast::KeyAction;
use crate::schema::{Index, IndexKey, Origin, Table, TableKind, same};
use crate::value::Value;

/// The names of the columns, or None if there is no such list.
pub(super) fn columns(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "table_info" => &["cid", "name", "type", "notnull", "dflt_value", "pk"],
        "table_xinfo" => &["cid", "name", "type", "notnull", "dflt_value", "pk", "hidden"],
        "table_list" => &["schema", "name", "type", "ncol", "wr", "strict"],
        "index_list" => &["seq", "name", "unique", "origin", "partial"],
        "index_info" => &["seqno", "cid", "name"],
        "index_xinfo" => &["seqno", "cid", "name", "desc", "coll", "key"],
        "foreign_key_list" => &["id", "seq", "table", "from", "to", "on_update", "on_delete", "match"],
        "database_list" => &["seq", "name", "file"],
        "collation_list" => &["seq", "name"],
        "function_list" => &["name", "builtin", "type", "enc", "narg", "flags"],
        "module_list" | "pragma_list" => &["name"],
        "compile_options" => &["compile_options"],
        _ => return None,
    })
}

/// What this crate has of the options with which SQLite is built.
const OPTIONS: [&str; 6] = [
    "DEFAULT_FILE_FORMAT=4",
    "ENABLE_FTS3",
    "ENABLE_FTS4",
    "ENABLE_MATH_FUNCTIONS",
    "TEMP_STORE=3",
    "THREADSAFE=2",
];

const MODULES: [&str; 4] = ["fts3", "fts4", "json_each", "json_tree"];

/// All pragmas that have a function of their own, and settings.
pub(super) const NAMES: [&str; 57] = [
    "analysis_limit",
    "application_id",
    "auto_vacuum",
    "automatic_index",
    "busy_timeout",
    "cache_size",
    "cache_spill",
    "case_sensitive_like",
    "cell_size_check",
    "checkpoint_fullfsync",
    "collation_list",
    "compile_options",
    "count_changes",
    "data_version",
    "database_list",
    "defer_foreign_keys",
    "encoding",
    "foreign_key_check",
    "foreign_key_list",
    "foreign_keys",
    "freelist_count",
    "full_column_names",
    "fullfsync",
    "function_list",
    "ignore_check_constraints",
    "incremental_vacuum",
    "index_info",
    "index_list",
    "index_xinfo",
    "integrity_check",
    "journal_mode",
    "journal_size_limit",
    "legacy_alter_table",
    "locking_mode",
    "max_page_count",
    "mmap_size",
    "module_list",
    "optimize",
    "page_count",
    "page_size",
    "pragma_list",
    "query_only",
    "quick_check",
    "recursive_triggers",
    "reverse_unordered_selects",
    "schema_version",
    "secure_delete",
    "synchronous",
    "table_info",
    "table_list",
    "table_xinfo",
    "temp_store",
    "trusted_schema",
    "user_version",
    "wal_autocheckpoint",
    "wal_checkpoint",
    "writable_schema",
];

fn action(action: KeyAction) -> Value {
    match action {
        KeyAction::Nothing => "NO ACTION",
        KeyAction::Restrict => "RESTRICT",
        KeyAction::SetNull => "SET NULL",
        KeyAction::SetDefault => "SET DEFAULT",
        KeyAction::Cascade => "CASCADE",
    }
    .into()
}

pub(super) fn rows(core: &mut Core, schema: Option<&str>, name: &str, value: Option<&str>) -> Result<Rows> {
    if let Some(schema) = schema {
        core.db(schema)?;
    }
    let wanted = value.unwrap_or_default();
    Ok(match name {
        "table_info" | "table_xinfo" => {
            let Ok((_, table)) = core.target(schema, wanted, None) else { return Ok(Vec::new()) };
            table_info(&table, name == "table_xinfo")
        }
        "table_list" => table_list(core, schema, value)?,
        "index_list" => match core.find_table(schema, wanted, None) {
            Some((_, table)) => index_list(&table),
            None => Vec::new(),
        },
        "index_info" | "index_xinfo" => {
            let places = (0..core.dbs.len()).filter(|i| schema.is_none_or(|s| same(s, &core.dbs[*i].name)));
            let found = places.into_iter().find_map(|i| core.dbs[i].schema.index(wanted));
            match found {
                Some((table, index)) => index_info(table, index, name == "index_xinfo"),
                // For a table without row numbers its name is also that of the index with the rows.
                None => match core.find_table(schema, wanted, None).filter(|(_, t)| t.without_rowid) {
                    Some((_, table)) => table
                        .primary()
                        .map(|p| index_info(&table, p, name == "index_xinfo"))
                        .unwrap_or_default(),
                    None => Vec::new(),
                },
            }
        }
        "foreign_key_list" => match core.find_table(schema, wanted, None) {
            Some((_, table)) => foreign_keys(&table),
            None => Vec::new(),
        },
        "database_list" => {
            let all = core.dbs.iter().enumerate();
            all.filter(|(i, d)| *i != 1 || !d.schema.tables.values().all(|t| t.root == 1))
                .map(|(i, d)| vec![Value::Int(i as i64), d.name.as_str().into(), d.pager.path().into()])
                .collect()
        }
        "collation_list" => {
            let mut names: Vec<String> =
                core.functions.collations.values().map(|c| c.name().to_owned()).collect();
            names.sort();
            names.extend(["RTRIM", "NOCASE", "BINARY"].map(str::to_owned));
            names.into_iter().enumerate().map(|(i, n)| vec![Value::Int(i as i64), n.into()]).collect()
        }
        "function_list" => {
            let mut all: Vec<_> = core.functions.all().collect();
            all.sort_by(|a, b| a.name.cmp(&b.name));
            all.into_iter()
                .map(|f| {
                    let kind = match f.body {
                        Body::Scalar(_) => "s",
                        Body::Aggregate(_) | Body::Window(_) => "w",
                    };
                    let count = f.most.filter(|m| *m == f.least).map_or(-1, |m| m as i64);
                    let flags = if f.deterministic { 2048 } else { 0 };
                    vec![
                        f.name.as_str().into(),
                        Value::Int(1),
                        kind.into(),
                        "utf8".into(),
                        Value::Int(count),
                        Value::Int(flags),
                    ]
                })
                .collect()
        }
        "module_list" => MODULES.iter().map(|m| vec![(*m).into()]).collect(),
        "pragma_list" => NAMES.iter().map(|n| vec![(*n).into()]).collect(),
        "compile_options" => OPTIONS.iter().map(|o| vec![(*o).into()]).collect(),
        _ => Vec::new(),
    })
}

fn table_info(table: &Table, all: bool) -> Rows {
    let mut out = Vec::with_capacity(table.columns.len());
    for (i, column) in table.columns.iter().enumerate() {
        let hidden = match &column.generated {
            Some((_, false)) => 2,
            Some((_, true)) => 3,
            None => i64::from(column.hidden),
        };
        if !all && hidden != 0 {
            continue;
        }
        let default = column.default.as_ref().map(|(_, text)| text.clone());
        let mut row = vec![
            Value::Int(i as i64),
            column.name.as_str().into(),
            column.type_name.as_str().into(),
            column.not_null.is_some().into(),
            default.into(),
            Value::Int(column.key as i64),
        ];
        if all {
            row.push(Value::Int(hidden));
        }
        out.push(row);
    }
    out
}

fn table_list(core: &Core, schema: Option<&str>, name: Option<&str>) -> Result<Rows> {
    let mut out = Vec::new();
    for (i, db) in core.dbs.iter().enumerate() {
        if schema.is_some_and(|s| !same(s, &db.name)) {
            continue;
        }
        let mut all: Vec<_> = db.schema.tables.values().collect();
        all.sort_by(|a, b| b.name.cmp(&a.name));
        for table in all {
            if name.is_some_and(|n| !same(n, &table.name)) {
                continue;
            }
            let kind = match table.kind {
                TableKind::Table => "table",
                TableKind::View(_) => "view",
                TableKind::Virtual(_) => "virtual",
            };
            let count =
                if table.is_view() { core.view_columns(i, table)?.len() } else { table.columns.len() };
            let shown = match table.name.as_str() {
                "sqlite_master" => "sqlite_schema",
                "sqlite_temp_master" => "sqlite_temp_schema",
                other => other,
            };
            out.push(vec![
                db.name.as_str().into(),
                shown.into(),
                kind.into(),
                Value::Int(count as i64),
                table.without_rowid.into(),
                table.strict.into(),
            ]);
        }
    }
    Ok(out)
}

fn index_list(table: &Table) -> Rows {
    // The newest is first.
    let all = table.indexes.iter().rev().enumerate();
    all.map(|(i, index)| {
        let origin = match index.origin {
            Origin::Create => "c",
            Origin::Unique => "u",
            Origin::PrimaryKey => "pk",
        };
        vec![
            Value::Int(i as i64),
            index.name.as_str().into(),
            index.unique.into(),
            origin.into(),
            index.filter.is_some().into(),
        ]
    })
    .collect()
}

fn index_info(table: &Table, index: &Index, all: bool) -> Rows {
    let mut out = Vec::new();
    let extra = if all { &index.extra[..] } else { &[] };
    for (i, term) in index.terms.iter().chain(extra).enumerate() {
        let (number, name) = match &term.key {
            IndexKey::Column(c) if table.rowid_column == Some(*c) => {
                (*c as i64, Some(table.columns[*c].name.clone()))
            }
            IndexKey::Column(c) => (*c as i64, Some(table.columns[*c].name.clone())),
            IndexKey::Expr(_) => (-2, None),
        };
        let mut row = vec![Value::Int(i as i64), Value::Int(number), name.into()];
        if all {
            row.extend([
                term.descending.into(),
                term.collation.as_str().into(),
                (i < index.terms.len()).into(),
            ]);
        }
        out.push(row);
    }
    if all && table.has_rowid() {
        let place = Value::Int(out.len() as i64);
        out.push(vec![place, Value::Int(-1), Value::Null, Value::Int(0), "BINARY".into(), Value::Int(0)]);
    }
    out
}

fn foreign_keys(table: &Table) -> Rows {
    let mut out = Vec::new();
    for (id, key) in table.foreign_keys.iter().rev().enumerate() {
        for (i, column) in key.columns.iter().enumerate() {
            out.push(vec![
                Value::Int(id as i64),
                Value::Int(i as i64),
                key.table.as_str().into(),
                column.as_str().into(),
                key.parent_columns.get(i).cloned().into(),
                action(key.on_update),
                action(key.on_delete),
                "NONE".into(),
            ]);
        }
    }
    out
}
