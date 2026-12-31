//! What an app hears when the device has started: each start of a session after the first one is one for the app. Alarms and
//! notifications of the last session are gone, as after a restart of a phone, and apps make them again then.

use std::path::Path;

use bareapk_vm::Env;

use super::broadcasts::broadcasts;
use crate::services::{alarm, clock};
use crate::session::Session;

const PERMISSION: &str = "android.permission.RECEIVE_BOOT_COMPLETED";
/// File in the profile with the version of the app that ran last.
const FILE: &str = "started.json";
/// Milliseconds after the start of the app. The first picture comes before the broadcasts.
const LATER: i64 = 1500;

/// The version that ran last, and the note that this one runs.
fn last_version(profile: &Path, now: i64) -> Option<i64> {
    let file = profile.join(FILE);
    let last = std::fs::read(&file).ok().and_then(|text| serde_json::from_slice(&text).ok());
    if last != Some(now) {
        // A profile that cannot be written only loses these broadcasts.
        let _ = std::fs::write(file, now.to_string());
    }
    last
}

pub(super) fn start(env: &Env, session: &Session) {
    clock::begin(env, session);
    let now = session.app.manifest.version_code;
    // An app that was only just installed hears nothing.
    let Some(last) = last_version(&session.options.profile, now) else { return };
    let mut actions = Vec::new();
    if session.app.has_permission(PERMISSION) {
        actions
            .extend(["android.intent.action.LOCKED_BOOT_COMPLETED", "android.intent.action.BOOT_COMPLETED"]);
    }
    if last != now {
        actions.push("android.intent.action.MY_PACKAGE_REPLACED");
    }
    if actions.is_empty() {
        return;
    }
    alarm::after(env, LATER, move |env| {
        actions.iter().try_for_each(|action| broadcasts(env).send_system(env, action, |_| Ok(())))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_the_version() {
        let folder = std::env::temp_dir().join(format!("bareapk-boot-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let seen = [7, 7, 8, 8].map(|version| last_version(&folder, version));
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(seen, [None, Some(7), Some(7), Some(8)]);
    }
}
