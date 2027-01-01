//! What an app hears when the device has started: each start of a session after the first one is one for the app. Alarms and
//! notifications of the last session are gone, as after a restart of a phone, and apps make them again then.

use std::path::Path;

use bareapk_vm::{Env, Thrown};

use super::broadcasts::broadcasts;
use crate::kept;
use crate::services::{alarm, clock};
use crate::session::Session;

const LOCKED_BOOT: &str = "android.intent.action.LOCKED_BOOT_COMPLETED";
const BOOT: &str = "android.intent.action.BOOT_COMPLETED";
const REPLACED: &str = "android.intent.action.MY_PACKAGE_REPLACED";
const PERMISSION: &str = "android.permission.RECEIVE_BOOT_COMPLETED";
/// File in the profile with the version of the app that ran last.
const FILE: &str = "started.json";
/// Milliseconds after the start of the app. The first picture comes before the broadcasts.
const LATER: i64 = 1500;

/// The version that ran last, and the note that this one runs.
fn last_version(profile: &Path, now: i64) -> Option<i64> {
    let file = profile.join(FILE);
    let last = kept::read(&file);
    if last != Some(now) {
        kept::write(&file, &now);
    }
    last
}

pub(super) fn start(env: &Env, session: &Session) {
    clock::begin(env, session);
    let now = session.app.manifest.version_code;
    // An app that was only just installed hears nothing.
    let Some(last) = last_version(&session.options.profile, now) else { return };
    let mut actions = Vec::new();
    if session.is_at_boot && session.app.has_permission(PERMISSION) {
        actions.extend([LOCKED_BOOT, BOOT]);
    }
    if last != now {
        actions.push(REPLACED);
    }
    if actions.is_empty() {
        return;
    }
    alarm::after(env, LATER, move |env| {
        actions.iter().try_for_each(|action| broadcasts(env).send_system(env, action, |_| Ok(())))
    });
}

/// The app ends its own process. If it does that because the device has started, as a keyboard that nobody has chosen, it has
/// done so on a phone before a person opened it. Then it opens again in the next process.
pub(crate) fn process_ends(env: &Env) -> Result<(), Thrown> {
    let heard = broadcasts(env).system_action(env)?;
    if heard.is_some_and(|action| [LOCKED_BOOT, BOOT, REPLACED].contains(&&*action)) {
        super::stack(env).open_in_next_process(env)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_the_version() {
        let folder = std::env::temp_dir().join(format!("bareapk-boot-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let seen = [7, 7, 8, 8].map(|version| last_version(&folder, version));
        bareapk_os::wait_for_saves(std::time::Duration::from_secs(20));
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(seen, [None, Some(7), Some(7), Some(8)]);
    }
}
