//! What a pragma without a value tells about a setting. Statements and tables such as `pragma_user_version` both ask here.

use super::settings::{number, truth};
use crate::error::Result;
use crate::exec::Core;
use crate::store::pager::header;
use crate::store::u32_at;
use crate::value::Value;

/// Whether the answer is in the file, so that the file must be open for reading.
pub(super) fn is_in_file(name: &str) -> bool {
    matches!(
        name,
        "user_version"
            | "application_id"
            | "schema_version"
            | "freelist_count"
            | "page_count"
            | "max_page_count"
            | "auto_vacuum"
            | "data_version"
            | "journal_mode"
            | "encoding"
    )
}

/// Whether the setting is also a table. SQLite leaves these out.
pub(super) fn is_table(name: &str) -> bool {
    super::settings::own_name(name).is_some()
        && !matches!(
            name,
            "case_sensitive_like"
                | "incremental_vacuum"
                | "mmap_size"
                | "wal_autocheckpoint"
                | "wal_checkpoint"
        )
}

/// None for a pragma that is no such setting.
pub(super) fn read(core: &mut Core, schema: Option<&str>, name: &str) -> Result<Option<Value>> {
    let db = schema.map_or(Ok(0), |s| core.db(s))?;
    let settings = &core.settings;
    Ok(Some(match name {
        "user_version" => header_value(core, db, header::USER_VERSION)?,
        "application_id" => header_value(core, db, header::APPLICATION)?,
        "schema_version" => header_value(core, db, header::SCHEMA_COOKIE)?,
        "freelist_count" => header_value(core, db, header::FREE_COUNT)?,
        "foreign_keys" => settings.foreign_keys.into(),
        "defer_foreign_keys" => settings.defer_foreign_keys.into(),
        "ignore_check_constraints" => settings.ignore_checks.into(),
        "recursive_triggers" => settings.recursive_triggers.into(),
        "query_only" => settings.query_only.into(),
        "legacy_alter_table" => settings.legacy_alter.into(),
        "writable_schema" => settings.writable_schema.into(),
        "count_changes" => settings.count_changes.into(),
        "reverse_unordered_selects" => settings.reverse_unordered.into(),
        "synchronous" => i64::from(core.dbs[db].pager.sync).into(),
        "page_size" => (core.dbs[db].pager.known_page_size()? as i64).into(),
        "page_count" => i64::from(core.dbs[db].pager.count()).into(),
        "max_page_count" => i64::from(core.dbs[db].pager.max_pages()).into(),
        "cache_size" => core.dbs[db].pager.cache_setting.into(),
        "encoding" => core.dbs[0].encoding.name().into(),
        "auto_vacuum" => i64::from(core.dbs[db].pager.auto_vacuum).into(),
        "wal_autocheckpoint" => i64::from(core.dbs[db].pager.auto_checkpoint).into(),
        "busy_timeout" => (core.dbs[db].pager.busy.as_millis() as i64).into(),
        "data_version" => core.dbs[db].pager.data_version.into(),
        "journal_mode" => core.dbs[db].pager.mode.name().into(),
        // One process has the file, so the lock is always there and nobody sees a difference.
        "locking_mode" => "normal".into(),
        "temp_store" => 2_i64.into(),
        "journal_size_limit" => (-1_i64).into(),
        "secure_delete"
        | "mmap_size"
        | "threads"
        | "soft_heap_limit"
        | "hard_heap_limit"
        | "analysis_limit"
        | "cell_size_check"
        | "fullfsync"
        | "checkpoint_fullfsync"
        | "full_column_names" => 0_i64.into(),
        "automatic_index" | "trusted_schema" | "short_column_names" => 1_i64.into(),
        "cache_spill" => 2000_i64.into(),
        _ => return Ok(None),
    }))
}

/// What a pragma with a value tells. None when it says nothing.
pub(super) fn answer(name: &str, value: &str) -> Option<Value> {
    Some(match name {
        "locking_mode" if value.eq_ignore_ascii_case("exclusive") => "exclusive".into(),
        "journal_size_limit" => number(value).into(),
        "secure_delete" => truth(value).into(),
        _ => return None,
    })
}

/// A number in the header of the file.
fn header_value(core: &mut Core, db: usize, at: usize) -> Result<Value> {
    let pager = &mut core.dbs[db].pager;
    if pager.count() == 0 {
        return Ok(Value::Int(0));
    }
    Ok(Value::Int(i64::from(u32_at(&pager.page(1)?, at) as i32)))
}
