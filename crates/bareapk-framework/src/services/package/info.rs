//! Descriptions of the app as Java objects: `PackageInfo`, `ApplicationInfo`, `ActivityInfo` and the others.

use bareapk_apk::manifest::{
    Attributes, Component, ComponentKind, Instrumentation, Manifest, Match, MetaData, Pattern,
    UsesPermission, attr,
};
use bareapk_apk::res::kind;
use bareapk_apk::sign::Signature;
use bareapk_vm::{Env, Ref, Thrown};

use super::others;
use crate::app::InstalledApp;
use crate::image::Library;
use crate::java;
use crate::phone::packages::Listed;
use crate::session::app_user;

/// Flags of `PackageManager.get*Info`.
pub(crate) mod get {
    pub const ACTIVITIES: i64 = 0x1;
    pub const RECEIVERS: i64 = 0x2;
    pub const SERVICES: i64 = 0x4;
    pub const PROVIDERS: i64 = 0x8;
    pub const INSTRUMENTATION: i64 = 0x10;
    pub const RESOLVED_FILTER: i64 = 0x40;
    pub const META_DATA: i64 = 0x80;
    pub const GIDS: i64 = 0x100;
    pub const DISABLED: i64 = 0x200;
    pub const PERMISSIONS: i64 = 0x1000;
    pub const CONFIGURATIONS: i64 = 0x4000;
    pub const DEFAULT_ONLY: i64 = 0x1_0000;
    pub const SIGNATURES: i64 = 0x40;
    pub const SIGNING_CERTIFICATES: i64 = 0x0800_0000;
    pub const URI_PATTERNS: i64 = 0x800;
    /// Packages that belong to the system, and those that it came with.
    pub const SYSTEM_ONLY: i64 = 0x10_0000;
    pub const FACTORY_ONLY: i64 = 0x20_0000;
}

/// Bits of `ApplicationInfo.flags`.
mod app_flag {
    pub const SYSTEM: i32 = 1;
    pub const DEBUGGABLE: i32 = 1 << 1;
    pub const HAS_CODE: i32 = 1 << 2;
    pub const ALLOW_TASK_REPARENTING: i32 = 1 << 5;
    pub const ALLOW_CLEAR_USER_DATA: i32 = 1 << 6;
    pub const UPDATED_SYSTEM: i32 = 1 << 7;
    pub const TEST_ONLY: i32 = 1 << 8;
    pub const SMALL: i32 = 1 << 9;
    pub const NORMAL: i32 = 1 << 10;
    pub const LARGE: i32 = 1 << 11;
    pub const RESIZEABLE: i32 = 1 << 12;
    pub const DENSITIES: i32 = 1 << 13;
    pub const VM_SAFE_MODE: i32 = 1 << 14;
    pub const ALLOW_BACKUP: i32 = 1 << 15;
    pub const KILL_AFTER_RESTORE: i32 = 1 << 16;
    pub const RESTORE_ANY_VERSION: i32 = 1 << 17;
    pub const XLARGE: i32 = 1 << 19;
    pub const LARGE_HEAP: i32 = 1 << 20;
    pub const RTL: i32 = 1 << 22;
    pub const INSTALLED: i32 = 1 << 23;
    pub const GAME: i32 = 1 << 25;
    pub const FULL_BACKUP_ONLY: i32 = 1 << 26;
    pub const CLEARTEXT: i32 = 1 << 27;
    pub const EXTRACT_LIBS: i32 = 1 << 28;
    pub const HARDWARE: i32 = 1 << 29;
    pub const MULTI_ARCH: i32 = 1 << 31;
}

/// Bits of `ApplicationInfo.privateFlags`.
mod private_flag {
    pub const HAS_DOMAIN_URLS: i32 = 1 << 4;
    pub const DEVICE_PROTECTED: i32 = 1 << 5;
    pub const DIRECT_BOOT: i32 = 1 << 6;
    pub const RESIZEABLE: i32 = 1 << 10;
    pub const UNRESIZEABLE: i32 = 1 << 11;
    pub const RESIZEABLE_BY_SDK: i32 = 1 << 12;
    pub const ISOLATED_SPLITS: i32 = 1 << 15;
    pub const PLATFORM_KEY: i32 = 1 << 20;
    pub const AUDIO_CAPTURE: i32 = 1 << 27;
    pub const LEGACY_STORAGE: i32 = 1 << 29;
}

pub(crate) const GAME_CATEGORY: i32 = 0;
/// `usesPermissionFlags="neverForLocation"`, which has the same bit in `PackageInfo`.
const NEVER_FOR_LOCATION: i32 = 1 << 16;

fn bits(a: &Attributes, list: &[(u32, bool, i32)]) -> i32 {
    list.iter().filter(|(id, default, _)| a.bool(*id).unwrap_or(*default)).map(|(_, _, bit)| bit).sum()
}

/// The label, icon and other parts that every item of a package has.
fn item(
    env: &Env,
    out: Ref,
    name: &str,
    package: &str,
    a: &Attributes,
    meta: &[MetaData],
    flags: i64,
) -> Result<(), Thrown> {
    java::set_text(env, out, "name", Some(name))?;
    java::set_text(env, out, "packageName", Some(package))?;
    let label = a.resource(attr::LABEL);
    env.set_field(out, "labelRes", label as i32)?;
    if label == 0 {
        java::set_text(env, out, "nonLocalizedLabel", a.text(attr::LABEL).as_deref())?;
    }
    for (field, id) in [("icon", attr::ICON), ("logo", attr::LOGO), ("banner", attr::BANNER)] {
        env.set_field(out, field, a.resource(id) as i32)?;
    }
    if flags & get::META_DATA != 0 && !meta.is_empty() {
        env.set_field(out, "metaData", bundle(env, meta)?)?;
    }
    Ok(())
}

/// A `Bundle` of `<meta-data>`.
pub(crate) fn bundle(env: &Env, meta: &[MetaData]) -> Result<Ref, Thrown> {
    let out = env.new_object("android/os/Bundle", "()V", ())?;
    for one in meta {
        let key = env.new_string(&one.name)?;
        let data = one.value.data;
        match (&one.text, one.value.kind) {
            (Some(text), _) => {
                let text = env.new_string(text)?;
                env.call::<()>(out, "putString", "(Ljava/lang/String;Ljava/lang/String;)V", (key, text))?;
            }
            (None, kind::INT_BOOLEAN) => {
                env.call::<()>(out, "putBoolean", "(Ljava/lang/String;Z)V", (key, data != 0))?;
            }
            (None, kind::FLOAT) => {
                env.call::<()>(out, "putFloat", "(Ljava/lang/String;F)V", (key, f32::from_bits(data)))?;
            }
            (None, _) if one.value.is_int() || one.is_resource() => {
                env.call::<()>(out, "putInt", "(Ljava/lang/String;I)V", (key, data as i32))?;
            }
            // The platform knows no other kinds here and leaves them out.
            _ => {}
        }
    }
    Ok(out)
}

pub(crate) fn application(env: &Env, app: &InstalledApp, flags: i64) -> Result<Ref, Thrown> {
    let (m, a) = (&app.manifest, &app.manifest.application.attributes);
    let out = env.new_object("android/content/pm/ApplicationInfo", "()V", ())?;
    let class = m.application.name.as_deref();
    item(env, out, class.unwrap_or_default(), &m.package, a, &m.application.meta_data, flags)?;
    let text = |field: &str, value: Option<&str>| java::set_text(env, out, field, value);
    let int = |field: &str, value: i32| env.set_field(out, field, value);
    text("name", class)?;
    text("className", class)?;
    text("processName", Some(&m.application.process))?;
    text("taskAffinity", Some(&affinity(&m.package, a, &m.package).unwrap_or_default()))?;
    text("permission", m.application.permission.as_deref())?;
    text("backupAgentName", m.application.backup_agent.as_deref())?;
    text("appComponentFactory", m.application.component_factory.as_deref())?;
    text("manageSpaceActivityName", a.name(attr::MANAGE_SPACE_ACTIVITY))?;
    int("theme", a.resource(attr::THEME) as i32)?;
    int("descriptionRes", a.resource(attr::DESCRIPTION) as i32)?;
    let round = a.resource(attr::ROUND_ICON) as i32;
    int("roundIconRes", round)?;
    int("iconRes", a.resource(attr::ICON) as i32)?;
    int("networkSecurityConfigRes", a.resource(attr::NETWORK_SECURITY_CONFIG) as i32)?;
    int("fullBackupContent", a.resource(attr::FULL_BACKUP_CONTENT) as i32)?;
    int("dataExtractionRulesRes", a.resource(attr::DATA_EXTRACTION_RULES) as i32)?;
    int("uiOptions", a.int(attr::UI_OPTIONS).unwrap_or(0))?;
    int("category", a.int(attr::APP_CATEGORY).unwrap_or(-1))?;
    let (flags, private) = app.listed.as_deref().map_or((0, 0), listed_flags);
    int("flags", application_flags(m) | flags)?;
    int("privateFlags", application_private_flags(m) | private)?;
    int("uid", app.listed.as_deref().map_or(app_user(env) as i32, |listed| listed.uid))?;
    int("targetSdkVersion", m.target_sdk)?;
    int("minSdkVersion", m.min_sdk)?;
    int("compileSdkVersion", m.compile_sdk)?;
    int("versionCode", m.version_code as i32)?;
    env.set_field(out, "longVersionCode", m.version_code)?;
    env.set_field(out, "enabled", m.application.enabled)?;
    text("seInfo", Some("default:targetSdkVersion=34"))?;
    text("seInfoUser", Some(":complete"))?;

    let base = &app.apks[0].path;
    for field in ["sourceDir", "publicSourceDir"] {
        text(field, Some(base))?;
    }
    for field in ["scanSourceDir", "scanPublicSourceDir"] {
        text(field, Some(&app.dir))?;
    }
    if app.apks.len() > 1 {
        let splits = &app.apks[1..];
        let names: Vec<&str> = splits.iter().map(|s| s.split.as_deref().unwrap_or_default()).collect();
        let paths: Vec<&str> = splits.iter().map(|s| s.path.as_str()).collect();
        env.set_field(out, "splitNames", env.new_string_array(&names)?)?;
        env.set_field(out, "splitSourceDirs", env.new_string_array(&paths)?)?;
        env.set_field(out, "splitPublicSourceDirs", env.new_string_array(&paths)?)?;
    }
    text("nativeLibraryRootDir", Some(&format!("{}/lib", app.dir)))?;
    text("nativeLibraryDir", Some(&app.library_dir()))?;
    env.set_field(out, "nativeLibraryRootRequiresIsa", true)?;
    text("primaryCpuAbi", app.abi.as_deref())?;
    for field in ["dataDir", "credentialProtectedDataDir"] {
        text(field, Some(&app.data_dir()))?;
    }
    text("deviceProtectedDataDir", Some(&format!("/data/user_de/0/{}", m.package)))?;
    let jars: Vec<&str> =
        app.libraries.iter().filter(|l| !l.files.is_empty()).map(|l| l.jar.as_str()).collect();
    if !jars.is_empty() {
        env.set_field(out, "sharedLibraryFiles", env.new_string_array(&jars)?)?;
        let used: Vec<&Library> = app.libraries.iter().filter(|l| !l.files.is_empty()).collect();
        // Since Android 10 the class loader takes JARs only from here.
        java::set_known(env, out, "sharedLibraryInfos", library_infos(env, &used, &app.libraries, 0)?)?;
    }
    let storage = env.static_field::<Ref>("android/os/storage/StorageManager", "UUID_DEFAULT")?;
    env.set_field(out, "storageUuid", storage)?;
    Ok(out)
}

/// Deeper chains come only from libraries that need each other.
const MOST_LIBRARIES: usize = 8;

/// A list of `SharedLibraryInfo`, each with those that it needs.
fn library_infos(env: &Env, wanted: &[&Library], all: &[Library], depth: usize) -> Result<Ref, Thrown> {
    const CLASS: &str = "android/content/pm/SharedLibraryInfo";
    java::list(env, wanted.iter().copied(), |library| {
        let needs: Vec<&Library> =
            all.iter().filter(|l| depth < MOST_LIBRARIES && library.dependencies.contains(&l.name)).collect();
        let out = env.alloc_object(env.find_class(CLASS)?)?;
        for (field, value) in
            [("mPath", &library.jar), ("mPackageName", &library.name), ("mName", &library.name)]
        {
            java::set_known(env, out, field, env.new_string(value)?)?;
        }
        let empty = java::list(env, [], Ok)?;
        java::set_known(env, out, "mCodePaths", java::list(env, [()], |()| env.new_string(&library.jar))?)?;
        java::set_known(env, out, "mDependentPackages", empty)?;
        java::set_known(env, out, "mDependencies", library_infos(env, &needs, all, depth + 1)?)?;
        // `VERSION_UNDEFINED`. The type 0 is a library of the platform.
        java::set_known(env, out, "mVersion", -1i64)?;
        Ok(out)
    })
}

/// The flags of an app that is only an entry, and those that only the system sees.
fn listed_flags(listed: &Listed) -> (i32, i32) {
    let bit = |on: bool, bit: i32| if on { bit } else { 0 };
    let flags = bit(listed.is_system, app_flag::SYSTEM) | bit(listed.is_updated, app_flag::UPDATED_SYSTEM);
    (flags, bit(listed.has_platform_key, private_flag::PLATFORM_KEY))
}

/// Whether the app says that it is a game.
pub(crate) fn is_game(m: &Manifest) -> bool {
    let a = &m.application.attributes;
    a.bool(attr::IS_GAME).unwrap_or(false) || a.int(attr::APP_CATEGORY) == Some(GAME_CATEGORY)
}

fn application_flags(m: &Manifest) -> i32 {
    use app_flag as f;
    let (a, screens) = (&m.application.attributes, &m.screens);
    let newer = |sdk| m.target_sdk >= sdk;
    let extract = m.application.extract_native_libs.unwrap_or(true);
    f::INSTALLED
        | if m.application.debuggable { f::DEBUGGABLE } else { 0 }
        | if m.application.has_code { f::HAS_CODE } else { 0 }
        | if is_game(m) { f::GAME } else { 0 }
        | if extract { f::EXTRACT_LIBS } else { 0 }
        | bits(
            a,
            &[
                (attr::ALLOW_TASK_REPARENTING, false, f::ALLOW_TASK_REPARENTING),
                (attr::ALLOW_CLEAR_USER_DATA, true, f::ALLOW_CLEAR_USER_DATA),
                (attr::TEST_ONLY, false, f::TEST_ONLY),
                (attr::VM_SAFE_MODE, false, f::VM_SAFE_MODE),
                (attr::ALLOW_BACKUP, true, f::ALLOW_BACKUP),
                (attr::KILL_AFTER_RESTORE, true, f::KILL_AFTER_RESTORE),
                (attr::RESTORE_ANY_VERSION, false, f::RESTORE_ANY_VERSION),
                (attr::FULL_BACKUP_ONLY, false, f::FULL_BACKUP_ONLY),
                (attr::LARGE_HEAP, false, f::LARGE_HEAP),
                (attr::SUPPORTS_RTL, false, f::RTL),
                (attr::USES_CLEARTEXT_TRAFFIC, !newer(28), f::CLEARTEXT),
                (attr::HARDWARE_ACCELERATED, newer(14), f::HARDWARE),
                (attr::MULTI_ARCH, false, f::MULTI_ARCH),
            ],
        )
        | bits(
            screens,
            &[
                (attr::SMALL_SCREENS, newer(4), f::SMALL),
                (attr::NORMAL_SCREENS, true, f::NORMAL),
                (attr::LARGE_SCREENS, newer(4), f::LARGE),
                (attr::XLARGE_SCREENS, newer(9), f::XLARGE),
                (attr::RESIZEABLE, newer(4), f::RESIZEABLE),
                (attr::ANY_DENSITY, newer(4), f::DENSITIES),
            ],
        )
}

fn application_private_flags(m: &Manifest) -> i32 {
    use private_flag as f;
    let a = &m.application.attributes;
    let resizeable = match a.bool(attr::RESIZEABLE_ACTIVITY) {
        Some(true) => f::RESIZEABLE,
        Some(false) => f::UNRESIZEABLE,
        None if m.target_sdk >= 24 => f::RESIZEABLE_BY_SDK,
        None => 0,
    };
    let urls = m.activities.iter().flat_map(|c| &c.filters);
    let has_urls = urls.into_iter().any(|f| f.auto_verify);
    resizeable
        | if has_urls { f::HAS_DOMAIN_URLS } else { 0 }
        | bits(
            a,
            &[
                (attr::DEFAULT_TO_DEVICE_PROTECTED_STORAGE, false, f::DEVICE_PROTECTED),
                (attr::DIRECT_BOOT_AWARE, false, f::DIRECT_BOOT),
                (attr::ALLOW_AUDIO_PLAYBACK_CAPTURE, m.target_sdk >= 29, f::AUDIO_CAPTURE),
                (attr::REQUEST_LEGACY_EXTERNAL_STORAGE, m.target_sdk < 29, f::LEGACY_STORAGE),
            ],
        )
        | if m.attributes.bool(attr::ISOLATED_SPLITS).unwrap_or(false) { f::ISOLATED_SPLITS } else { 0 }
}

/// The task that activities belong to. An empty text in the manifest means none.
pub(crate) fn affinity(package: &str, a: &Attributes, default: &str) -> Option<String> {
    match a.get(attr::TASK_AFFINITY) {
        None => Some(default.to_owned()),
        Some(value) => match value.text.as_deref() {
            None | Some("") => None,
            Some(name) if name.starts_with(':') => Some(format!("{package}{name}")),
            Some(name) => Some(name.to_owned()),
        },
    }
}

/// The `ComponentName` of a `ComponentInfo`.
pub(crate) fn name_of(env: &Env, info: Ref) -> Result<Ref, Thrown> {
    let (package, class): (Ref, Ref) = (env.field(info, "packageName")?, env.field(info, "name")?);
    let text = "(Ljava/lang/String;Ljava/lang/String;)V";
    env.new_object("android/content/ComponentName", text, (package, class))
}

/// `ActivityInfo` for activities and receivers, `ServiceInfo` or `ProviderInfo`.
pub(crate) fn component(env: &Env, app: &InstalledApp, c: &Component, flags: i64) -> Result<Ref, Thrown> {
    component_in(env, app, application(env, app, flags)?, c, flags)
}

/// Like [`component`], for several parts of a package that have one `ApplicationInfo` in common.
pub(crate) fn component_in(
    env: &Env,
    app: &InstalledApp,
    application: Ref,
    c: &Component,
    flags: i64,
) -> Result<Ref, Thrown> {
    let m = &app.manifest;
    let class = match c.kind {
        ComponentKind::Activity | ComponentKind::Receiver => "android/content/pm/ActivityInfo",
        ComponentKind::Service => "android/content/pm/ServiceInfo",
        ComponentKind::Provider => "android/content/pm/ProviderInfo",
    };
    let out = env.new_object(class, "()V", ())?;
    let a = &c.attributes;
    item(env, out, &c.name, &m.package, a, &c.meta_data, flags)?;
    env.set_field(out, "applicationInfo", application)?;
    java::set_text(env, out, "processName", Some(&c.process))?;
    java::set_text(env, out, "splitName", c.split.as_deref())?;
    env.set_field(out, "enabled", app.is_enabled(c))?;
    env.set_field(out, "exported", c.exported)?;
    env.set_field(out, "descriptionRes", a.resource(attr::DESCRIPTION) as i32)?;
    if let Some(tags) = a.name(attr::ATTRIBUTION_TAGS) {
        let tags: Vec<&str> = tags.split('|').collect();
        java::set_known(env, out, "attributionTags", env.new_string_array(&tags)?)?;
    }
    env.set_field(out, "directBootAware", a.bool(attr::DIRECT_BOOT_AWARE).unwrap_or(false))?;
    match c.kind {
        ComponentKind::Activity | ComponentKind::Receiver => activity(env, m, c, out)?,
        ComponentKind::Service => service(env, c, out)?,
        ComponentKind::Provider => provider(env, c, out, flags)?,
    }
    Ok(out)
}

fn activity(env: &Env, m: &Manifest, c: &Component, out: Ref) -> Result<(), Thrown> {
    let (a, app) = (&c.attributes, &m.application.attributes);
    let int = |field: &str, value: i32| env.set_field(out, field, value);
    java::set_text(env, out, "permission", c.permission.as_deref())?;
    java::set_text(env, out, "targetActivity", c.target.as_deref())?;
    let task = affinity(&m.package, app, &m.package).unwrap_or_default();
    java::set_text(env, out, "taskAffinity", affinity(&m.package, a, &task).as_deref())?;
    java::set_text(
        env,
        out,
        "parentActivityName",
        a.name(attr::PARENT_ACTIVITY_NAME)
            .map(|n| if n.starts_with('.') { format!("{}{n}", m.package) } else { n.to_owned() })
            .as_deref(),
    )?;
    int("theme", a.resource(attr::THEME) as i32)?;
    int("launchMode", a.int(attr::LAUNCH_MODE).unwrap_or(0))?;
    int("documentLaunchMode", a.int(attr::DOCUMENT_LAUNCH_MODE).unwrap_or(0))?;
    int("maxRecents", a.int(attr::MAX_RECENTS).unwrap_or(16))?;
    // Before Android 13 the platform recreated activities for these changes only when they did not say otherwise.
    let mut changes = a.int(attr::CONFIG_CHANGES).unwrap_or(0);
    if a.int(attr::RECREATE_ON_CONFIG_CHANGES).unwrap_or(0) & 1 == 0 {
        changes |= 1;
    }
    if a.int(attr::RECREATE_ON_CONFIG_CHANGES).unwrap_or(0) & 2 == 0 {
        changes |= 2;
    }
    int("configChanges", changes)?;
    int("softInputMode", a.int(attr::WINDOW_SOFT_INPUT_MODE).unwrap_or(0))?;
    int("screenOrientation", a.int(attr::SCREEN_ORIENTATION).unwrap_or(-1))?;
    int("uiOptions", a.int(attr::UI_OPTIONS).or_else(|| app.int(attr::UI_OPTIONS)).unwrap_or(0))?;
    int("persistableMode", a.int(attr::PERSISTABLE_MODE).unwrap_or(0))?;
    int("lockTaskLaunchMode", a.int(attr::LOCK_TASK_MODE).unwrap_or(0))?;
    int("colorMode", a.int(attr::COLOR_MODE).unwrap_or(0))?;
    int("rotationAnimation", a.int(attr::ROTATION_ANIMATION).unwrap_or(-1))?;
    let resizeable = a.bool(attr::RESIZEABLE_ACTIVITY).or_else(|| app.bool(attr::RESIZEABLE_ACTIVITY));
    // `RESIZE_MODE_RESIZEABLE`, `..._VIA_SDK_VERSION`, `..._UNRESIZEABLE`.
    int(
        "resizeMode",
        match resizeable {
            Some(true) => 2,
            Some(false) => 0,
            None if m.target_sdk >= 24 => 1,
            None => 0,
        },
    )?;
    let hardware = app.bool(attr::HARDWARE_ACCELERATED).unwrap_or(m.target_sdk >= 14);
    int(
        "flags",
        bits(
            a,
            &[
                (attr::MULTIPROCESS, false, 0x1),
                (attr::FINISH_ON_TASK_LAUNCH, false, 0x2),
                (attr::CLEAR_TASK_ON_LAUNCH, false, 0x4),
                (attr::ALWAYS_RETAIN_TASK_STATE, false, 0x8),
                (attr::STATE_NOT_NEEDED, false, 0x10),
                (attr::EXCLUDE_FROM_RECENTS, false, 0x20),
                (attr::ALLOW_TASK_REPARENTING, app.bool(attr::ALLOW_TASK_REPARENTING).unwrap_or(false), 0x40),
                (attr::NO_HISTORY, false, 0x80),
                (attr::FINISH_ON_CLOSE_SYSTEM_DIALOGS, false, 0x100),
                (attr::HARDWARE_ACCELERATED, hardware, 0x200),
                (attr::SHOW_FOR_ALL_USERS, false, 0x400),
                (attr::IMMERSIVE, false, 0x800),
                (attr::RELINQUISH_TASK_IDENTITY, false, 0x1000),
                (attr::AUTO_REMOVE_FROM_RECENTS, false, 0x2000),
                (attr::RESUME_WHILE_PAUSING, false, 0x4000),
                (attr::DIRECT_BOOT_AWARE, false, 0x8_0000),
                (attr::SUPPORTS_PICTURE_IN_PICTURE, false, 0x40_0000),
                (attr::SHOW_WHEN_LOCKED, false, 0x80_0000),
                (attr::TURN_SCREEN_ON, false, 0x100_0000),
                (attr::PREFER_MINIMAL_POST_PROCESSING, false, 0x200_0000),
            ],
        ),
    )
}

fn service(env: &Env, c: &Component, out: Ref) -> Result<(), Thrown> {
    let a = &c.attributes;
    java::set_text(env, out, "permission", c.permission.as_deref())?;
    env.set_field(out, "mForegroundServiceType", a.int(attr::FOREGROUND_SERVICE_TYPE).unwrap_or(0))?;
    env.set_field(
        out,
        "flags",
        bits(
            a,
            &[
                (attr::STOP_WITH_TASK, false, 0x1),
                (attr::ISOLATED_PROCESS, false, 0x2),
                (attr::EXTERNAL_SERVICE, false, 0x4),
                (attr::USE_APP_ZYGOTE, false, 0x8),
                (attr::ALLOW_SHARED_ISOLATED_PROCESS, false, 0x10),
            ],
        ),
    )
}

/// A `PatternMatcher`.
pub(crate) fn pattern(env: &Env, pattern: &Pattern) -> Result<Ref, Thrown> {
    let kind = match pattern.kind {
        Match::Literal => 0,
        Match::Prefix => 1,
        Match::Glob => 2,
        Match::Advanced => 3,
        Match::Suffix => 4,
    };
    let text = env.new_string(&pattern.text)?;
    env.new_object("android/os/PatternMatcher", "(Ljava/lang/String;I)V", (text, kind))
}

fn provider(env: &Env, c: &Component, out: Ref, flags: i64) -> Result<(), Thrown> {
    let a = &c.attributes;
    java::set_text(env, out, "authority", Some(&c.authorities.join(";")))?;
    java::set_text(env, out, "readPermission", c.read_permission.as_deref())?;
    java::set_text(env, out, "writePermission", c.write_permission.as_deref())?;
    env.set_field(out, "grantUriPermissions", c.grant_uri)?;
    env.set_field(out, "multiprocess", a.bool(attr::MULTIPROCESS).unwrap_or(false))?;
    env.set_field(out, "initOrder", a.int(attr::INIT_ORDER).unwrap_or(0))?;
    env.set_field(out, "isSyncable", a.bool(attr::SYNCABLE).unwrap_or(false))?;
    if flags & get::URI_PATTERNS != 0 && !c.grants.is_empty() {
        let list = java::array(env, "android/os/PatternMatcher", &c.grants, |g| pattern(env, &g.path))?;
        env.set_field(out, "uriPermissionPatterns", list)?;
    }
    if !c.path_permissions.is_empty() {
        let list = java::array(env, "android/content/pm/PathPermission", &c.path_permissions, |p| {
            let kind = match p.path.kind {
                Match::Literal => 0,
                Match::Prefix => 1,
                Match::Glob => 2,
                Match::Advanced => 3,
                Match::Suffix => 4,
            };
            let text = env.new_string(&p.path.text)?;
            let (read, write) = (java::text(env, p.read.as_deref())?, java::text(env, p.write.as_deref())?);
            let descriptor = "(Ljava/lang/String;ILjava/lang/String;Ljava/lang/String;)V";
            env.new_object("android/content/pm/PathPermission", descriptor, (text, kind, read, write))
        })?;
        env.set_field(out, "pathPermissions", list)?;
    }
    Ok(())
}

pub(crate) fn package(env: &Env, app: &InstalledApp, flags: i64) -> Result<Ref, Thrown> {
    let m = &app.manifest;
    let out = env.new_object("android/content/pm/PackageInfo", "()V", ())?;
    java::set_text(env, out, "packageName", Some(&m.package))?;
    java::set_text(env, out, "versionName", m.version_name.as_deref())?;
    env.set_field(out, "versionCode", m.version_code as i32)?;
    env.set_field(out, "versionCodeMajor", (m.version_code >> 32) as i32)?;
    let own = application(env, app, flags)?;
    env.set_field(out, "applicationInfo", own)?;
    // A phone says in its own time when it got its other apps.
    let of_file = app.installed_at + env.vm().os().clock_offset();
    let (installed_at, updated_at) =
        app.listed.as_deref().map_or((of_file, of_file), |listed| (app.installed_at, listed.updated_at));
    env.set_field(out, "firstInstallTime", installed_at)?;
    env.set_field(out, "lastUpdateTime", updated_at)?;
    env.set_field(out, "installLocation", m.attributes.int(attr::INSTALL_LOCATION).unwrap_or(-1))?;
    env.set_field(out, "compileSdkVersion", m.compile_sdk)?;
    java::set_text(env, out, "sharedUserId", m.shared_user.as_deref())?;
    if app.apks.len() > 1 {
        let names: Vec<&str> = app.apks[1..].iter().map(|s| s.split.as_deref().unwrap_or_default()).collect();
        env.set_field(out, "splitNames", env.new_string_array(&names)?)?;
        env.set_field(out, "splitRevisionCodes", env.new_array::<i32>(names.len())?)?;
    }
    for (flag, field, class, list) in [
        (get::ACTIVITIES, "activities", "android/content/pm/ActivityInfo", &m.activities),
        (get::RECEIVERS, "receivers", "android/content/pm/ActivityInfo", &m.receivers),
        (get::SERVICES, "services", "android/content/pm/ServiceInfo", &m.services),
        (get::PROVIDERS, "providers", "android/content/pm/ProviderInfo", &m.providers),
    ] {
        let shown: Vec<_> = list.iter().filter(|c| app.is_enabled(c) || flags & get::DISABLED != 0).collect();
        if flags & flag != 0 && !shown.is_empty() {
            env.set_field(
                out,
                field,
                java::array(env, class, shown, |c| component_in(env, app, own, c, flags))?,
            )?;
        }
    }
    if flags & get::INSTRUMENTATION != 0 && !m.instrumentation.is_empty() {
        let class = "android/content/pm/InstrumentationInfo";
        let list = java::array(env, class, &m.instrumentation, |i| tests(env, app, i, flags))?;
        env.set_field(out, "instrumentation", list)?;
    }
    if flags & get::PERMISSIONS != 0 {
        let names: Vec<&str> = m.permissions.iter().map(|p| p.name.as_str()).collect();
        if !names.is_empty() {
            env.set_field(out, "requestedPermissions", env.new_string_array(&names)?)?;
            // `PackageInfo.REQUESTED_PERMISSION_*`: required, granted, implicit and never for a location.
            let state = |p: &UsesPermission| {
                1 | i32::from(app.has_permission(&p.name)) << 1
                    | i32::from(p.implied) << 2
                    | (p.flags & NEVER_FOR_LOCATION)
            };
            let states: Vec<i32> = m.permissions.iter().map(state).collect();
            env.set_field(out, "requestedPermissionsFlags", env.new_array_from(&states)?)?;
        }
        if !m.defined_permissions.is_empty() {
            let list = java::array(env, "android/content/pm/PermissionInfo", &m.defined_permissions, |p| {
                permission(env, &m.package, p, flags)
            })?;
            env.set_field(out, "permissions", list)?;
        }
    }
    if flags & get::GIDS != 0 && app.listed.is_none() {
        let groups: Vec<i32> = env.vm().os().identity().groups.iter().map(|g| *g as i32).collect();
        env.set_field(out, "gids", env.new_array_from(&groups)?)?;
    }
    if flags & get::CONFIGURATIONS != 0 && !m.features.is_empty() {
        let list = java::array(env, "android/content/pm/FeatureInfo", &m.features, |f| {
            feature(env, f.name.as_deref(), f.version, f.gl_es, i32::from(f.required))
        })?;
        env.set_field(out, "reqFeatures", list)?;
    }
    if flags & (get::SIGNATURES | get::SIGNING_CERTIFICATES) != 0
        && let Some(signature) = others::signature(env, app)
    {
        signing(env, &signature, out, flags)?;
    }
    Ok(out)
}

/// `InstrumentationInfo`.
pub(crate) fn tests(env: &Env, app: &InstalledApp, own: &Instrumentation, flags: i64) -> Result<Ref, Thrown> {
    let out = env.new_object("android/content/pm/InstrumentationInfo", "()V", ())?;
    let a = &own.attributes;
    item(env, out, &own.name, app.package(), a, &own.meta_data, flags)?;
    java::set_text(env, out, "targetPackage", Some(&own.target_package))?;
    java::set_text(env, out, "targetProcesses", a.name(attr::TARGET_PROCESSES))?;
    env.set_field(out, "handleProfiling", a.bool(attr::HANDLE_PROFILING).unwrap_or(false))?;
    env.set_field(out, "functionalTest", a.bool(attr::FUNCTIONAL_TEST).unwrap_or(false))?;
    // The platform starts tests with these places, which it copies from the package.
    let package = application(env, app, 0)?;
    for field in [
        "sourceDir",
        "publicSourceDir",
        "dataDir",
        "deviceProtectedDataDir",
        "credentialProtectedDataDir",
        "primaryCpuAbi",
        "nativeLibraryDir",
        "splitNames",
        "splitSourceDirs",
        "splitPublicSourceDirs",
    ] {
        java::set_known(env, out, field, env.field::<Ref>(package, field)?)?;
    }
    Ok(out)
}

/// The certificates in a `PackageInfo`, for those who ask for them.
pub(super) fn signing(env: &Env, signature: &Signature, out: Ref, flags: i64) -> Result<(), Thrown> {
    let make = |der: &bareapk_apk::Bytes| {
        let bytes: Vec<i8> = der.iter().map(|b| *b as i8).collect();
        env.new_object("android/content/pm/Signature", "([B)V", (env.new_array_from(&bytes)?,))
    };
    let array = |list: Vec<&bareapk_apk::Bytes>| java::array(env, "android/content/pm/Signature", list, make);
    let present: Vec<_> = signature.signers.iter().filter_map(|s| s.first()).collect();
    if flags & get::SIGNATURES != 0 {
        // Old code compares with the first key that the app ever had.
        let first = signature.lineage.first().map_or_else(|| present.clone(), |c| vec![c]);
        env.set_field(out, "signatures", array(first)?)?;
    }
    if flags & get::SIGNING_CERTIFICATES != 0 {
        let scheme = match signature.scheme {
            bareapk_apk::sign::SignatureScheme::V1 => 1,
            bareapk_apk::sign::SignatureScheme::V2 => 2,
            _ => 3,
        };
        let past =
            if signature.lineage.is_empty() { Ref::NULL } else { array(signature.lineage.iter().collect())? };
        let details = env.new_object(
            "android/content/pm/SigningDetails",
            "([Landroid/content/pm/Signature;ILandroid/util/ArraySet;[Landroid/content/pm/Signature;)V",
            (array(present)?, scheme, Ref::NULL, past),
        )?;
        let info = env.new_object(
            "android/content/pm/SigningInfo",
            "(Landroid/content/pm/SigningDetails;)V",
            (details,),
        )?;
        env.set_field(out, "signingInfo", info)?;
    }
    Ok(())
}

pub(crate) fn permission(
    env: &Env,
    package: &str,
    p: &bareapk_apk::manifest::Permission,
    flags: i64,
) -> Result<Ref, Thrown> {
    let out = env.new_object("android/content/pm/PermissionInfo", "()V", ())?;
    item(env, out, &p.name, package, &p.attributes, &[], flags)?;
    env.set_field(out, "protectionLevel", p.protection)?;
    java::set_text(env, out, "group", p.group.as_deref())?;
    env.set_field(out, "descriptionRes", p.attributes.resource(attr::DESCRIPTION) as i32)?;
    Ok(out)
}

/// `PermissionGroupInfo`.
pub(crate) fn permission_group(
    env: &Env,
    package: &str,
    group: &bareapk_apk::manifest::Permission,
    flags: i64,
) -> Result<Ref, Thrown> {
    let out = env.new_object("android/content/pm/PermissionGroupInfo", "()V", ())?;
    item(env, out, &group.name, package, &group.attributes, &[], flags)?;
    env.set_field(out, "descriptionRes", group.attributes.resource(attr::DESCRIPTION) as i32)?;
    env.set_field(out, "priority", group.attributes.int(attr::PRIORITY).unwrap_or(0))?;
    Ok(out)
}

/// A `FeatureInfo`.
pub(crate) fn feature(
    env: &Env,
    name: Option<&str>,
    version: i32,
    gl_es: i32,
    flags: i32,
) -> Result<Ref, Thrown> {
    let out = env.new_object("android/content/pm/FeatureInfo", "()V", ())?;
    java::set_text(env, out, "name", name)?;
    env.set_field(out, "version", version)?;
    env.set_field(out, "reqGlEsVersion", gl_es)?;
    env.set_field(out, "flags", flags)?;
    Ok(out)
}
