//! What a person has set on this computer and an app wants to know too.

/// The language, such as `de-DE`. None when only the environment names it, which the session reads by itself.
pub fn locale() -> Option<String> {
    if cfg!(any(target_os = "macos", windows)) && std::env::var_os("LC_ALL").is_none() {
        sys_locale::get_locale()
    } else {
        None
    }
}

/// The time zone, such as `Europe/Berlin`. The variable `TZ` comes first.
pub fn time_zone() -> Option<String> {
    if std::env::var_os("TZ").is_some() { None } else { iana_time_zone::get_timezone().ok() }
}
