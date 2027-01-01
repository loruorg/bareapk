//! `android.database`: SQLite connections and cursor windows.

mod collations;
mod connection;
mod errors;
mod files;
mod window;

use std::sync::Arc;

use bareapk_sql::Connection;
use bareapk_vm::{Env, Ref, Registry, Vm};
pub(crate) use connection::{abandon, locale, release_memory};

/// Gives a database of the system the functions and orders that apps use in questions to it.
pub(crate) fn add_functions(
    connection: &mut Connection,
    vm: &Arc<Vm>,
    locale: &str,
) -> bareapk_sql::Result<()> {
    collations::register(connection, vm, locale)?;
    collations::localized(connection, locale)
}

pub(super) fn register(reg: &mut Registry) {
    connection::register(reg);
    window::register(reg);
    reg.class("android/database/sqlite/SQLiteGlobal")
        .method("nativeReleaseMemory", "()I", |env: &Env| release_memory(env.vm()) as i32);
    reg.class("android/database/sqlite/SQLiteDebug")
        // The memory is that of the process, which nobody counts for SQLite alone. All fields stay 0.
        .method(
            "nativeGetPagerStats",
            "(Landroid/database/sqlite/SQLiteDebug$PagerStats;)V",
            |_: &Env, _: Ref| (),
        );
}
