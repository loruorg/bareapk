//! Names for users in the security module of a phone.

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

#[cfg(test)]
mod tests {
    use super::context_of;

    #[test]
    fn each_app_has_its_categories() {
        assert_eq!(context_of(10_100), "u:r:untrusted_app:s0:c100,c256,c512,c768");
        assert_eq!(context_of(10_345), "u:r:untrusted_app:s0:c89,c257,c512,c768");
        assert_eq!(context_of(99_001), "u:r:isolated_app:s0:c512,c768");
        assert_eq!([context_of(0), context_of(2000)], ["u:r:su:s0", "u:r:shell:s0"]);
    }
}
