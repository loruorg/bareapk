//! Screens that belong to the system of a phone and not to an app: the file picker, sharing, settings and the question for
//! a permission. They are activities of the package `android` in the process of the app, and their code is here.

mod calendar;
mod contacts;
mod files;
mod form;
mod home;
pub(crate) mod permissions;
mod settings;
mod share;
mod switches;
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
    /// A picture of the platform. It must be seen on a dark and on a bright home screen.
    icon: Option<&'static str>,
    open: Open,
    /// What it does when it comes to the front, when it leaves it, and with the result of another activity.
    more: Option<More>,
}

struct More {
    resume: Open,
    pause: Open,
    /// The activity, the request code and the result code.
    result: fn(&Env, Ref, i32, i32) -> Result<(), Thrown>,
}

/// A theme that shows what lies below, for screens that are a dialog.
const DIALOG: &str = "Theme_Translucent_NoTitleBar";
const FULL: &str = "Theme_DeviceDefault_DayNight";

static SCREENS: [Screen; 7] = [
    Screen {
        class: "com/bareapk/system/Files",
        label: "Files",
        theme: FULL,
        icon: Some("ic_menu_archive"),
        open: files::open,
        more: None,
    },
    Screen {
        class: "com/bareapk/system/Share",
        label: "Share",
        theme: DIALOG,
        icon: None,
        open: share::open,
        more: None,
    },
    Screen {
        class: "com/bareapk/system/Settings",
        label: "Settings",
        theme: FULL,
        icon: Some("ic_menu_preferences"),
        open: settings::open,
        more: None,
    },
    Screen {
        class: "com/bareapk/system/Permissions",
        label: "Permissions",
        theme: DIALOG,
        icon: None,
        open: permissions::open,
        more: None,
    },
    Screen {
        class: "com/bareapk/system/Home",
        label: "Home",
        theme: FULL,
        icon: None,
        open: home::open,
        more: Some(More { resume: home::resume, pause: home::pause, result: home::result }),
    },
    Screen {
        class: "com/bareapk/system/Contacts",
        label: "Contacts",
        theme: FULL,
        icon: Some("ic_menu_allfriends"),
        open: contacts::open,
        more: None,
    },
    Screen {
        class: "com/bareapk/system/Calendar",
        label: "Calendar",
        theme: FULL,
        icon: Some("ic_menu_my_calendar"),
        open: calendar::open,
        more: None,
    },
];

/// The package of the screens.
pub(crate) const PACKAGE: &str = "android";
/// The class of the home screen.
pub(crate) const HOME: &str = "com.bareapk.system.Home";
/// `PackageManager.ACTION_REQUEST_PERMISSIONS`.
pub(crate) const ASK: &str = "android.content.pm.action.REQUEST_PERMISSIONS";

/// The screen for people or events, if an intent is about them. `about` is its type or its address.
fn screen_about(action: &str, about: &str) -> Option<&'static Screen> {
    const ACTIONS: [&str; 7] = [
        "android.intent.action.EDIT",
        "android.intent.action.GET_CONTENT",
        "android.intent.action.INSERT",
        "android.intent.action.INSERT_OR_EDIT",
        "android.intent.action.PICK",
        "android.intent.action.VIEW",
        "com.android.contacts.action.SHOW_OR_CREATE_CONTACT",
    ];
    if !ACTIONS.contains(&action) {
        return None;
    }
    if contacts::is_about(about) {
        return Some(&SCREENS[5]);
    }
    calendar::is_about(about).then(|| &SCREENS[6])
}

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
        Some((package, class)) if package == settings::OF_PHONES => {
            // The page is lost with the name of the class, so the intent gets its action.
            let action = env.new_string(settings::action_of(&class))?;
            let types = "(Ljava/lang/String;)Landroid/content/Intent;";
            env.call::<Ref>(intent, "setAction", types, (action,))?;
            Some(&SCREENS[2])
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
            let address = java::string(env, env.field(intent, "mData")?)?;
            let kind = java::text_field(env, intent, "mType")?;
            let action = java::text_field(env, intent, "mAction")?.unwrap_or_default();
            let about = [kind, address].into_iter().flatten().find_map(|about| screen_about(&action, &about));
            about.or_else(|| screen_for(&action, scheme.as_deref()))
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
    ["Files", "Contacts", "Calendar", "Settings"]
        .iter()
        .filter_map(|label| SCREENS.iter().find(|s| s.label == *label))
        .try_for_each(|screen| each(info(env, screen)?))
}

/// Opens a screen by its label, over another one.
fn start(env: &Env, activity: Ref, label: &str) -> Result<(), Thrown> {
    let Some(screen) = SCREENS.iter().find(|s| s.label == label) else { return Ok(()) };
    let action = env.new_string("android.intent.action.MAIN")?;
    let intent = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (action,))?;
    let types = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
    let class = env.new_string(&screen.class.replace('/', "."))?;
    env.call::<Ref>(intent, "setClassName", types, (env.new_string(PACKAGE)?, class))?;
    env.call(activity, "startActivity", "(Landroid/content/Intent;)V", (intent,))
}

/// `ActivityInfo` of the home screen.
pub(crate) fn home(env: &Env) -> Result<Ref, Thrown> {
    info(env, &SCREENS[4])
}

/// `ActivityInfo` of the screen where a person chooses one of several activities.
pub(crate) fn resolver(env: &Env) -> Result<Ref, Thrown> {
    info(env, &SCREENS[1])
}

/// The number of a picture of the platform, or 0 for no picture if this version does not have it.
fn drawable(env: &Env, name: &str) -> Result<i32, Thrown> {
    let class = "android/content/res/Resources";
    let resources: Ref = env.call_static(class, "getSystem", "()Landroid/content/res/Resources;", ())?;
    let types = "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)I";
    let args = (env.new_string(name)?, env.new_string("drawable")?, env.new_string(PACKAGE)?);
    env.call(resources, "getIdentifier", types, args)
}

fn info(env: &Env, screen: &'static Screen) -> Result<Ref, Thrown> {
    prepare(env, screen)?;
    let out = env.new_object("android/content/pm/ActivityInfo", "()V", ())?;
    java::set_text(env, out, "name", Some(&screen.class.replace('/', ".")))?;
    java::set_text(env, out, "packageName", Some(PACKAGE))?;
    java::set_text(env, out, "processName", Some(PACKAGE))?;
    java::set_text(env, out, "nonLocalizedLabel", Some(screen.label))?;
    env.set_field(out, "theme", ui::style(env, screen.theme)?)?;
    if let Some(icon) = screen.icon {
        env.set_field(out, "icon", drawable(env, icon)?)?;
    }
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
                    (more.result)(env, own, call.get(env, 0)?, call.get(env, 1)?)?;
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
        let name = |action: &str, scheme| screen_for(action, scheme).map(|s| s.label);
        assert_eq!(name("android.intent.action.GET_CONTENT", None), Some("Files"));
        assert_eq!(name("android.intent.action.VIEW", Some("content")), Some("Share"));
        assert_eq!(name("android.intent.action.VIEW", Some("https")), None);
        assert_eq!(name("android.settings.WIFI_SETTINGS", None), Some("Settings"));
        assert_eq!(name("android.intent.action.DIAL", Some("tel")), None);
        let about = |action: &str, about: &str| screen_about(action, about).map(|s| s.label);
        let pick = "android.intent.action.PICK";
        assert_eq!(about(pick, "content://com.android.contacts/contacts"), Some("Contacts"));
        assert_eq!(about("android.intent.action.INSERT", "vnd.android.cursor.item/event"), Some("Calendar"));
        assert_eq!(about(pick, "image/*"), None);
    }
}
