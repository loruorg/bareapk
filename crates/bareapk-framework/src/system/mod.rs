//! Screens that belong to the system of a phone and not to an app: the file picker, sharing, settings and the question for
//! a permission. They are activities of the package `android` in the process of the app, and their code is here.

mod admin;
mod bluetooth;
pub(crate) mod browser;
mod calendar;
mod capture;
mod clock;
mod consent;
mod contacts;
mod files;
mod form;
mod home;
mod install;
mod keys;
mod lock;
pub(crate) mod permissions;
mod places;
mod print;
mod roles;
mod settings;
mod share;
mod sounds;
mod switches;
mod ui;
mod uninstall;
mod vpn;
mod work;

use std::sync::Arc;

use bareapk_vm::{ClassSpec, Env, Invocation, Ref, Thrown, Value};

use crate::java;
use crate::natives::os::looper;
use crate::phone::packages::Role;
use crate::session::Session;

/// What a screen does when it opens. It gets its activity.
type Open = fn(&Env, Ref) -> Result<(), Thrown>;

/// What a screen does when the back key is pressed. It gives false when the key closes the screen.
type Back = fn(&Env, Ref) -> Result<bool, Thrown>;

struct Screen {
    /// With slashes.
    class: &'static str,
    label: &'static str,
    /// Name of the style.
    theme: &'static str,
    /// A picture of the platform. It must be seen on a dark and on a bright home screen.
    icon: Option<&'static str>,
    open: Open,
    /// What it does when it comes to the front, when it leaves it, and with the result of another activity.
    more: Option<More>,
    /// What the back key does. Without it, or when it gives false, the key closes the screen.
    back: Option<Back>,
}

struct More {
    resume: Open,
    pause: Open,
    /// The activity, the request code, the result code and the intent with the result.
    result: fn(&Env, Ref, i32, i32, Ref) -> Result<(), Thrown>,
}

/// A theme that shows what lies below, for screens that are a dialog.
const ACTIVITY: &str = "android/app/Activity";
const DIALOG: &str = "Theme.Translucent.NoTitleBar";
const FULL: &str = "Theme.DeviceDefault.DayNight";

static SCREENS: [Screen; 20] = [
    Screen {
        class: "com/android/internal/app/Files",
        label: "Files",
        theme: FULL,
        icon: Some("ic_menu_archive"),
        open: files::open,
        more: None,
        back: Some(files::back),
    },
    Screen {
        class: "com/android/internal/app/Share",
        label: "Share",
        theme: DIALOG,
        icon: None,
        open: share::open,
        more: None,
        back: None,
    },
    Screen {
        class: "com/android/internal/app/Settings",
        label: "Settings",
        theme: FULL,
        icon: Some("ic_menu_preferences"),
        open: settings::open,
        more: None,
        back: None,
    },
    Screen {
        class: "com/android/internal/app/Permissions",
        label: "Permissions",
        theme: DIALOG,
        icon: None,
        open: permissions::open,
        more: None,
        back: None,
    },
    Screen {
        class: "com/android/internal/app/Home",
        label: "Home",
        theme: FULL,
        icon: None,
        open: home::open,
        more: Some(More { resume: home::resume, pause: home::pause, result: home::result }),
        back: None,
    },
    Screen {
        class: "com/android/internal/app/Print",
        label: "Print",
        theme: FULL,
        icon: None,
        open: print::open,
        more: Some(More { resume: print::resume, pause: print::pause, result: print::result }),
        back: None,
    },
    Screen {
        class: "com/android/internal/app/Keys",
        label: "Certificates",
        theme: DIALOG,
        icon: None,
        open: keys::open,
        more: None,
        back: None,
    },
    Screen {
        class: "com/android/internal/app/Install",
        label: "Install",
        theme: DIALOG,
        icon: None,
        open: install::open,
        more: None,
        back: None,
    },
    Screen {
        class: "com/android/internal/app/Vpn",
        label: "VPN",
        theme: DIALOG,
        icon: None,
        open: vpn::open,
        more: None,
        back: None,
    },
    Screen {
        class: "com/android/internal/app/Contacts",
        label: "Contacts",
        theme: FULL,
        icon: Some("ic_menu_allfriends"),
        open: contacts::open,
        more: None,
        back: None,
    },
    Screen {
        class: "com/android/internal/app/Calendar",
        label: "Calendar",
        theme: FULL,
        icon: Some("ic_menu_my_calendar"),
        open: calendar::open,
        more: None,
        back: None,
    },
    Screen {
        class: "com/android/internal/app/Admin",
        label: "Administrator",
        theme: DIALOG,
        icon: None,
        open: admin::open,
        more: None,
        back: None,
    },
    Screen {
        class: "com/android/internal/app/Browser",
        label: "Browser",
        theme: DIALOG,
        icon: None,
        open: browser::open,
        more: None,
        back: None,
    },
    Screen {
        class: "com/android/internal/app/Sounds",
        label: "Sounds",
        theme: FULL,
        icon: None,
        open: sounds::open,
        more: None,
        back: None,
    },
    Screen {
        class: "com/android/internal/app/Roles",
        label: "Default app",
        theme: DIALOG,
        icon: None,
        open: roles::open,
        more: None,
        back: None,
    },
    Screen {
        class: "com/android/internal/app/Consent",
        label: "Files of others",
        theme: DIALOG,
        icon: None,
        open: consent::open,
        more: None,
        back: None,
    },
    Screen {
        class: "com/android/internal/app/Uninstall",
        label: "Uninstall",
        theme: DIALOG,
        icon: None,
        open: uninstall::open,
        more: None,
        back: None,
    },
    Screen {
        class: "com/android/internal/app/Clock",
        label: "Clock",
        theme: FULL,
        icon: Some("ic_menu_recent_history"),
        open: clock::open,
        more: None,
        back: None,
    },
    Screen {
        class: "com/android/internal/app/Lock",
        label: "Screen lock",
        theme: DIALOG,
        icon: None,
        open: lock::open,
        more: None,
        back: None,
    },
    Screen {
        class: "com/android/internal/app/Bluetooth",
        label: "Bluetooth",
        theme: DIALOG,
        icon: None,
        open: bluetooth::open,
        more: None,
        back: None,
    },
];

pub(crate) use ui::resource;

use crate::services::package::uninstall::ACTION as REMOVE;

/// The package of the screens.
pub(crate) const PACKAGE: &str = "android";
/// The class of the home screen.
pub(crate) const HOME: &str = "com.android.internal.app.Home";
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
        return Some(&SCREENS[9]);
    }
    calendar::is_about(about).then(|| &SCREENS[10])
}

/// The screen for an intent that names no component. `scheme` is that of its data, and `mime` its type.
fn screen_for(action: &str, scheme: Option<&str>, mime: Option<&str>) -> Option<&'static Screen> {
    let at = match action {
        "android.intent.action.INSTALL_PACKAGE" => 7,
        "android.intent.action.VIEW" if mime == Some(install::TYPE) => 7,
        "android.intent.action.DELETE" | REMOVE if scheme == Some("package") => 16,
        "android.intent.action.VIEW" if mime.is_some_and(files::has_type) => 0,
        "android.intent.action.GET_CONTENT"
        | "android.intent.action.OPEN_DOCUMENT"
        | "android.intent.action.OPEN_DOCUMENT_TREE"
        | "android.intent.action.CREATE_DOCUMENT"
        | "android.intent.action.PICK"
        | "android.intent.action.VIEW_DOWNLOADS"
        | "android.provider.action.PICK_IMAGES" => 0,
        "android.intent.action.CHOOSER"
        | "android.intent.action.SEND"
        | "android.intent.action.SEND_MULTIPLE" => 1,
        "android.intent.action.VIEW" | "android.intent.action.EDIT" => {
            return matches!(scheme, Some("content" | "file")).then(|| &SCREENS[1]);
        }
        ASK => 3,
        keys::ACTION => 6,
        admin::ACTION => 11,
        sounds::ACTION => 13,
        roles::ACTION | roles::OF_MESSAGES | roles::OF_CALLS => 14,
        lock::CONFIRM => 18,
        bluetooth::ON | bluetooth::OFF => 19,
        _ if settings::has(action) => 2,
        _ if capture::is_one(action) => 0,
        _ if clock::is_one(action) => 17,
        _ => return None,
    };
    Some(&SCREENS[at])
}

/// If an intent asks for the home screen.
fn is_for_home(env: &Env, intent: Ref) -> Result<bool, Thrown> {
    let category = env.new_string("android.intent.category.HOME")?;
    env.call(intent, "hasCategory", "(Ljava/lang/String;)Z", (category,))
}

/// `ActivityInfo` of the screen that answers an intent, or None if there is none. `is_answered` says that an app answers it
/// too: an app that is a home screen takes the place of this one.
pub(crate) fn resolve(env: &Env, intent: Ref, is_answered: bool) -> Result<Option<Ref>, Thrown> {
    let component: Ref = env.field(intent, "mComponent")?;
    let screen = match crate::services::package::component_name(env, component)? {
        Some((package, class)) if package == PACKAGE => {
            let class = class.replace('.', "/");
            SCREENS.iter().find(|s| s.class == class)
        }
        Some((package, _)) if package == vpn::PACKAGE => Some(&SCREENS[8]),
        Some((package, _)) if package == files::OF_PHONES => Some(&SCREENS[0]),
        Some((package, class)) if package == settings::OF_PHONES => {
            // The page is lost with the name of the class, so the intent gets its action.
            let action = env.new_string(settings::action_of(&class))?;
            let types = "(Ljava/lang/String;)Landroid/content/Intent;";
            env.call::<Ref>(intent, "setAction", types, (action,))?;
            Some(&SCREENS[2])
        }
        Some(_) => None,
        None => {
            let package = java::text_field(env, intent, "mPackage")?;
            if package.as_deref().is_some_and(|p| p != PACKAGE && !p.starts_with("com.android.")) {
                return Ok(None);
            }
            let scheme = env.call(intent, "getScheme", "()Ljava/lang/String;", ())?;
            let scheme = java::string(env, scheme)?;
            let address = java::string(env, env.field(intent, "mData")?)?;
            let mime = java::text_field(env, intent, "mType")?;
            let action = java::text_field(env, intent, "mAction")?.unwrap_or_default();
            if package.as_deref() == Some(files::OF_PHONES) && action == "android.intent.action.MAIN" {
                return info(env, &SCREENS[0]).map(Some);
            }
            if matches!(&*action, bluetooth::ON | bluetooth::OFF) && !bluetooth::exists(env) {
                return Ok(None);
            }
            if action == "android.intent.action.MAIN" && is_for_home(env, intent)? {
                return if is_answered { Ok(None) } else { home(env).map(Some) };
            }
            let mut subjects = [mime.as_deref(), address.as_deref()].into_iter().flatten();
            let about = subjects.find_map(|about| screen_about(&action, about));
            match about.or_else(|| screen_for(&action, scheme.as_deref(), mime.as_deref())) {
                // The app that a link belongs to opens it, and nobody is asked.
                None if !is_answered && browser::address(env, intent)?.is_some() => Some(&SCREENS[12]),
                screen => screen,
            }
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
    ["Files", "Contacts", "Calendar", "Clock", "Settings"]
        .iter()
        .filter_map(|label| SCREENS.iter().find(|s| s.label == *label))
        .try_for_each(|screen| each(info(env, screen)?))
}

/// `ActivityInfo` of the screen that opens in the place of an app of the phone, when a person starts that app.
pub(crate) fn screen_of(env: &Env, role: Role) -> Result<Option<Ref>, Thrown> {
    let label = match role {
        Role::Calendar => "Calendar",
        Role::Clock => "Clock",
        Role::Contacts => "Contacts",
        Role::Documents => "Files",
        Role::Home => "Home",
        Role::Settings => "Settings",
        _ => return Ok(None),
    };
    SCREENS.iter().find(|screen| screen.label == label).map(|screen| info(env, screen)).transpose()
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

/// An intent for the question if an app may change files of others.
pub(crate) fn consent_intent(env: &Env) -> Result<Ref, Thrown> {
    intent_for(env, &SCREENS[15])
}

/// Opens the clock for an alarm or a timer whose time has come.
pub(crate) fn ring(env: &Env, id: u64) -> Result<(), Thrown> {
    let intent = intent_for(env, &SCREENS[17])?;
    let types = "(Ljava/lang/String;I)Landroid/content/Intent;";
    env.call::<Ref>(intent, "putExtra", types, (env.new_string(clock::RINGS)?, id as i32))?;
    open_over(env, intent)
}

/// Opens the question for the PIN, for a question of `BiometricPrompt` with this number.
pub(crate) fn ask_for_pin(env: &Env, number: i64) -> Result<(), Thrown> {
    let intent = intent_for(env, &SCREENS[18])?;
    let types = "(Ljava/lang/String;J)Landroid/content/Intent;";
    env.call::<Ref>(intent, "putExtra", types, (env.new_string(lock::NUMBER)?, number))?;
    open_over(env, intent)
}

/// Closes the screen with a question for the PIN, whichever process shows it.
pub(crate) fn close_pin(session: &Session, number: i64) {
    for vm in session.processes.runtimes() {
        if let Some(main) = looper::main(&vm) {
            main.post(move |env| lock::close(env, number));
        }
    }
}

/// Opens a screen over the app.
fn open_over(env: &Env, intent: Ref) -> Result<(), Thrown> {
    // `Intent.FLAG_ACTIVITY_NEW_TASK`.
    env.call::<Ref>(intent, "addFlags", "(I)Landroid/content/Intent;", (0x1000_0000,))?;
    let types = "()Landroid/app/Application;";
    let app: Ref = env.call_static("android/app/ActivityThread", "currentApplication", types, ())?;
    env.call(app, "startActivity", "(Landroid/content/Intent;)V", (intent,))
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
    if let Some(icon) = screen.icon {
        env.set_field(out, "icon", ui::resource(env, "drawable", icon)?)?;
    }
    if screen.class == SCREENS[17].class {
        java::set_text(env, out, "permission", Some(clock::PERMISSION))?;
    }
    env.set_field(out, "exported", true)?;
    env.set_field(out, "enabled", true)?;
    // `ActivityInfo.FLAG_HARDWARE_ACCELERATED`.
    env.set_field(out, "flags", 0x200)?;
    // The screens lay themselves out again and do not start again when the device is turned.
    env.set_field(out, "configChanges", -1)?;
    env.set_field(out, "screenOrientation", -1)?;
    env.set_field(out, "applicationInfo", crate::services::package::platform::application(env, PACKAGE)?)?;
    Ok(out)
}

/// Makes the classes of all screens, in a process that opens them for another one.
pub(crate) fn prepare_all(env: &Env) -> Result<(), Thrown> {
    SCREENS.iter().try_for_each(|screen| prepare(env, screen))
}

/// Makes the class of a screen when it is first needed.
fn prepare(env: &Env, screen: &'static Screen) -> Result<(), Thrown> {
    if let Err(thrown) = env.find_class(screen.class) {
        env.catch(thrown);
        let spec = ClassSpec {
            name: screen.class,
            superclass: ACTIVITY,
            interfaces: &[],
            constructor_of: ACTIVITY,
            has_peer: false,
        };
        let run = move |env: &Env, call: &Invocation<'_>| {
            let (own, name) = (call.this(), call.method().name());
            if &*name == "onBackPressed"
                && let Some(back) = screen.back
                && back(env, own)?
            {
                return Ok(Value::Void);
            }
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
        let mut used = if screen.more.is_some() { all.to_vec() } else { all[..1].to_vec() };
        used.extend(screen.back.map(|_| ("onBackPressed", "()V")));
        let made = env.make_subclass(&spec, &used, Arc::new(run));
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
        let about = |action: &str, about: &str| screen_about(action, about).map(|s| s.label);
        let pick = "android.intent.action.PICK";
        assert_eq!(about(pick, "content://com.android.contacts/contacts"), Some("Contacts"));
        assert_eq!(about("android.intent.action.INSERT", "vnd.android.cursor.item/event"), Some("Calendar"));
        assert_eq!(about(pick, "image/*"), None);
    }
}
