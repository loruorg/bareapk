//! What a person switches on for an app in the settings of a phone: services that see more than the app itself.

use bareapk_apk::manifest::{Component, attr};
use bareapk_vm::{Env, Ref, Thrown};

use super::ui;
use crate::callback::callback;
use crate::java;
use crate::services::{accessibility, admin, at_first, bound, listeners};
use crate::session::session;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Kind {
    Accessibility,
    Notifications,
    Admin,
}

const KINDS: [Kind; 3] = [Kind::Accessibility, Kind::Notifications, Kind::Admin];

impl Kind {
    pub fn title(self) -> &'static str {
        match self {
            Kind::Accessibility => "Accessibility",
            Kind::Notifications => "Notification access",
            Kind::Admin => "Device administrators",
        }
    }

    /// The kind that a page of the settings is about.
    pub fn of_page(action: &str) -> Option<Self> {
        Some(match action.rsplit('.').next().unwrap_or_default() {
            "ACCESSIBILITY_SETTINGS" | "ACCESSIBILITY_DETAILS_SETTINGS" => Kind::Accessibility,
            "ACTION_NOTIFICATION_LISTENER_SETTINGS" | "NOTIFICATION_LISTENER_DETAIL_SETTINGS" => {
                Kind::Notifications
            }
            "DEVICE_ADMIN_SETTINGS" => Kind::Admin,
            _ => return None,
        })
    }

    fn components(self, env: &Env) -> Vec<Component> {
        match self {
            Kind::Accessibility => accessibility::accessibility(env).components().cloned().collect(),
            Kind::Notifications => listeners::listeners(env).components().cloned().collect(),
            Kind::Admin => admin::components(env),
        }
    }

    fn is_on(self, env: &Env, class: &str) -> Result<bool, Thrown> {
        at_first(env, |env| {
            Ok(match self {
                Kind::Accessibility => accessibility::accessibility(env).is_on(env, class),
                Kind::Notifications => listeners::listeners(env).is_on(env, class),
                Kind::Admin => admin::is_on(env, class),
            })
        })
    }

    fn set(self, env: &Env, class: &str, on: bool) -> Result<(), Thrown> {
        at_first(env, |env| match self {
            Kind::Accessibility => accessibility::accessibility(env).switch(env, class, on),
            Kind::Notifications => listeners::listeners(env).switch(env, class, on),
            Kind::Admin => admin::switch_class(env, class, on),
        })
    }
}

/// A switch with a text, over the whole width.
pub(super) fn switch(
    env: &Env,
    activity: Ref,
    text: &str,
    on: bool,
    changed: impl Fn(&Env, bool) -> Result<(), Thrown> + Send + Sync + 'static,
) -> Result<Ref, Thrown> {
    let view = env.new_object("android/widget/Switch", "(Landroid/content/Context;)V", (activity,))?;
    ui::set_text(env, view, text)?;
    env.call::<()>(view, "setTextSize", "(F)V", (16.0f32,))?;
    env.call::<()>(view, "setChecked", "(Z)V", (on,))?;
    let (side, top) = (ui::dp(env, activity, 16)?, ui::dp(env, activity, 12)?);
    env.call::<()>(view, "setPadding", "(IIII)V", (side, top, side, top))?;
    let listener =
        callback(env, "android/widget/CompoundButton$OnCheckedChangeListener", move |env, call| {
            changed(env, call.get::<bool>(env, 1)?).map(|()| bareapk_vm::Value::Void)
        })?;
    let types = "(Landroid/widget/CompoundButton$OnCheckedChangeListener;)V";
    env.call::<()>(view, "setOnCheckedChangeListener", types, (listener,))?;
    Ok(view)
}

pub(super) fn heading(env: &Env, activity: Ref, text: &str) -> Result<Ref, Thrown> {
    let view = ui::paragraph(env, activity, text)?;
    let bold: Ref = env.static_field("android/graphics/Typeface", "DEFAULT_BOLD")?;
    env.call::<()>(view, "setTypeface", "(Landroid/graphics/Typeface;)V", (bold,))?;
    Ok(view)
}

/// What a service says about itself, and the activity with its settings.
fn details(
    env: &Env,
    activity: Ref,
    kind: Kind,
    c: &Component,
) -> Result<(Option<String>, Option<String>), Thrown> {
    if kind != Kind::Accessibility {
        return Ok((c.attributes.text(attr::DESCRIPTION), None));
    }
    let info = accessibility::accessibility(env).info(env, c)?;
    let packages: Ref =
        env.call(activity, "getPackageManager", "()Landroid/content/pm/PackageManager;", ())?;
    let types = "(Landroid/content/pm/PackageManager;)Ljava/lang/String;";
    let about = java::string(env, env.call(info, "loadDescription", types, (packages,))?)?;
    let settings: Ref = env.call(info, "getSettingsActivityName", "()Ljava/lang/String;", ())?;
    Ok((about, java::string(env, settings)?))
}

/// Adds the switches of one kind, or of all, to a screen.
pub(super) fn add(env: &Env, activity: Ref, content: Ref, only: Option<Kind>) -> Result<(), Thrown> {
    for kind in KINDS.into_iter().filter(|k| only.is_none_or(|only| only == *k)) {
        let components = kind.components(env);
        if components.is_empty() {
            continue;
        }
        ui::add(env, content, heading(env, activity, kind.title())?)?;
        for c in components {
            let label = c.attributes.text(attr::LABEL).unwrap_or_else(|| session(env).app.label.clone());
            let class = c.name.clone();
            let changed = move |env: &Env, on: bool| kind.set(env, &class, on);
            ui::add(env, content, switch(env, activity, &label, kind.is_on(env, &c.name)?, changed)?)?;
            let (about, settings) = details(env, activity, kind, &c)?;
            if let Some(about) = about.filter(|a| !a.is_empty()) {
                ui::add(env, content, ui::paragraph(env, activity, &about)?)?;
            }
            if let Some(settings) = settings.filter(|s| !s.is_empty()) {
                let screen = env.global(activity);
                let open = move |env: &Env| open_part(env, screen.get(env), &settings);
                ui::add(env, content, ui::button(env, activity, "Settings", open)?)?;
            }
        }
    }
    Ok(())
}

/// Opens an activity of the app by its name.
pub(super) fn open_part(env: &Env, activity: Ref, name: &str) -> Result<(), Thrown> {
    let session = session(env);
    let class = session.app.full_name(name);
    let intent = bound::intent_for(env, &session, "android.intent.action.MAIN", &class)?;
    env.call(activity, "startActivity", "(Landroid/content/Intent;)V", (intent,))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_have_their_switches() {
        let kind = |page: &str| Kind::of_page(&format!("android.settings.{page}"));
        assert_eq!(kind("ACCESSIBILITY_SETTINGS"), Some(Kind::Accessibility));
        assert_eq!(kind("ACTION_NOTIFICATION_LISTENER_SETTINGS"), Some(Kind::Notifications));
        assert_eq!(Kind::of_page("android.settings.DEVICE_ADMIN_SETTINGS"), Some(Kind::Admin));
        assert_eq!(kind("WIFI_SETTINGS"), None);
    }
}
