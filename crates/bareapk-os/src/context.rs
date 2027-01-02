//! What the security module of a phone says of its users: their names, and what it keeps from apps.

use crate::errno::{Errno, Result};

/// The first user of an app.
pub const FIRST_APP: u32 = 10_000;
/// As many users as one person has.
const PER_PERSON: u32 = 100_000;
/// The first user of an isolated process.
const ISOLATED: u32 = 90_000;

/// The context of a program of this user, as `/proc/self/attr/current` has it. Each app has categories of its own, and isolated
/// processes have only those of the person.
pub fn context_of(uid: u32) -> String {
    let (person, app) = (uid / PER_PERSON, uid % PER_PERSON);
    let of_person = format!("c{},c{}", 512 + (person & 0xff), 768 + (person >> 8 & 0xff));
    match app {
        0 => "u:r:su:s0".to_owned(),
        crate::config::SHELL => "u:r:shell:s0".to_owned(),
        _ if app < FIRST_APP => "u:r:system_server:s0".to_owned(),
        ISOLATED.. => format!("u:r:isolated_app:s0:{of_person}"),
        _ => {
            let app = app - FIRST_APP;
            format!("u:r:untrusted_app:s0:c{},c{},{of_person}", app & 0xff, 256 + (app >> 8 & 0xff))
        }
    }
}

/// If a user may list a folder whose permission bits allow it. An app can go through these and not look around in them.
pub(crate) fn check_list(uid: u32, path: &str) -> Result<()> {
    const PASSAGES: [&str; 5] = ["", "/apex", "/dev", "/sys", "/tmp"];
    // Only the part about the processors is open.
    const OPEN: &str = "/sys/devices/system/cpu";
    let path = path.trim_end_matches('/');
    let is_closed = PASSAGES.contains(&path) || path.starts_with("/sys/") && !path.starts_with(OPEN);
    if uid >= FIRST_APP && is_closed { Err(Errno::EACCES) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::{check_list, context_of};

    #[test]
    fn an_app_goes_through_folders_without_a_look() {
        for (path, is_open) in
            [("/", false), ("/dev", false), ("/sys/class", false), ("/sys/devices/system/cpu/cpu0", true)]
        {
            assert_eq!(check_list(10_100, path).is_ok(), is_open, "{path}");
            assert!(check_list(2000, path).is_ok());
        }
        assert!(check_list(10_100, "/system").is_ok());
    }

    #[test]
    fn each_app_has_its_categories() {
        assert_eq!(context_of(10_100), "u:r:untrusted_app:s0:c100,c256,c512,c768");
        assert_eq!(context_of(10_345), "u:r:untrusted_app:s0:c89,c257,c512,c768");
        assert_eq!(context_of(99_001), "u:r:isolated_app:s0:c512,c768");
        assert_eq!([context_of(0), context_of(2000)], ["u:r:su:s0", "u:r:shell:s0"]);
    }
}
