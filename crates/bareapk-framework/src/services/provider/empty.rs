//! Providers of things that this device has none of: contacts, calls, messages, calendars.

use bareapk_vm::{Env, Ref, Thrown};

use super::{Provider, Query, Uri, table};

pub(super) struct Empty;

pub(super) fn has(authority: &str) -> bool {
    const NAMES: [&str; 14] = [
        "com.android.contacts",
        "contacts",
        "call_log",
        "sms",
        "mms",
        "mms-sms",
        "icc",
        "telephony",
        "com.android.calendar",
        "user_dictionary",
        "com.android.voicemail",
        "com.android.blockednumber",
        "com.android.launcher3.settings",
        "com.android.deskclock",
    ];
    NAMES.contains(&authority)
}

impl Provider for Empty {
    /// A cursor without rows. Its columns are the wanted ones, or the number of the row if the caller names none.
    fn query(&self, env: &Env, _uri: &Uri, query: &Query) -> Result<Ref, Thrown> {
        table(env, query, &["_id"], [])
    }
}
