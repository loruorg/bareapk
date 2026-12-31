//! Providers of things that this device has none of, such as calls.

use bareapk_vm::{Env, Ref, Thrown};

use super::{Provider, Query, Uri, table};

pub(super) struct Empty {
    pub has_calls: bool,
}

/// The calls of the phone, which only apps with a permission see.
pub(super) const CALLS: &str = "call_log";

pub(super) fn has(authority: &str) -> bool {
    const NAMES: [&str; 8] = [
        CALLS,
        "icc",
        "telephony",
        "user_dictionary",
        "com.android.voicemail",
        "com.android.blockednumber",
        "com.android.launcher3.settings",
        "com.android.deskclock",
    ];
    NAMES.contains(&authority)
}

impl Provider for Empty {
    fn permissions(&self) -> Option<[&'static str; 2]> {
        self.has_calls.then_some(["android.permission.READ_CALL_LOG", "android.permission.WRITE_CALL_LOG"])
    }

    /// A cursor without rows. Its columns are the wanted ones, or the number of the row if the caller names none.
    fn query(&self, env: &Env, _uri: &Uri, query: &Query) -> Result<Ref, Thrown> {
        table(env, query, &["_id"], [])
    }
}
