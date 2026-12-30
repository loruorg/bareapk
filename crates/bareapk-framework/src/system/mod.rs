//! Screens that belong to the system of a phone and not to an app: the file picker, sharing, settings and the question for
//! a permission. They are activities of the package `android` in the process of the app, and their code is here.

mod files;
pub(crate) mod permissions;
mod settings;
mod share;
mod ui;

use std::sync::Arc;

use bareapk_vm::{ClassSpec, Env, Invocation, Ref, Thrown, Value};

use crate::java;

/// What a screen does when it opens. It gets its activity.
type Open = fn(&Env, Ref) -> Result<(), Thrown>;

struct Screen {
    /// With slashes.
    class: &'static str,
    label: &'static str,
    /// Name in `com.android.internal.R.style`.
    theme: &'static str,
    open: Open,
}

/// A theme that shows what lies below, for screens that are a dialog.
const DIALOG: &str = "Theme_Translucent_NoTitleBar";
const FULL: &str = "Theme_DeviceDefault_DayNight";

static SCREENS: [Screen; 4] = [
    Screen { class: "com/bareapk/system/Files", label: "Files", theme: FULL, open: files::open },
    Screen { class: "com/bareapk/system/Share", label: "Share", theme: DIALOG, open: share::open },
    Screen { class: "com/bareapk/system/Settings", label: "Settings", theme: FULL, open: settings::open },
    Screen {
        class: "com/bareapk/system/Permissions",
        label: "Permissions",
        theme: DIALOG,
        open: permissions::open,
    },
];

/// The package of the screens.
pub(crate) const PACKAGE: &str = "android";
/// `PackageManager.ACTION_REQUEST_PERMISSIONS`.
pub(crate) const ASK: &str = "android.content.pm.action.REQUEST_PERMISSIONS";

/// The screen for an intent that names no component. `scheme` is that of its data.
fn screen_for(action: &str, scheme: Option<&str>) -> Option<&'static Screen> {
    let at = match action {
        "android.intent.action.GET_CONTENT"
        | "android.intent.action.OPEN_DOCUMENT"
        | "android.intent.action.OPEN_DOCUMENT_TREE"
        | "android.intent.action.CREATE_DOCUMENT"
        | "android.intent.action.PICK"
        | "android.provider.action.PICK_IMAGES" => 0,
        "android.intent.action.CHOOSER"
        | "android.intent.action.SEND"
        | "android.intent.action.SEND_MULTIPLE" => 1,
        "android.intent.action.VIEW" | "android.intent.action.EDIT" => {
            return matches!(scheme, Some("content" | "file")).then(|| &SCREENS[1]);
        }
        ASK => 3,
        _ if settings::has(action) => 2,
        _ => return None,
    };
    Some(&SCREENS[at])
}

/// `ActivityInfo` of the screen that answers an intent, or None if there is none.
pub(crate) fn resolve(env: &Env, intent: Ref) -> Result<Option<Ref>, Thrown> {
    let component: Ref = env.field(intent, "mComponent")?;
    let screen = match crate::services::package::component_name(env, component)? {
        Some((package, class)) if package == PACKAGE => {
            let class = class.replace('.', "/");
            SCREENS.iter().find(|s| s.class == class)
        }
        Some(_) => None,
        None => {
            if java::text_field(env, intent, "mPackage")?
                .is_some_and(|p| p != PACKAGE && !p.starts_with("com.android."))
            {
                return Ok(None);
            }
            let scheme = env.call(intent, "getScheme", "()Ljava/lang/String;", ())?;
            let scheme = java::string(env, scheme)?;
            let action = java::text_field(env, intent, "mAction")?;
            action.and_then(|a| screen_for(&a, scheme.as_deref()))
        }
    };
    screen.map(|s| info(env, s)).transpose()
}

/// `ActivityInfo` of a screen by its `ComponentName`.
pub(crate) fn activity(env: &Env, component: Ref) -> Result<Option<Ref>, Thrown> {
    let Some((package, class)) = crate::services::package::component_name(env, component)? else {
        return Ok(None);
    };
    let class = class.replace('.', "/");
    let screen = SCREENS.iter().find(|s| package == PACKAGE && s.class == class);
    screen.map(|s| info(env, s)).transpose()
}

/// Runs `each` for the `ActivityInfo` of the screens that a home screen can start.
pub(crate) fn launchable(env: &Env, mut each: impl FnMut(Ref) -> Result<(), Thrown>) -> Result<(), Thrown> {
    ["Files", "Settings"]
        .iter()
        .filter_map(|label| SCREENS.iter().find(|s| s.label == *label))
        .try_for_each(|screen| each(info(env, screen)?))
}

fn info(env: &Env, screen: &'static Screen) -> Result<Ref, Thrown> {
    prepare(env, screen)?;
    let out = env.new_object("android/content/pm/ActivityInfo", "()V", ())?;
    java::set_text(env, out, "name", Some(&screen.class.replace('/', ".")))?;
    java::set_text(env, out, "packageName", Some(PACKAGE))?;
    java::set_text(env, out, "processName", Some(PACKAGE))?;
    java::set_text(env, out, "nonLocalizedLabel", Some(screen.label))?;
    env.set_field(out, "theme", ui::style(env, screen.theme)?)?;
    env.set_field(out, "exported", true)?;
    env.set_field(out, "enabled", true)?;
    // `ActivityInfo.FLAG_HARDWARE_ACCELERATED`.
    env.set_field(out, "flags", 0x200)?;
    // The screens lay themselves out again and do not start again when the device is turned.
    env.set_field(out, "configChanges", -1)?;
    env.set_field(out, "screenOrientation", -1)?;
    let api = crate::session::session(env).device.api;
    env.set_field(out, "applicationInfo", crate::services::package::platform(env, api)?)?;
    Ok(out)
}

/// Makes the class of a screen when it is first needed.
fn prepare(env: &Env, screen: &'static Screen) -> Result<(), Thrown> {
    if let Err(thrown) = env.find_class(screen.class) {
        env.catch(thrown);
        let spec = ClassSpec { name: screen.class, superclass: "android/app/Activity", interfaces: &[] };
        let run = move |env: &Env, call: &Invocation<'_>| {
            call.inherited(env)?;
            (screen.open)(env, call.this())?;
            Ok(Value::Void)
        };
        let made = env.make_subclass(&spec, &[("onCreate", "(Landroid/os/Bundle;)V")], Arc::new(run));
        if let Err(thrown) = made.map(|_| ()) {
            // Another thread was faster if the class is there now.
            env.catch(thrown);
            env.find_class(screen.class)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intents_have_screens() {
        let name = |action: &str, scheme| screen_for(action, scheme).map(|s| s.label);
        assert_eq!(name("android.intent.action.GET_CONTENT", None), Some("Files"));
        assert_eq!(name("android.intent.action.VIEW", Some("content")), Some("Share"));
        assert_eq!(name("android.intent.action.VIEW", Some("https")), None);
        assert_eq!(name("android.settings.WIFI_SETTINGS", None), Some("Settings"));
        assert_eq!(name("android.intent.action.DIAL", Some("tel")), None);
    }
}
