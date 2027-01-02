//! The settings pages that apps open. The page of the app itself switches its permissions. The device has no other
//! settings, and the pages say so.

use std::sync::Arc;

use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::Mutex;

use super::lock;
use super::switches::{self, Kind};
use super::ui;
use crate::java;
use crate::permission::is_dangerous;
use crate::services::{at_first, disturb, power};

const PREFIX: &str = "android.settings.";
const OTHERS: [&str; 12] = [
    "android.intent.action.MANAGE_APP_PERMISSIONS",
    "android.intent.action.MANAGE_UNUSED_APPS",
    "android.intent.action.POWER_USAGE_SUMMARY",
    "android.intent.action.SET_WALLPAPER",
    "android.service.wallpaper.CHANGE_LIVE_WALLPAPER",
    "android.service.wallpaper.CROP_AND_SET_WALLPAPER",
    "android.service.wallpaper.LIVE_WALLPAPER_CHOOSER",
    "android.app.action.SET_NEW_PASSWORD",
    "android.net.vpn.SETTINGS",
    "android.os.storage.action.MANAGE_STORAGE",
    "android.telecom.action.CHANGE_DEFAULT_DIALER",
    "com.android.settings.TTS_SETTINGS",
];

pub(super) fn has(action: &str) -> bool {
    action.starts_with(PREFIX) || OTHERS.contains(&action)
}

/// The package that has the settings on a phone.
pub(super) const OF_PHONES: &str = "com.android.settings";

/// The action for a page that an app names by its class, such as `Settings$AccessibilitySettingsActivity`.
pub(super) fn action_of(class: &str) -> &'static str {
    match class.rsplit(['.', '$']).next().unwrap_or_default() {
        "AccessibilitySettingsActivity" => "android.settings.ACCESSIBILITY_SETTINGS",
        "NotificationAccessSettingsActivity" => "android.settings.ACTION_NOTIFICATION_LISTENER_SETTINGS",
        "DeviceAdminSettings" | "DeviceAdminSettingsActivity" | "DeviceAdminAdd" => {
            "android.settings.DEVICE_ADMIN_SETTINGS"
        }
        "HighPowerApplicationsActivity" => "android.settings.IGNORE_BATTERY_OPTIMIZATION_SETTINGS",
        _ => "android.settings.SETTINGS",
    }
}

/// `android.settings.WIFI_SETTINGS` as `Wifi settings`.
fn title(action: &str) -> String {
    let words = action.rsplit('.').next().unwrap_or_default().replace('_', " ").to_lowercase();
    let mut letters = words.chars();
    letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect())
}

/// If a page is about what the app may do.
fn is_about_app(action: &str) -> bool {
    const PAGES: [&str; 5] = [
        "APPLICATION_DETAILS_SETTINGS",
        "MANAGE_APP_PERMISSIONS",
        "APP_NOTIFICATION_SETTINGS",
        // The first page, which a home screen opens.
        "android.settings.SETTINGS",
        "android.intent.action.MAIN",
    ];
    PAGES.iter().any(|end| action.ends_with(end))
}

/// If a page is about how much the app may do in the background.
fn is_about_battery(action: &str) -> bool {
    ["IGNORE_BATTERY_OPTIMIZATIONS", "IGNORE_BATTERY_OPTIMIZATION_SETTINGS"]
        .iter()
        .any(|end| action.ends_with(end))
}

/// If a page is about who may keep the device quiet.
fn is_about_quiet(action: &str) -> bool {
    ["NOTIFICATION_POLICY_ACCESS_SETTINGS", "NOTIFICATION_POLICY_ACCESS_DETAIL_SETTINGS"]
        .iter()
        .any(|end| action.ends_with(end))
}

fn quiet_switch(env: &Env, activity: Ref) -> Result<Ref, Thrown> {
    let label = crate::session::session(env).app.label.clone();
    let text = format!("Let {label} switch Do not disturb on and off");
    let on = at_first(env, |env| Ok(disturb::disturb(env).is_allowed()))?;
    let allow = |env: &Env, on| at_first(env, |env| disturb::disturb(env).allow(env, on));
    switches::switch(env, activity, &text, on, allow)
}

fn open_quiet(env: &Env, activity: Ref, content: Ref) -> Result<(), Thrown> {
    ui::set_title(env, activity, "Do not disturb access")?;
    if disturb::is_wanted(&crate::session::session(env)) {
        ui::add(env, content, quiet_switch(env, activity)?)?;
    } else {
        ui::add(env, content, ui::paragraph(env, activity, "The app does not ask for this.")?)?;
    }
    ui::show(env, activity, content)
}

fn open_battery(env: &Env, activity: Ref, content: Ref) -> Result<(), Thrown> {
    let app = &crate::session::session(env).app;
    ui::set_title(env, activity, "Battery")?;
    let package = app.package().to_owned();
    let on = at_first(env, |env| Ok(power::is_unlimited(env, &package)))?;
    let text = format!("Let {} always run in the background", app.label);
    let changed = move |env: &Env, on: bool| {
        at_first(env, |env| {
            power::set_unlimited(env, &package, on);
            Ok(())
        })
    };
    ui::add(env, content, switches::switch(env, activity, &text, on, changed)?)?;
    ui::show(env, activity, content)
}

/// The permissions that a person can switch, with their state.
fn switches(env: &Env) -> Vec<(String, bool)> {
    let app = &crate::session::session(env).app;
    let names = app.manifest.permissions.iter().map(|p| &p.name).filter(|n| is_dangerous(n));
    names.map(|n| (n.clone(), app.has_permission(n))).collect()
}

fn line((name, on): &(String, bool)) -> String {
    let short = name.rsplit('.').next().unwrap_or_default().replace('_', " ").to_lowercase();
    format!("{} {short}", if *on { "\u{2611}" } else { "\u{2610}" })
}

pub(super) fn open(env: &Env, activity: Ref) -> Result<(), Thrown> {
    let action = java::text_field(env, ui::intent(env, activity)?, "mAction")?.unwrap_or_default();
    let content = ui::column(env, activity)?;
    ui::set_title(env, activity, &title(&action))?;
    if let Some(kind) = Kind::of_page(&action) {
        ui::set_title(env, activity, kind.title())?;
        switches::add(env, activity, content, Some(kind))?;
        return ui::show(env, activity, content);
    }
    if is_about_battery(&action) {
        return open_battery(env, activity, content);
    }
    if is_about_quiet(&action) {
        return open_quiet(env, activity, content);
    }
    if lock::is_page(&action) {
        return lock::show(env, activity);
    }
    if !is_about_app(&action) {
        let text = "BareAPK has no such setting. Go back to the app.";
        ui::add(env, content, ui::paragraph(env, activity, text)?)?;
        return ui::show(env, activity, content);
    }
    let session = crate::session::session(env);
    ui::set_title(env, activity, &session.app.label)?;
    let slot = Arc::new(Mutex::new(None::<Arc<bareapk_vm::Global>>));
    let (screen, place) = (env.global(activity), slot.clone());
    let list = ui::list(env, activity, move |env, at| {
        if let Some((name, on)) = switches(env).get(at) {
            let app = crate::session::session(env).app.clone();
            app.set_permission(name.clone(), !on);
            crate::services::permission_changed(env, app.package(), name)?;
        }
        let lines: Vec<String> = switches(env).iter().map(line).collect();
        let list = place.lock().clone();
        list.map_or(Ok(()), |list| ui::fill(env, screen.get(env), list.get(env), &lines))
    })?;
    *slot.lock() = Some(Arc::new(env.global(list)));
    let lines: Vec<String> = switches(env).iter().map(line).collect();
    if lines.is_empty() {
        ui::add(env, content, ui::paragraph(env, activity, "The app asks for no permissions.")?)?;
    }
    ui::fill(env, activity, list, &lines)?;
    ui::add(env, content, list)?;
    if disturb::is_wanted(&session) {
        ui::add(env, content, quiet_switch(env, activity)?)?;
    }
    let screen = env.global(activity);
    let button = ui::button(env, activity, "Screen lock", move |env| lock::show(env, screen.get(env)))?;
    ui::add(env, content, button)?;
    ui::show(env, activity, content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_have_names() {
        assert!(has("android.settings.WIFI_SETTINGS") && !has("android.intent.action.DIAL"));
        assert_eq!(title("android.settings.WIFI_SETTINGS"), "Wifi settings");
        assert!(is_about_app("android.settings.APPLICATION_DETAILS_SETTINGS"));
        let page = action_of("com.android.settings.Settings$NotificationAccessSettingsActivity");
        assert_eq!(Kind::of_page(page), Some(Kind::Notifications));
        assert!(is_about_battery("android.settings.REQUEST_IGNORE_BATTERY_OPTIMIZATIONS"));
        assert!(is_about_quiet("android.settings.NOTIFICATION_POLICY_ACCESS_SETTINGS"));
        assert_eq!(line(&("android.permission.READ_SMS".into(), true)), "\u{2611} read sms");
    }
}
