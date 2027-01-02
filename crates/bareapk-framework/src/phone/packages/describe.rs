//! The manifest of an app that is only an entry: its name, its version, and the parts by which others find it. Nothing of it runs.

use bareapk_apk::manifest::{Element, attr};

use super::known::Role;
use super::pages::PAGES;

/// Resources in the APK of an entry, see [`file`](super::file).
pub(super) const LABEL: u32 = 0x7f01_0000;
pub(super) const ICON: u32 = 0x7f02_0000;
/// The description of a keyboard.
pub(super) const METHOD: u32 = 0x7f05_0000;

pub(super) const KEYBOARD: &str = "android.view.InputMethod";
const DEFAULT: &str = "DEFAULT";
const BROWSABLE: &str = "BROWSABLE";
const OPENABLE: &str = "OPENABLE";
const PACKAGE: &str = "package";
const APK: &str = "application/vnd.android.package-archive";

/// A filter. Actions and categories without a dot are those of `Intent`.
#[derive(Clone, Copy, Default)]
struct Filter {
    actions: &'static [&'static str],
    categories: &'static [&'static str],
    schemes: &'static [&'static str],
    types: &'static [&'static str],
    /// The system prefers one of its own apps to the others with this.
    priority: i32,
}

const fn on(actions: &'static [&'static str]) -> Filter {
    Filter { actions, categories: &[DEFAULT], schemes: &[], types: &[], priority: 0 }
}

const fn typed(actions: &'static [&'static str], types: &'static [&'static str]) -> Filter {
    Filter { types, ..on(actions) }
}

const fn linked(actions: &'static [&'static str], schemes: &'static [&'static str]) -> Filter {
    Filter { schemes, categories: &[DEFAULT, BROWSABLE], ..on(actions) }
}

/// The address of a file that an app gives to another one.
const FILES: &[&str] = &["content", "file"];
const WEB: &[&str] = &["http", "https"];
const TEXTS: &[&str] = &["text/html", "text/plain", "application/xhtml+xml"];
const PICTURES: &[&str] = &["image/*", "video/*"];
const PEOPLE: &[&str] = &[
    "vnd.android.cursor.dir/contact",
    "vnd.android.cursor.dir/person",
    "vnd.android.cursor.dir/phone",
    "vnd.android.cursor.dir/phone_v2",
    "vnd.android.cursor.dir/email_v2",
    "vnd.android.cursor.dir/postal-address_v2",
    "vnd.android.cursor.item/contact",
    "vnd.android.cursor.item/person",
    "vnd.android.cursor.item/phone",
    "vnd.android.cursor.item/phone_v2",
    "vnd.android.cursor.item/email_v2",
    "vnd.android.cursor.item/postal-address_v2",
];
const PERSON: &[&str] = &[
    "vnd.android.cursor.dir/contact",
    "vnd.android.cursor.dir/person",
    "vnd.android.cursor.dir/raw_contact",
    "vnd.android.cursor.item/contact",
    "vnd.android.cursor.item/person",
    "vnd.android.cursor.item/raw_contact",
];
const EVENT: &[&str] = &["vnd.android.cursor.dir/event", "vnd.android.cursor.item/event"];
const MESSAGE: &[&str] = &["sms", "smsto", "mms", "mmsto"];

/// What an app does for others, beside that it opens from the home screen.
fn filters(role: Role) -> &'static [Filter] {
    match role {
        Role::Browser => {
            const ALL: &[Filter] = &[
                linked(&["VIEW"], WEB),
                Filter { types: TEXTS, ..linked(&["VIEW"], WEB) },
                on(&["WEB_SEARCH"]),
                Filter { categories: &[DEFAULT, "APP_BROWSER"], ..on(&["MAIN"]) },
            ];
            ALL
        }
        Role::Calendar => {
            const ALL: &[Filter] = &[
                typed(&["EDIT", "INSERT", "VIEW"], EVENT),
                typed(&["VIEW"], &["time/epoch"]),
                Filter { categories: &[DEFAULT, "APP_CALENDAR"], ..on(&["MAIN"]) },
            ];
            ALL
        }
        Role::Camera => {
            const ALL: &[Filter] = &[on(&[
                "android.media.action.IMAGE_CAPTURE",
                "android.media.action.IMAGE_CAPTURE_SECURE",
                "android.media.action.STILL_IMAGE_CAMERA",
                "android.media.action.STILL_IMAGE_CAMERA_SECURE",
                "android.media.action.VIDEO_CAMERA",
                "android.media.action.VIDEO_CAPTURE",
            ])];
            ALL
        }
        Role::Certificates => {
            const ALL: &[Filter] =
                &[on(&["android.credentials.INSTALL", "android.credentials.INSTALL_AS_USER"])];
            ALL
        }
        Role::Clock => {
            const ALL: &[Filter] = &[Filter {
                categories: &[DEFAULT, "VOICE"],
                ..on(&[
                    "DISMISS_ALARM",
                    "DISMISS_TIMER",
                    "SET_ALARM",
                    "SET_TIMER",
                    "SHOW_ALARMS",
                    "SHOW_TIMERS",
                    "SNOOZE_ALARM",
                ])
            }];
            ALL
        }
        Role::Contacts => {
            const ALL: &[Filter] = &[
                typed(&["GET_CONTENT", "PICK"], PEOPLE),
                typed(&["EDIT", "INSERT", "INSERT_OR_EDIT", "VIEW"], PERSON),
                Filter {
                    schemes: &["mailto", "tel"],
                    ..on(&["com.android.contacts.action.SHOW_OR_CREATE_CONTACT"])
                },
                Filter { categories: &[DEFAULT, "APP_CONTACTS"], ..on(&["MAIN"]) },
            ];
            ALL
        }
        Role::Dialer => {
            const ALL: &[Filter] = &[
                on(&["DIAL"]),
                linked(&["DIAL", "VIEW"], &["tel"]),
                typed(&["VIEW"], &["vnd.android.cursor.dir/calls"]),
                on(&["CALL_BUTTON"]),
            ];
            ALL
        }
        Role::Documents => {
            const ANY: &[&str] = &["*/*"];
            const ALL: &[Filter] = &[
                Filter {
                    categories: &[DEFAULT, OPENABLE],
                    priority: 100,
                    ..typed(&["CREATE_DOCUMENT", "GET_CONTENT", "OPEN_DOCUMENT"], ANY)
                },
                on(&["OPEN_DOCUMENT_TREE", "VIEW_DOWNLOADS"]),
                typed(&["VIEW"], &["vnd.android.document/directory", "vnd.android.document/root"]),
            ];
            ALL
        }
        Role::Gallery => {
            const ALL: &[Filter] = &[
                Filter { schemes: FILES, ..typed(&["VIEW"], PICTURES) },
                typed(
                    &["PICK"],
                    &["image/*", "video/*", "vnd.android.cursor.dir/image", "vnd.android.cursor.dir/video"],
                ),
                Filter { categories: &[DEFAULT, OPENABLE], ..typed(&["GET_CONTENT"], PICTURES) },
                Filter { categories: &[DEFAULT, "APP_GALLERY"], ..on(&["MAIN"]) },
            ];
            ALL
        }
        Role::Home => {
            const ALL: &[Filter] = &[Filter { categories: &[DEFAULT, "HOME"], ..on(&["MAIN"]) }];
            ALL
        }
        Role::Installer => {
            const ALL: &[Filter] = &[
                Filter { schemes: FILES, ..typed(&["INSTALL_PACKAGE", "VIEW"], &[APK]) },
                Filter { schemes: &[PACKAGE], ..on(&["DELETE", "INSTALL_PACKAGE", "UNINSTALL_PACKAGE"]) },
            ];
            ALL
        }
        Role::Keys => {
            const ALL: &[Filter] = &[on(&["com.android.keychain.CHOOSER"])];
            ALL
        }
        Role::Media => {
            const PICK: &[&str] = &["android.provider.action.PICK_IMAGES"];
            const ALL: &[Filter] = &[on(PICK), typed(PICK, PICTURES)];
            ALL
        }
        Role::Messages => {
            const ALL: &[Filter] = &[
                linked(&["SENDTO", "VIEW"], MESSAGE),
                typed(&["SEND"], &["audio/*", "image/*", "text/plain", "text/x-vcard", "video/*"]),
                typed(&["SEND_MULTIPLE"], PICTURES),
                Filter { categories: &[DEFAULT, "APP_MESSAGING"], ..on(&["MAIN"]) },
            ];
            ALL
        }
        Role::Permissions => {
            const ALL: &[Filter] = &[
                on(&[
                    "android.app.role.action.REQUEST_ROLE",
                    "android.content.pm.action.REQUEST_PERMISSIONS",
                    "android.provider.Telephony.ACTION_CHANGE_DEFAULT",
                    "android.telecom.action.CHANGE_DEFAULT_DIALER",
                    "MANAGE_APP_PERMISSIONS",
                    "MANAGE_UNUSED_APPS",
                ]),
                Filter { schemes: &[PACKAGE], ..on(&["AUTO_REVOKE_PERMISSIONS"]) },
            ];
            ALL
        }
        Role::Settings => {
            const ALL: &[Filter] = &[on(&["MAIN"])];
            ALL
        }
        Role::Sounds => {
            const ALL: &[Filter] = &[on(&["RINGTONE_PICKER"])];
            ALL
        }
        Role::Telecom => {
            const ALL: &[Filter] = &[Filter { schemes: &["tel", "voicemail"], ..on(&["CALL"]) }];
            ALL
        }
        Role::Viewer => {
            const ALL: &[Filter] = &[Filter { schemes: FILES, ..typed(&["VIEW"], TEXTS) }];
            ALL
        }
        Role::Keyboard | Role::WebView | Role::Part(_) | Role::Other => &[],
    }
}

/// What the app for text messages has beside its activity. Without these parts Android does not take it for one.
const OF_MESSAGES: [(&str, &str, &str, Filter); 3] = [
    (
        "receiver",
        ".SmsDeliverReceiver",
        "android.permission.BROADCAST_SMS",
        on(&["android.provider.Telephony.SMS_DELIVER"]),
    ),
    (
        "receiver",
        ".MmsWapPushDeliverReceiver",
        "android.permission.BROADCAST_WAP_PUSH",
        typed(&["android.provider.Telephony.WAP_PUSH_DELIVER"], &["application/vnd.wap.mms-message"]),
    ),
    (
        "service",
        ".NoConfirmationSmsSendService",
        "android.permission.SEND_RESPOND_VIA_MESSAGE",
        Filter { schemes: MESSAGE, ..on(&["RESPOND_VIA_MESSAGE"]) },
    ),
];

/// The activity that other apps open, for a role that has one beside its main activity, and the permission that they need for it.
fn handler(role: Role) -> Option<(&'static str, Option<&'static str>)> {
    Some(match role {
        Role::Certificates => (".CertInstallerMain", None),
        Role::Clock => (".HandleApiCalls", Some("com.android.alarm.permission.SET_ALARM")),
        Role::Documents => (".picker.PickActivity", None),
        Role::Installer => (".InstallStart", None),
        Role::Keys => (".KeyChainActivity", None),
        Role::Media => ("com.android.providers.media.photopicker.PhotoPickerActivity", None),
        Role::Permissions => (".permission.ui.GrantPermissionsActivity", None),
        Role::Sounds => (".RingtonePickerActivity", None),
        Role::Telecom => (".components.UserCallActivity", Some("android.permission.CALL_PHONE")),
        Role::Viewer => (".HTMLViewerActivity", None),
        _ => return None,
    })
}

fn full(prefix: &str, name: &str) -> String {
    if name.contains('.') { name.to_owned() } else { format!("{prefix}{name}") }
}

fn named(tag: &str, name: &str) -> Element {
    Element::new(tag).with_text(attr::NAME, "name", name)
}

fn element(filter: &Filter) -> Element {
    let mut out = Element::new("intent-filter");
    if filter.priority != 0 {
        out = out.with_int(attr::PRIORITY, "priority", filter.priority);
    }
    for action in filter.actions {
        out = out.with_child(named("action", &full("android.intent.action.", action)));
    }
    for category in filter.categories {
        out = out.with_child(named("category", &full("android.intent.category.", category)));
    }
    let data = |id, name: &str, text: &str| Element::new("data").with_text(id, name, text);
    for scheme in filter.schemes {
        out = out.with_child(data(attr::SCHEME, "scheme", scheme));
    }
    for mime in filter.types {
        out = out.with_child(data(attr::MIME_TYPE, "mimeType", mime));
    }
    out
}

fn part(tag: &str, class: &str) -> Element {
    named(tag, class).with_bool(attr::EXPORTED, "exported", true)
}

/// The activities of the settings app beside the first one.
fn pages() -> impl Iterator<Item = Element> {
    const ON_REQUEST: Filter = on(&[
        "android.bluetooth.adapter.action.REQUEST_DISABLE",
        "android.bluetooth.adapter.action.REQUEST_DISCOVERABLE",
        "android.bluetooth.adapter.action.REQUEST_ENABLE",
    ]);
    let bluetooth = part("activity", ".bluetooth.RequestPermissionActivity")
        .with_text(attr::PERMISSION, "permission", "android.permission.BLUETOOTH_CONNECT")
        .with_child(element(&ON_REQUEST));
    let filter = |actions: &[&str], schemes: &'static [&'static str]| {
        let mut out = element(&Filter { schemes, ..on(&[]) });
        for action in actions {
            let name = if action.starts_with('.') {
                format!("android.settings{action}")
            } else {
                (*action).to_owned()
            };
            out = out.with_child(named("action", &name));
        }
        out
    };
    let pages = PAGES.iter().map(move |(class, alone, of_package)| {
        let mut out = part("activity", &format!(".{class}"));
        if !alone.is_empty() {
            out = out.with_child(filter(alone, &[]));
        }
        if !of_package.is_empty() {
            out = out.with_child(filter(of_package, &[PACKAGE]));
        }
        out
    });
    pages.chain([bluetooth])
}

/// The facts of an entry.
pub(super) struct Facts<'a> {
    pub package: &'a str,
    pub label: &'a str,
    pub role: Role,
    /// The class that opens from the home screen, or that of the keyboard.
    pub main: Option<&'a str>,
    pub shared_user: Option<&'a str>,
    pub version_name: &'a str,
    pub version_code: u64,
    pub target_sdk: i32,
    pub permissions: &'a [String],
}

/// Describes an app as its `AndroidManifest.xml` does.
pub(super) fn describe(facts: &Facts<'_>) -> Element {
    let role = facts.role;
    let mut application = Element::new("application")
        .with_resource(attr::LABEL, "label", LABEL, Some(facts.label))
        .with_resource(attr::ICON, "icon", ICON, None)
        .with_bool(attr::EXTRACT_NATIVE_LIBS, "extractNativeLibs", false)
        .with_bool(attr::SUPPORTS_RTL, "supportsRtl", true);
    let with_filters = |out: Element| filters(role).iter().fold(out, |out, f| out.with_child(element(f)));
    let handler = handler(role);
    if let Some(main) = facts.main.filter(|_| role != Role::Keyboard) {
        const ICON_OF_HOME: Filter = Filter { categories: &["LAUNCHER"], ..on(&["MAIN"]) };
        let mut out = part("activity", main);
        // A home screen has no icon on itself.
        if role != Role::Home {
            out = out.with_child(element(&ICON_OF_HOME));
        }
        application = application.with_child(if handler.is_none() { with_filters(out) } else { out });
    }
    if let Some((class, permission)) = handler {
        let mut out = part("activity", class);
        if let Some(permission) = permission {
            out = out.with_text(attr::PERMISSION, "permission", permission);
        }
        application = application.with_child(with_filters(out));
    }
    match role {
        Role::Settings => application = pages().fold(application, Element::with_child),
        Role::Keyboard => {
            let about =
                named("meta-data", "android.view.im").with_resource(attr::RESOURCE, "resource", METHOD, None);
            let service = part("service", facts.main.unwrap_or(".Service"))
                .with_text(attr::PERMISSION, "permission", "android.permission.BIND_INPUT_METHOD")
                .with_child(element(&Filter { categories: &[], ..on(&[KEYBOARD]) }))
                .with_child(about);
            application = application.with_child(service);
        }
        Role::Messages => {
            for (tag, class, permission, filter) in &OF_MESSAGES {
                let own = part(tag, class).with_text(attr::PERMISSION, "permission", permission);
                application = application.with_child(own.with_child(element(filter)));
            }
        }
        Role::Media => {
            for authorities in ["media", "com.android.providers.media.documents"] {
                application = application.with_child(provider(authorities));
            }
        }
        Role::Part(all) => {
            for authorities in all {
                application = application.with_child(provider(authorities));
            }
        }
        _ => {}
    }
    let sdk = Element::new("uses-sdk")
        .with_int(attr::MIN_SDK_VERSION, "minSdkVersion", facts.target_sdk.min(OLDEST))
        .with_int(attr::TARGET_SDK_VERSION, "targetSdkVersion", facts.target_sdk);
    let mut out = Element::new("manifest")
        .with_plain("package", facts.package)
        .with_int(attr::VERSION_CODE, "versionCode", facts.version_code as i32)
        .with_text(attr::VERSION_NAME, "versionName", facts.version_name)
        .with_int(attr::COMPILE_SDK_VERSION, "compileSdkVersion", facts.target_sdk);
    let major = (facts.version_code >> 32) as i32;
    if major != 0 {
        out = out.with_int(attr::VERSION_CODE_MAJOR, "versionCodeMajor", major);
    }
    if let Some(user) = facts.shared_user {
        out = out.with_text(attr::SHARED_USER_ID, "sharedUserId", user);
    }
    out = out.with_child(sdk);
    for permission in facts.permissions {
        out = out.with_child(named("uses-permission", permission));
    }
    out.with_child(application)
}

/// The oldest Android for which apps of today are made.
const OLDEST: i32 = 24;

fn provider(authorities: &str) -> Element {
    const DOCUMENTS: &str = ".documents";
    let class = format!(".{}Provider", authorities.split(['.', ';']).next_back().unwrap_or_default());
    let out = part("provider", &class).with_text(attr::AUTHORITIES, "authorities", authorities).with_bool(
        attr::GRANT_URI_PERMISSIONS,
        "grantUriPermissions",
        true,
    );
    if !authorities.ends_with(DOCUMENTS) {
        return out;
    }
    let filter = Filter { categories: &[], ..on(&["android.content.action.DOCUMENTS_PROVIDER"]) };
    out.with_text(attr::PERMISSION, "permission", "android.permission.MANAGE_DOCUMENTS")
        .with_child(element(&filter))
}

#[cfg(test)]
mod tests {
    use bareapk_apk::manifest::Manifest;

    use super::*;

    fn read(role: Role, main: Option<&str>) -> Manifest {
        let facts = Facts {
            package: "com.example.other",
            label: "Other",
            role,
            main,
            shared_user: None,
            version_name: "1.0",
            version_code: 1 << 32 | 7,
            target_sdk: 34,
            permissions: &["android.permission.INTERNET".to_owned()],
        };
        Manifest::from_element(&describe(&facts)).unwrap()
    }

    #[test]
    fn an_entry_has_the_facts_of_an_app() {
        let app = read(Role::Other, Some(".Main"));
        assert_eq!((app.version_code, app.version_name.as_deref()), (1 << 32 | 7, Some("1.0")));
        assert_eq!((app.target_sdk, app.min_sdk, app.permissions.len()), (34, 24, 1));
        assert_eq!(app.main_activity().map(|a| a.name.as_str()), Some("com.example.other.Main"));
        assert_eq!(app.application.attributes.text(attr::LABEL).as_deref(), Some("Other"));
        // One that nobody opens has no activity at all.
        assert!(read(Role::Part(&["a;b"]), None).activities.is_empty());
    }

    #[test]
    fn roles_have_the_parts_that_others_look_for() {
        let has = |role, action: &str| {
            let app = read(role, Some(".Main"));
            app.activities.iter().any(|a| a.exported && a.filters.iter().any(|f| f.has_action(action)))
        };
        assert!(has(Role::Settings, "android.settings.WIFI_SETTINGS"));
        assert!(has(Role::Clock, "android.intent.action.SET_TIMER"));
        assert!(has(Role::Settings, "android.bluetooth.adapter.action.REQUEST_ENABLE"));
        assert!(has(Role::Dialer, "android.intent.action.DIAL"));
        assert!(has(Role::Camera, "android.media.action.IMAGE_CAPTURE"));
        let keyboard = read(Role::Keyboard, Some("com.example.Keys"));
        assert!(keyboard.services[0].filters[0].has_action(KEYBOARD));
        assert_eq!(keyboard.services[0].meta_data[0].value.data, METHOD);
        let parts = read(Role::Part(&["contacts;com.android.contacts"]), None);
        assert_eq!(parts.providers[0].authorities, ["contacts", "com.android.contacts"]);
    }
}
