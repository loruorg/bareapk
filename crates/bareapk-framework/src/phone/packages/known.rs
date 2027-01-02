//! Apps that many phones have: what they do, where their files are and who may see them. The phone has the usual ones of Android
//! without an entry, because apps count on them.

/// What an app of the phone does for others. A phone has one app for most of these, and one of Android when nobody names another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Role {
    Browser,
    Calendar,
    Camera,
    /// It installs certificates.
    Certificates,
    Clock,
    Contacts,
    Dialer,
    Documents,
    Gallery,
    Home,
    Installer,
    /// It lets a person choose a key.
    Keys,
    Keyboard,
    Media,
    Messages,
    Permissions,
    Settings,
    Sounds,
    /// It starts calls.
    Telecom,
    /// It shows a file with text.
    Viewer,
    WebView,
    /// A provider, and another app that nobody opens.
    Part(&'static [&'static str]),
    /// An app that a person opens from the home screen, and that other apps do not need.
    Other,
}

/// When a phone has an app that nobody has named.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Usual {
    Always,
    /// When nothing else has its role.
    Alone,
    WithBluetooth,
    WithModem,
    /// Like [`Usual::Alone`], on a phone with a modem.
    AloneWithModem,
    WithNfc,
    Never,
}

pub(super) struct Known {
    pub package: &'static str,
    pub label: &'static str,
    pub role: Role,
    /// The class that the home screen opens, without the package if it begins with a dot. Empty for an app that is not there.
    pub main: &'static str,
    /// The folder of its APK. The file has the name of the folder.
    pub folder: &'static str,
    pub user: User,
    pub usual: Usual,
}

/// Whom an app of the system runs as, which also says who has signed it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum User {
    /// A user of its own, and a key of its own.
    Own,
    /// The same, but all apps see it.
    Open,
    /// A user of its own. It has the key of the platform, so all apps see it.
    Platform,
    /// A user of the platform, with its key.
    Shared(&'static str, i32),
}

const SYSTEM: User = User::Shared("android.uid.system", 1000);
const PHONE: User = User::Shared("android.uid.phone", 1001);
const BLUETOOTH: User = User::Shared("android.uid.bluetooth", 1002);
const NFC: User = User::Shared("android.uid.nfc", 1027);

/// The web view of a phone.
pub(crate) const WEB_VIEW: &str = "com.google.android.webview";
/// The class of the keyboard of Android, also of the one from Google.
const LATIN: &str = "com.android.inputmethod.latin.LatinIME";

const fn one(
    package: &'static str,
    label: &'static str,
    role: Role,
    main: &'static str,
    folder: &'static str,
    user: User,
    usual: Usual,
) -> Known {
    Known { package, label, role, main, folder, user, usual }
}

use Role as R;
use User::{Open, Own, Platform};
use Usual::{Alone, AloneWithModem, Always, Never, WithBluetooth, WithModem, WithNfc};

/// The first app with a role is the one that a phone has when nobody names another.
#[rustfmt::skip]
pub(super) static KNOWN: [Known; 82] = [
    one("com.android.settings", "Settings", R::Settings, ".Settings", "/system_ext/priv-app/Settings", SYSTEM, Always),
    one("com.android.systemui", "System UI", R::Part(&[]), "", "/system_ext/priv-app/SystemUI", Platform, Always),
    one("com.android.permissioncontroller", "Permission controller", R::Permissions, "", "/apex/com.android.permission/priv-app/PermissionController", Open, Always),
    one("com.android.packageinstaller", "Package installer", R::Installer, "", "/system/priv-app/PackageInstaller", Platform, Always),
    one("com.android.documentsui", "Files", R::Documents, ".LauncherActivity", "/system/priv-app/DocumentsUI", Platform, Always),
    one("com.android.externalstorage", "External Storage", R::Part(&["com.android.externalstorage.documents"]), "", "/system/priv-app/ExternalStorageProvider", Platform, Always),
    one("com.android.providers.media.module", "Media", R::Media, "", "/apex/com.android.mediaprovider/priv-app/MediaProvider", Open, Always),
    one("com.android.providers.downloads", "Download Manager", R::Part(&["downloads", "com.android.providers.downloads.documents"]), "", "/system/priv-app/DownloadProvider", Open, Always),
    one("com.android.providers.contacts", "Contacts Storage", R::Part(&["contacts;com.android.contacts", "call_log"]), "", "/system/priv-app/ContactsProvider", Open, Always),
    one("com.android.providers.calendar", "Calendar Storage", R::Part(&["com.android.calendar"]), "", "/system/priv-app/CalendarProvider", Open, Always),
    one("com.android.providers.settings", "Settings Storage", R::Part(&["settings"]), "", "/system/priv-app/SettingsProvider", SYSTEM, Always),
    one("com.android.providers.userdictionary", "User Dictionary", R::Part(&["user_dictionary"]), "", "/system/app/UserDictionaryProvider", Own, Always),
    one("com.android.providers.blockednumber", "Blocked Numbers Storage", R::Part(&["com.android.blockednumber"]), "", "/system/priv-app/BlockedNumberProvider", Open, Always),
    one("com.android.keychain", "Key Chain", R::Keys, "", "/system/app/KeyChain", SYSTEM, Always),
    one("com.android.certinstaller", "Certificate Installer", R::Certificates, "", "/system/app/CertInstaller", Platform, Always),
    one("com.android.vpndialogs", "VpnDialogs", R::Part(&[]), "", "/system/priv-app/VpnDialogs", Platform, Always),
    one("com.android.printspooler", "Print Spooler", R::Part(&[]), "", "/system/app/PrintSpooler", Own, Always),
    one("com.android.soundpicker", "Sounds", R::Sounds, "", "/system/app/SoundPicker", Own, Always),
    one("com.android.inputdevices", "Input Devices", R::Part(&[]), "", "/system/priv-app/InputDevices", SYSTEM, Always),
    one("com.android.location.fused", "Fused Location", R::Part(&[]), "", "/system/priv-app/FusedLocation", SYSTEM, Always),
    one("com.android.wallpaperbackup", "com.android.wallpaperbackup", R::Part(&[]), "", "/system/app/WallpaperBackup", SYSTEM, Always),
    one("com.android.htmlviewer", "HTML Viewer", R::Viewer, "", "/system/app/HTMLViewer", Own, Always),
    one("com.android.bluetooth", "Bluetooth", R::Part(&[]), "", "/apex/com.android.btservices/app/Bluetooth", BLUETOOTH, WithBluetooth),
    one("com.android.nfc", "Nfc Service", R::Part(&[]), "", "/system/app/NfcNci", NFC, WithNfc),
    one("com.android.server.telecom", "Call Management", R::Telecom, "", "/system/priv-app/Telecom", SYSTEM, WithModem),
    one("com.android.phone", "Phone Services", R::Part(&[]), "", "/system/priv-app/TeleService", PHONE, WithModem),
    one("com.android.providers.telephony", "Phone and Messaging Storage", R::Part(&["sms", "mms", "mms-sms", "telephony"]), "", "/system/priv-app/TelephonyProvider", PHONE, WithModem),
    one("com.android.stk", "SIM Toolkit", R::Part(&[]), "", "/system/app/Stk", PHONE, WithModem),
    one(WEB_VIEW, "Android System WebView", R::WebView, "", "/product/app/WebViewGoogle", Own, Always),

    one("com.android.inputmethod.latin", "Android Keyboard (AOSP)", R::Keyboard, LATIN, "/product/app/LatinIME", Own, Alone),
    one("com.google.android.inputmethod.latin", "Gboard", R::Keyboard, LATIN, "/product/app/LatinIMEGooglePrebuilt", Own, Never),
    one("com.samsung.android.honeyboard", "Samsung Keyboard", R::Keyboard, ".service.HoneyBoardService", "/system/app/HoneyBoard", Own, Never),

    one("com.android.launcher3", "Launcher3", R::Home, ".uioverrides.QuickstepLauncher", "/system_ext/priv-app/Launcher3QuickStep", Platform, Alone),
    one("com.google.android.apps.nexuslauncher", "Pixel Launcher", R::Home, ".NexusLauncherActivity", "/system_ext/priv-app/NexusLauncherRelease", Own, Never),
    one("com.sec.android.app.launcher", "One UI Home", R::Home, ".activities.LauncherActivity", "/system/priv-app/TouchWizHome_2017", Own, Never),
    one("com.miui.home", "System launcher", R::Home, ".launcher.Launcher", "/product/priv-app/MiuiHome", Own, Never),
    one("com.android.launcher", "System Launcher", R::Home, ".Launcher", "/system_ext/priv-app/OplusLauncher", Own, Never),
    one("com.bbk.launcher2", "System launcher", R::Home, ".Launcher", "/system/priv-app/BBKLauncher2", Own, Never),
    one("com.motorola.launcher3", "Moto App Launcher", R::Home, "com.android.launcher3.CustomizationPanelLauncher", "/product/priv-app/MotoLauncher3QuickStep", Own, Never),
    one("com.nothing.launcher", "Nothing Launcher", R::Home, ".NTLauncher", "/system_ext/priv-app/NothingLauncher3", Own, Never),

    one("com.android.chrome", "Chrome", R::Browser, "com.google.android.apps.chrome.Main", "/product/app/Chrome", Own, Alone),
    one("com.sec.android.app.sbrowser", "Samsung Internet", R::Browser, ".SBrowserMainActivity", "/system/app/SBrowser", Own, Never),
    one("com.mi.globalbrowser", "Mi Browser", R::Browser, "com.miui.browser.BrowserActivity", "/product/app/MIBrowserGlobal", Own, Never),
    one("org.mozilla.firefox", "Firefox", R::Browser, ".App", "", Own, Never),

    one("com.android.camera2", "Camera", R::Camera, "com.android.camera.CameraLauncher", "/product/app/Camera2", Own, Alone),
    one("com.google.android.GoogleCamera", "Camera", R::Camera, "com.android.camera.CameraLauncher", "/product/priv-app/GoogleCamera", Own, Never),
    one("com.sec.android.app.camera", "Camera", R::Camera, ".Camera", "/system/priv-app/SamsungCamera", Own, Never),
    one("com.android.camera", "Camera", R::Camera, ".Camera", "/product/priv-app/MiuiCamera", Own, Never),
    one("com.oplus.camera", "Camera", R::Camera, ".Camera", "/product/priv-app/OplusCamera", Own, Never),
    one("com.motorola.camera3", "Camera", R::Camera, "com.motorola.camera.Camera", "/product/priv-app/MotCamera3", Own, Never),
    one("com.nothing.camera", "Camera", R::Camera, "com.android.camera.CameraLauncher", "/product/priv-app/NothingCamera", Own, Never),

    one("com.android.gallery3d", "Gallery", R::Gallery, ".app.GalleryActivity", "/product/app/Gallery2", Own, Alone),
    one("com.google.android.apps.photos", "Photos", R::Gallery, ".home.HomeActivity", "/product/app/Photos", Own, Never),
    one("com.sec.android.gallery3d", "Gallery", R::Gallery, "com.samsung.android.gallery.app.activity.GalleryActivity", "/system/priv-app/SecGallery2018", Own, Never),
    one("com.miui.gallery", "Gallery", R::Gallery, ".activity.HomePageActivity", "/product/priv-app/MiuiGallery", Own, Never),
    one("com.coloros.gallery3d", "Photos", R::Gallery, ".app.MainActivity", "/product/app/OplusGallery2", Own, Never),
    one("com.vivo.gallery", "Albums", R::Gallery, "com.android.gallery3d.vivo.GalleryTabActivity", "/system/app/VivoGallery", Own, Never),

    one("com.android.contacts", "Contacts", R::Contacts, ".activities.PeopleActivity", "/product/priv-app/Contacts", Own, Alone),
    one("com.google.android.contacts", "Contacts", R::Contacts, "com.android.contacts.activities.PeopleActivity", "/product/priv-app/GoogleContacts", Own, Never),
    one("com.samsung.android.app.contacts", "Contacts", R::Contacts, "com.samsung.android.contacts.contactslist.PeopleActivity", "/system/priv-app/SamsungContacts", Own, Never),

    one("com.android.calendar", "Calendar", R::Calendar, ".AllInOneActivity", "/product/app/Calendar", Own, Alone),
    one("com.google.android.calendar", "Calendar", R::Calendar, "com.android.calendar.AllInOneActivity", "/product/app/CalendarGooglePrebuilt", Own, Never),
    one("com.samsung.android.calendar", "Calendar", R::Calendar, "com.samsung.android.app.calendar.activity.MainActivity", "/system/app/SamsungCalendar", Own, Never),

    one("com.android.deskclock", "Clock", R::Clock, ".DeskClock", "/product/app/DeskClock", Own, Alone),
    one("com.google.android.deskclock", "Clock", R::Clock, "com.android.deskclock.DeskClock", "/product/app/PrebuiltDeskClockGoogle", Own, Never),
    one("com.sec.android.app.clockpackage", "Clock", R::Clock, ".ClockPackage", "/system/app/ClockPackage", Own, Never),
    one("com.coloros.alarmclock", "Clock", R::Clock, ".AlarmClock", "/product/app/OplusAlarmClock", Own, Never),
    one("com.android.BBKClock", "Clock", R::Clock, ".Timer", "/system/app/BBKClock", Own, Never),

    one("com.android.dialer", "Phone", R::Dialer, ".main.impl.MainActivity", "/product/priv-app/Dialer", Own, AloneWithModem),
    one("com.google.android.dialer", "Phone", R::Dialer, ".extensions.GoogleDialtactsActivity", "/product/priv-app/GoogleDialer", Own, Never),
    one("com.samsung.android.dialer", "Phone", R::Dialer, ".DialtactsActivity", "/system/priv-app/SamsungDialer", Own, Never),

    one("com.android.messaging", "Messaging", R::Messages, ".ui.conversationlist.ConversationListActivity", "/product/app/messaging", Own, AloneWithModem),
    one("com.google.android.apps.messaging", "Messages", R::Messages, ".ui.ConversationListActivity", "/product/app/PrebuiltBugle", Own, Never),
    one("com.samsung.android.messaging", "Messages", R::Messages, "com.android.mms.ui.ConversationComposer", "/system/priv-app/SamsungMessages", Own, Never),

    one("com.google.android.calculator", "Calculator", R::Other, "com.android.calculator2.Calculator", "/product/app/CalculatorGooglePrebuilt", Own, Never),
    one("com.sec.android.app.popupcalculator", "Calculator", R::Other, ".Calculator", "/system/app/SecCalculator_R", Own, Never),
    one("com.miui.calculator", "Calculator", R::Other, ".cal.CalculatorActivity", "/product/app/MIUICalculator", Own, Never),
    one("com.coloros.calculator", "Calculator", R::Other, "com.android.calculator2.Calculator", "/product/app/OplusCalculator", Own, Never),
    one("com.sec.android.app.myfiles", "My Files", R::Other, ".external.ui.MainActivity", "/system/priv-app/SecMyFiles2020", Own, Never),
    one("com.android.thememanager", "Themes", R::Other, ".ThemeResourceTabActivity", "/product/app/MIUIThemeManager", Own, Never),
    one("com.sec.android.app.samsungapps", "Galaxy Store", R::Other, ".SamsungAppsMainActivity", "/system/priv-app/GalaxyApps_OPEN", Own, Never),
    one("com.android.shell", "Shell", R::Part(&[]), "", "/system/priv-app/Shell", User::Shared("android.uid.shell", 2000), Never),
];

pub(super) fn known(package: &str) -> Option<&'static Known> {
    KNOWN.iter().find(|known| known.package == package)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_app_is_there_once() {
        for (n, one) in KNOWN.iter().enumerate() {
            assert!(!KNOWN[..n].iter().any(|other| other.package == one.package), "{}", one.package);
            // The one of Android comes first, so that a phone without a maker gets it.
            let is_first = !KNOWN[..n].iter().any(|other| other.role == one.role);
            let is_alone = matches!(one.usual, Alone | AloneWithModem);
            assert!(!is_alone || is_first, "{}", one.package);
        }
    }
}
