//! Screens that belong to the system of a phone and not to an app: the file picker, sharing, settings and the question for
//! a permission. They are activities of the package `android` in the process of the app, and their code is here.

mod admin;
mod files;
mod home;
mod install;
mod keys;
pub(crate) mod permissions;
mod print;
mod settings;
mod share;
mod ui;
mod vpn;

use std::sync::Arc;

use bareapk_vm::{ClassSpec, Env, Invocation, Ref, Thrown, Value};

use crate::java;

/// What a screen does when it opens. It gets its activity.
type Open = fn(&Env, Ref) -> Result<(), Thrown>;

struct Screen {
    /// With slashes.
    class: &'static str,
    label: &'static str,
    /// Name of the style.
    theme: &'static str,
    open: Open,
    /// What it does when it comes to the front, when it leaves it, and with the result of another activity.
    more: Option<More>,
}

struct More {
    resume: Open,
    pause: Open,
    /// The activity, the request code, the result code and the intent with the result.
    result: fn(&Env, Ref, i32, i32, Ref) -> Result<(), Thrown>,
}

/// A theme that shows what lies below, for screens that are a dialog.
const DIALOG: &str = "Theme.Translucent.NoTitleBar";
const FULL: &str = "Theme.DeviceDefault.DayNight";

static SCREENS: [Screen; 10] = [
    Screen { class: "com/bareapk/system/Files", label: "Files", theme: FULL, open: files::open, more: None },
    Screen {
        class: "com/bareapk/system/Share",
        label: "Share",
        theme: DIALOG,
        open: share::open,
        more: None,
    },
    Screen {
        class: "com/bareapk/system/Settings",
        label: "Settings",
        theme: FULL,
        open: settings::open,
        more: None,
    },
    Screen {
        class: "com/bareapk/system/Permissions",
        label: "Permissions",
        theme: DIALOG,
        open: permissions::open,
        more: None,
    },
    Screen {
        class: "com/bareapk/system/Home",
        label: "Home",
        theme: FULL,
        open: home::open,
        more: Some(More { resume: home::resume, pause: home::pause, result: home::result }),
    },
    Screen {
        class: "com/bareapk/system/Print",
        label: "Print",
        theme: FULL,
        open: print::open,
        more: Some(More { resume: print::resume, pause: print::pause, result: print::result }),
    },
    Screen {
        class: "com/bareapk/system/Keys",
        label: "Certificates",
        theme: DIALOG,
        open: keys::open,
        more: None,
    },
    Screen {
        class: "com/bareapk/system/Install",
        label: "Install",
        theme: DIALOG,
        open: install::open,
        more: None,
    },
    Screen { class: "com/bareapk/system/Vpn", label: "VPN", theme: DIALOG, open: vpn::open, more: None },
    Screen {
        class: "com/bareapk/system/Admin",
        label: "Administrator",
        theme: DIALOG,
        open: admin::open,
        more: None,
    },
];

pub(crate) use ui::resource;

/// The package of the screens.
pub(crate) const PACKAGE: &str = "android";
/// `PackageManager.ACTION_REQUEST_PERMISSIONS`.
pub(crate) const ASK: &str = "android.content.pm.action.REQUEST_PERMISSIONS";

/// The screen for an intent that names no component. `scheme` is that of its data, and `mime` its type.
fn screen_for(action: &str, scheme: Option<&str>, mime: Option<&str>) -> Option<&'static Screen> {
    let at = match action {
        "android.intent.action.INSTALL_PACKAGE" => 7,
        "android.intent.action.VIEW" if mime == Some(install::TYPE) => 7,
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
        keys::ACTION => 6,
        admin::ACTION => 9,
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
        Some((package, _)) if package == vpn::PACKAGE => Some(&SCREENS[8]),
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
            let mime = java::text_field(env, intent, "mType")?;
            action.and_then(|a| screen_for(&a, scheme.as_deref(), mime.as_deref()))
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

/// `ActivityInfo` of the home screen.
pub(crate) fn home(env: &Env) -> Result<Ref, Thrown> {
    info(env, &SCREENS[4])
}

/// An intent for a screen of the system.
fn intent_for(env: &Env, screen: &Screen) -> Result<Ref, Thrown> {
    let intent = env.new_object("android/content/Intent", "()V", ())?;
    let names = (env.new_string(PACKAGE)?, env.new_string(&screen.class.replace('/', "."))?);
    let types = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
    env.call(intent, "setClassName", types, names)
}

/// An intent for the question if a session of the package installer may install its update.
pub(crate) fn install_intent(env: &Env, session: i32) -> Result<Ref, Thrown> {
    let intent = intent_for(env, &SCREENS[7])?;
    let types = "(Ljava/lang/String;I)Landroid/content/Intent;";
    env.call(intent, "putExtra", types, (env.new_string(install::SESSION)?, session))
}

/// The scheme of the data of an intent for the print screen, before the number of its job.
pub(crate) const PRINT_SCHEME: &str = "printjob";

/// An intent for the print screen.
pub(crate) fn print_intent(env: &Env) -> Result<Ref, Thrown> {
    intent_for(env, &SCREENS[5])
}

/// `ActivityInfo` of the screen where a person chooses one of several activities.
pub(crate) fn resolver(env: &Env) -> Result<Ref, Thrown> {
    info(env, &SCREENS[1])
}

fn info(env: &Env, screen: &'static Screen) -> Result<Ref, Thrown> {
    prepare(env, screen)?;
    let out = env.new_object("android/content/pm/ActivityInfo", "()V", ())?;
    java::set_text(env, out, "name", Some(&screen.class.replace('/', ".")))?;
    java::set_text(env, out, "packageName", Some(PACKAGE))?;
    java::set_text(env, out, "processName", Some(PACKAGE))?;
    java::set_text(env, out, "nonLocalizedLabel", Some(screen.label))?;
    env.set_field(out, "theme", ui::resource(env, "style", screen.theme)?)?;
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
            let (own, name) = (call.this(), call.method().name());
            match (&*name, &screen.more) {
                ("onPause", Some(more)) => (more.pause)(env, own)?,
                ("onActivityResult", Some(more)) => {
                    (more.result)(env, own, call.get(env, 0)?, call.get(env, 1)?, call.get(env, 2)?)?;
                }
                _ => {}
            }
            call.inherited(env)?;
            match (&*name, &screen.more) {
                ("onCreate", _) => {
                    (screen.open)(env, own)?;
                    if screen.theme == FULL {
                        ui::fit_bars(env, own)?;
                    }
                }
                ("onResume", Some(more)) => (more.resume)(env, own)?,
                _ => {}
            }
            Ok(Value::Void)
        };
        let all = [
            ("onCreate", "(Landroid/os/Bundle;)V"),
            ("onResume", "()V"),
            ("onPause", "()V"),
            ("onActivityResult", "(IILandroid/content/Intent;)V"),
        ];
        let used = if screen.more.is_some() { &all[..] } else { &all[..1] };
        let made = env.make_subclass(&spec, used, Arc::new(run));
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
        let name = |action: &str, scheme| screen_for(action, scheme, None).map(|s| s.label);
        let apk = screen_for("android.intent.action.VIEW", Some("content"), Some(install::TYPE));
        assert_eq!(apk.map(|s| s.label), Some("Install"));
        assert_eq!(name("android.intent.action.GET_CONTENT", None), Some("Files"));
        assert_eq!(name("android.intent.action.VIEW", Some("content")), Some("Share"));
        assert_eq!(name("android.intent.action.VIEW", Some("https")), None);
        assert_eq!(name("android.settings.WIFI_SETTINGS", None), Some("Settings"));
        assert_eq!(name("com.android.keychain.CHOOSER", None), Some("Certificates"));
        assert_eq!(name("android.intent.action.DIAL", Some("tel")), None);
    }
}
