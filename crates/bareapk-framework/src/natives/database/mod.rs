//! `android.database`: SQLite connections and cursor windows.

mod collations;
mod connection;
mod errors;
mod files;
mod window;

use bareapk_vm::{Env, Ref, Registry};

pub(super) fn register(reg: &mut Registry) {
    connection::register(reg);
    window::register(reg);
    reg.class("android/database/sqlite/SQLiteGlobal")
        // The pages of each connection are freed with it.
        .method("nativeReleaseMemory", "()I", |_: &Env| 0i32);
    reg.class("android/database/sqlite/SQLiteDebug")
        // The memory is that of the process, which nobody counts for SQLite alone. All fields stay 0.
        .method(
            "nativeGetPagerStats",
            "(Landroid/database/sqlite/SQLiteDebug$PagerStats;)V",
            |_: &Env, _: Ref| (),
        );
}
