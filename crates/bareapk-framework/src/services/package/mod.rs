//! `IPackageManager` and `IPermissionManager`: what is installed, and what may use what.
//!
//! The device has the platform, called `android`, the app of the session, and what tools installed beside it.

pub(crate) mod domains;
mod enabled;
pub(crate) mod google;
pub(crate) mod info;
pub(crate) mod installer;
mod intents;
pub(crate) mod news;
mod options;
pub(crate) mod platform;
mod properties;
pub(crate) mod uninstall;

use std::sync::Arc;

use bareapk_apk::manifest::{Component, ComponentKind, Instrumentation};
use bareapk_apk::sign::Signature;
use bareapk_vm::{Env, Ref, Thrown, Vm};
use sha2::Digest;

use super::Context;
use super::activity::pending;
use super::telephony::has_modem;
use crate::app::InstalledApp;
use crate::phone::bluetooth::exists;
use crate::session::{Session, app_user};
use crate::{camera, java, sensors};
use info::get;
pub(crate) use intents::{Filters, matches};

const GRANTED: i32 = 0;
const DENIED: i32 = -1;
/// Results of `checkSignatures`.
const SIGNATURE_MATCH: i32 = 0;
const SIGNATURE_NO_MATCH: i32 = -3;
const SIGNATURE_UNKNOWN_PACKAGE: i32 = -4;

/// What the device can do beside its sensors, as `PackageManager.FEATURE_*`.
const FEATURES: [&str; 24] = [
    "android.hardware.audio.output",
    "android.hardware.faketouch",
    "android.hardware.location",
    "android.hardware.location.gps",
    "android.hardware.location.network",
    "android.hardware.ram.normal",
    "android.hardware.screen.landscape",
    "android.hardware.screen.portrait",
    "android.hardware.touchscreen",
    "android.hardware.touchscreen.multitouch",
    "android.hardware.touchscreen.multitouch.distinct",
    "android.hardware.touchscreen.multitouch.jazzhand",
    "android.hardware.wifi",
    "android.software.activities_on_secondary_displays",
    "android.software.app_compat_overrides",
    "android.software.app_widgets",
    "android.software.cant_save_state",
    "android.software.connectionservice",
    "android.software.file_based_encryption",
    "android.software.input_methods",
    "android.software.print",
    "android.software.telecom",
    "android.software.verified_boot",
    "android.software.webview",
];

/// What a phone with a modem has beside them.
const MODEM: [&str; 8] = [
    "android.hardware.telephony",
    "android.hardware.telephony.calling",
    "android.hardware.telephony.data",
    "android.hardware.telephony.gsm",
    "android.hardware.telephony.ims",
    "android.hardware.telephony.messaging",
    "android.hardware.telephony.radio.access",
    "android.hardware.telephony.subscription",
];

/// What a phone with Bluetooth has beside them.
const BLUETOOTH: [&str; 2] = ["android.hardware.bluetooth", "android.hardware.bluetooth_le"];

fn usual_features() -> impl Iterator<Item = &'static str> {
    FEATURES.into_iter().filter(|name| cfg!(feature = "pages") || *name != "android.software.webview")
}

/// The features of the device with their versions. Most have none, which is 0.
pub(crate) fn features(vm: &Vm, session: &Arc<Session>) -> impl Iterator<Item = (String, i32)> {
    let of_card = vulkan_features(session.requires_vulkan().then(|| session.vulkan()).flatten());
    let plain = plain_features(vm, session).into_iter().map(|name| (name, 0));
    plain.chain(of_card.map(|(name, version)| (name.to_owned(), version)))
}

/// Those that do not depend on the graphics card.
fn plain_features(vm: &Vm, session: &Session) -> Vec<String> {
    let device = &session.device;
    let modem = MODEM.into_iter().filter(|_| has_modem(device));
    let bluetooth = BLUETOOTH.into_iter().filter(|_| exists(device));
    let cameras = camera::features(&camera::lenses(session));
    let sound = crate::phone::media::features(device);
    let all = usual_features().chain(modem).chain(bluetooth).chain(cameras).chain(sound).map(str::to_owned);
    all.chain(sensors::features(&sensors::all(vm))).collect()
}

/// What a card with this version of Vulkan can do. A device without it has none of the three.
fn vulkan_features(version: Option<u32>) -> impl Iterator<Item = (&'static str, i32)> {
    let all = |version: u32| {
        [(VULKAN_VERSION, version as i32), (VULKAN_LEVEL, 1), ("android.hardware.vulkan.compute", 0)]
    };
    version.map(all).into_iter().flatten()
}

/// Whether each phone has a feature.
pub(crate) fn has_plain_feature(name: &str) -> bool {
    usual_features().any(|own| own == name)
}

fn has_feature(vm: &Vm, session: &Arc<Session>, name: &str, version: i32) -> bool {
    // Only a question about Vulkan opens the driver of the card.
    if name.starts_with("android.hardware.vulkan.") {
        return vulkan_features(session.vulkan()).any(|(own, has)| own == name && has >= version);
    }
    version <= 0 && plain_features(vm, session).iter().any(|own| own == name)
}

const VULKAN_VERSION: &str = "android.hardware.vulkan.version";
/// 1 is a card with all that Android names for large engines, such as pictures of blocks and eight targets.
const VULKAN_LEVEL: &str = "android.hardware.vulkan.level";

const DOCUMENTS_PROVIDER: &str = "android.content.action.DOCUMENTS_PROVIDER";
const MAIN: &str = "android.intent.action.MAIN";
const LAUNCHER: &str = "android.intent.category.LAUNCHER";

pub(crate) struct Packages {
    session: Arc<Session>,
}

/// Package and class of a `ComponentName`.
pub(crate) fn component_name(env: &Env, name: Ref) -> Result<Option<(String, String)>, Thrown> {
    let Some(name) = name.non_null() else { return Ok(None) };
    let package = java::text_field(env, name, "mPackage")?.unwrap_or_default();
    Ok(Some((package, java::text_field(env, name, "mClass")?.unwrap_or_default())))
}

impl Packages {
    fn is_installed(&self, name: &str) -> bool {
        self.session.package(name).is_some()
    }

    fn package_info(&self, env: &Env, name: String, flags: i64) -> Result<Ref, Thrown> {
        match self.session.package(&name) {
            Some(app) => info::package(env, &app, flags),
            None => {
                google::looked_for(env, &name);
                platform::package(env, &name, flags)
            }
        }
    }

    fn application_info(&self, env: &Env, name: String, flags: i64) -> Result<Ref, Thrown> {
        application(env, &name, flags)
    }

    fn component_info(&self, env: &Env, kind: ComponentKind, name: Ref, flags: i64) -> Result<Ref, Thrown> {
        let Some((package, class)) = component_name(env, name)? else { return Ok(Ref::NULL) };
        let Some(app) = self.session.package(&package) else { return Ok(Ref::NULL) };
        app.component(kind, &class).map_or(Ok(Ref::NULL), |c| info::component(env, &app, c, flags))
    }

    fn activity_info(&self, env: &Env, name: Ref, flags: i64) -> Result<Ref, Thrown> {
        match crate::system::activity(env, name)? {
            Some(screen) => Ok(screen),
            None => self.component_info(env, ComponentKind::Activity, name, flags),
        }
    }

    fn receiver_info(&self, env: &Env, name: Ref, flags: i64) -> Result<Ref, Thrown> {
        self.component_info(env, ComponentKind::Receiver, name, flags)
    }

    fn service_info(&self, env: &Env, name: Ref, flags: i64) -> Result<Ref, Thrown> {
        self.component_info(env, ComponentKind::Service, name, flags)
    }

    fn provider_info(&self, env: &Env, name: Ref, flags: i64) -> Result<Ref, Thrown> {
        self.component_info(env, ComponentKind::Provider, name, flags)
    }

    /// `InstrumentationInfo` of tests by the name of their class.
    fn tests_info(&self, env: &Env, name: Ref, flags: i32) -> Result<Ref, Thrown> {
        let Some((package, class)) = component_name(env, name)? else { return Ok(Ref::NULL) };
        let Some(app) = self.session.package(&package) else { return Ok(Ref::NULL) };
        let own = app.manifest.instrumentation.iter().find(|i| i.name == class);
        own.map_or(Ok(Ref::NULL), |i| info::tests(env, &app, i, i64::from(flags)))
    }

    /// The tests for a package, or all of them.
    fn query_tests(&self, env: &Env, target: Option<String>, flags: i32) -> Result<Ref, Thrown> {
        let out = env.new_object("java/util/ArrayList", "()V", ())?;
        for app in self.session.packages() {
            let is_wanted = |i: &&Instrumentation| target.as_ref().is_none_or(|t| *t == i.target_package);
            for one in app.manifest.instrumentation.iter().filter(is_wanted) {
                let info = info::tests(env, &app, one, i64::from(flags))?;
                env.call::<bool>(out, "add", "(Ljava/lang/Object;)Z", (info,))?;
            }
        }
        java::slice(env, out)
    }

    fn uid(&self, env: &Env, name: String, _flags: i64) -> i32 {
        if self.is_installed(&name) {
            return app_user(env) as i32;
        }
        google::looked_for(env, &name);
        platform::uid(&name).unwrap_or(-1)
    }

    fn packages_for_uid(&self, env: &Env, uid: i32) -> Result<Ref, Thrown> {
        if let Some((package, _)) = platform::user(uid) {
            return env.new_string_array(&[package]);
        }
        if uid != app_user(env) as i32 {
            return Ok(Ref::NULL);
        }
        let all = self.session.packages();
        env.new_string_array(&all.iter().map(|app| app.package()).collect::<Vec<_>>())
    }

    fn name_for_uid(&self, env: &Env, uid: i32) -> Option<String> {
        if uid == app_user(env) as i32 {
            return Some(self.session.app.package().to_owned());
        }
        platform::user(uid).map(|(_, name)| name.to_owned())
    }

    fn names_for_uids(&self, env: &Env, all: Ref) -> Result<Ref, Thrown> {
        let all = if all.is_null() { Vec::new() } else { env.read_array::<i32>(all)? };
        if all.is_empty() {
            return Ok(Ref::NULL);
        }
        java::array(env, "java/lang/String", all, |uid| {
            java::text(env, self.name_for_uid(env, uid).as_deref())
        })
    }

    /// The packages that a caller wants to see in a list.
    fn shown(&self, flags: i64) -> Vec<Arc<InstalledApp>> {
        if flags & (get::SYSTEM_ONLY | get::FACTORY_ONLY) != 0 { Vec::new() } else { self.session.packages() }
    }

    fn installed_packages(&self, env: &Env, flags: i64) -> Result<Ref, Thrown> {
        let list = java::list(env, self.shown(flags), |app| info::package(env, &app, flags))?;
        java::add(env, list, platform::package(env, crate::system::PACKAGE, flags)?)?;
        java::slice(env, list)
    }

    fn installed_applications(&self, env: &Env, flags: i64) -> Result<Ref, Thrown> {
        let list = java::list(env, self.shown(flags), |app| info::application(env, &app, flags))?;
        java::add(env, list, platform::application(env, crate::system::PACKAGE)?)?;
        java::slice(env, list)
    }

    /// The packages that have at least one of some permissions. The answer tells which.
    fn holders(&self, env: &Env, permissions: Ref, flags: i64) -> Result<Ref, Thrown> {
        let wanted = java::strings(env, permissions)?;
        let out = env.new_object("java/util/ArrayList", "()V", ())?;
        for app in self.shown(flags) {
            let has: Vec<&String> = wanted.iter().filter(|name| app.has_permission(name)).collect();
            if !has.is_empty() {
                let info = info::package(env, &app, flags)?;
                if flags & get::PERMISSIONS == 0 {
                    env.set_field(info, "requestedPermissions", env.new_string_array(&has)?)?;
                    env.set_field(
                        info,
                        "requestedPermissionsFlags",
                        env.new_array_from(&vec![1 | 2; has.len()])?,
                    )?;
                }
                java::add(env, out, info)?;
            }
        }
        java::slice(env, out)
    }

    /// An `IntentSender` that starts a package as the home screen does. For a package that nobody can start it fails when it is
    /// sent.
    fn launch_sender(&self, env: &Env, package: String) -> Result<Ref, Thrown> {
        let action = env.new_string(MAIN)?;
        let intent = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (action,))?;
        let app = self.session.package(&package);
        let package = env.new_string(&package)?;
        match app.as_ref().and_then(|app| app.manifest.main_activity()) {
            Some(main) => {
                let types = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
                env.call::<Ref>(intent, "setClassName", types, (package, env.new_string(&main.name)?))?;
            }
            None => {
                let types = "(Ljava/lang/String;)Landroid/content/Intent;";
                env.call::<Ref>(intent, "setPackage", types, (package,))?;
            }
        }
        let intents = java::array(env, "android/content/Intent", [intent], Ok)?;
        let sender = pending::senders(env).get(env, &pending::Wanted::of_activity(intents))?;
        env.new_object("android/content/IntentSender", "(Landroid/content/IIntentSender;)V", (sender,))
    }

    fn query(
        &self,
        env: &Env,
        kind: ComponentKind,
        intent: Ref,
        kind_text: Option<String>,
        flags: i64,
    ) -> Result<Ref, Thrown> {
        let packages = self.session.packages();
        let found = intents::query(env, &packages, kind, intent, kind_text.as_deref(), flags)?;
        let is_answered = !found.is_empty();
        let list = java::list(env, found, |m| m.resolve_info(env, flags))?;
        if kind == ComponentKind::Activity
            && let Some(screen) = crate::system::resolve(env, intent, is_answered)?
        {
            env.call::<bool>(list, "add", "(Ljava/lang/Object;)Z", (resolve_info(env, screen)?,))?;
        }
        if kind == ComponentKind::Activity && asks_for_apps(env, intent)? {
            crate::system::launchable(env, |activity| {
                let screen = resolve_info(env, activity)?;
                env.call::<bool>(list, "add", "(Ljava/lang/Object;)Z", (screen,)).map(drop)
            })?;
        }
        // `DocumentsContract.isDocumentUri` looks here for the authority of an address.
        if kind == ComponentKind::Provider
            && java::text_field(env, intent, "mAction")?.as_deref() == Some(DOCUMENTS_PROVIDER)
            && java::text_field(env, intent, "mPackage")?.is_none()
            && let Some(info) = super::provider::system_info(env, super::provider::DOCUMENTS)?
        {
            let found = env.new_object("android/content/pm/ResolveInfo", "()V", ())?;
            env.set_field(found, "providerInfo", info)?;
            env.call::<bool>(list, "add", "(Ljava/lang/Object;)Z", (found,))?;
        }
        java::slice(env, list)
    }

    fn query_activities(
        &self,
        env: &Env,
        intent: Ref,
        mime: Option<String>,
        flags: i64,
    ) -> Result<Ref, Thrown> {
        self.query(env, ComponentKind::Activity, intent, mime, flags)
    }

    fn query_receivers(
        &self,
        env: &Env,
        intent: Ref,
        mime: Option<String>,
        flags: i64,
    ) -> Result<Ref, Thrown> {
        self.query(env, ComponentKind::Receiver, intent, mime, flags)
    }

    fn query_services(
        &self,
        env: &Env,
        intent: Ref,
        mime: Option<String>,
        flags: i64,
    ) -> Result<Ref, Thrown> {
        self.query(env, ComponentKind::Service, intent, mime, flags)
    }

    fn query_providers(
        &self,
        env: &Env,
        intent: Ref,
        mime: Option<String>,
        flags: i64,
    ) -> Result<Ref, Thrown> {
        self.query(env, ComponentKind::Provider, intent, mime, flags)
    }

    fn resolve(
        &self,
        env: &Env,
        kind: ComponentKind,
        intent: Ref,
        mime: Option<String>,
        flags: i64,
    ) -> Result<Ref, Thrown> {
        let packages = self.session.packages();
        let found = intents::query(env, &packages, kind, intent, mime.as_deref(), flags)?;
        found.first().map_or(Ok(Ref::NULL), |m| m.resolve_info(env, flags))
    }

    fn resolve_activity(
        &self,
        env: &Env,
        intent: Ref,
        mime: Option<String>,
        flags: i64,
    ) -> Result<Ref, Thrown> {
        // The platform looks only for activities that accept intents without a name.
        let (kind, flags) = (ComponentKind::Activity, flags | get::DEFAULT_ONLY);
        let packages = self.session.packages();
        let own = intents::query(env, &packages, kind, intent, mime.as_deref(), flags)?;
        let screen = crate::system::resolve(env, intent, !own.is_empty())?;
        // Several can do it equally well, so a person chooses.
        let is_open = match &own[..] {
            [_] => screen.is_some(),
            [first, second, ..] => first.is_equal(second) || screen.is_some(),
            [] => false,
        };
        match (own.first(), screen) {
            _ if is_open => resolve_info(env, crate::system::resolver(env)?),
            (Some(own), _) => own.resolve_info(env, flags),
            (None, Some(screen)) => resolve_info(env, screen),
            (None, None) => Ok(Ref::NULL),
        }
    }

    fn resolve_service(
        &self,
        env: &Env,
        intent: Ref,
        mime: Option<String>,
        flags: i64,
    ) -> Result<Ref, Thrown> {
        self.resolve(env, ComponentKind::Service, intent, mime, flags)
    }

    fn resolve_provider(&self, env: &Env, authority: String, flags: i64) -> Result<Ref, Thrown> {
        for app in self.session.packages() {
            if let Some(own) = app.manifest.providers.iter().find(|p| p.authorities.contains(&authority)) {
                return info::component(env, &app, own, flags);
            }
        }
        Ok(super::provider::system_info(env, &authority)?.unwrap_or_default())
    }

    /// Providers of a process, which the app makes when it starts.
    fn query_content_providers(
        &self,
        env: &Env,
        process: Option<String>,
        _uid: i32,
        flags: i64,
    ) -> Result<Ref, Thrown> {
        let out = env.new_object("java/util/ArrayList", "()V", ())?;
        for app in self.session.packages() {
            let own = providers_of(env, &app, process.as_deref(), flags)?;
            env.call::<bool>(out, "addAll", "(Ljava/util/Collection;)Z", (own,))?;
        }
        java::slice(env, out)
    }

    /// The certificates that a package is signed with now, or nothing when it is not here.
    fn keys(&self, env: &Env, package: &str) -> Option<Vec<bareapk_apk::Bytes>> {
        let first = |s: &Signature| s.signers.iter().filter_map(|s| s.first().cloned()).collect::<Vec<_>>();
        if let Some(app) = self.session.package(package) {
            return Some(app.signature.as_ref().map(first).unwrap_or_default());
        }
        platform::uid(package)?;
        Some(platform::platform(env)?.signature.as_ref().map(first).unwrap_or_default())
    }

    fn check_signatures(&self, env: &Env, first: String, second: String) -> i32 {
        match (self.keys(env, &first), self.keys(env, &second)) {
            (Some(first), Some(second)) if first == second => SIGNATURE_MATCH,
            (Some(_), Some(_)) => SIGNATURE_NO_MATCH,
            _ => SIGNATURE_UNKNOWN_PACKAGE,
        }
    }

    fn features(&self, env: &Env) -> Result<Ref, Thrown> {
        let gl = cfg!(any(feature = "gl", feature = "gl-remote")).then_some(None);
        let version_of_gl = crate::phone::graphics::version(&self.session.device) as i32;
        let own: Vec<(String, i32)> = features(env.vm(), &self.session).collect();
        let all = own.iter().map(|(name, version)| (Some(name.as_str()), *version));
        let list = java::list(env, all.chain(gl.map(|name| (name, 0))), |(name, version)| {
            info::feature(env, name, version, if name.is_none() { version_of_gl } else { 0 }, 0)
        })?;
        java::slice(env, list)
    }

    fn has_feature(&self, env: &Env, name: String, version: i32) -> bool {
        has_feature(env.vm(), &self.session, &name, version)
    }

    fn check_permission(&self, _env: &Env, name: String, package: String) -> i32 {
        let is_open = || platform::uid(&package).is_some();
        let has = self.session.package(&package).map_or_else(is_open, |app| app.has_permission(&name));
        if has { GRANTED } else { DENIED }
    }

    fn library_names(&self, env: &Env) -> Result<Ref, Thrown> {
        let names: Vec<&str> = self.session.app.libraries.iter().map(|l| l.name.as_str()).collect();
        env.new_string_array(&names)
    }

    /// `kind` is 0 for a whole certificate and 1 for its SHA-256.
    fn has_certificate(&self, env: &Env, package: String, wanted: Ref, kind: i32) -> Result<bool, Thrown> {
        let app = self.session.package(&package);
        let Some(signature) = app.as_ref().and_then(|app| app.signature.as_ref()) else { return Ok(false) };
        let wanted: Vec<u8> = env.read_array::<i8>(wanted)?.into_iter().map(|b| b as u8).collect();
        let present = signature.signers.iter().filter_map(|s| s.first());
        Ok(present.chain(&signature.lineage).any(|der| match kind {
            1 => sha2::Sha256::digest(der)[..] == wanted[..],
            _ => der[..] == wanted[..],
        }))
    }

    /// `null` says that nobody knows who installed the app, as for one that came from a computer.
    fn install_source(&self, env: &Env, package: String) -> Result<Ref, Thrown> {
        if !self.is_installed(&package) {
            return Ok(Ref::NULL);
        }
        let text =
            "(Ljava/lang/String;Landroid/content/pm/SigningInfo;Ljava/lang/String;Ljava/lang/String;)V";
        env.new_object(
            "android/content/pm/InstallSourceInfo",
            text,
            (Ref::NULL, Ref::NULL, Ref::NULL, Ref::NULL),
        )
    }
}

/// `ResolveInfo` of a screen of the system by its `ActivityInfo`.
fn resolve_info(env: &Env, info: Ref) -> Result<Ref, Thrown> {
    let out = env.new_object("android/content/pm/ResolveInfo", "()V", ())?;
    env.set_field(out, "activityInfo", info)?;
    env.set_field(out, "isDefault", true)?;
    // `IntentFilter.MATCH_CATEGORY_EMPTY` and `MATCH_ADJUSTMENT_NORMAL`.
    env.set_field(out, "match", 0x0010_8000)?;
    Ok(out)
}

/// Only the system chooses which app opens something.
fn refuse_preference(env: &Env) -> Result<(), Thrown> {
    let text = "Permission Denial: it needs android.permission.SET_PREFERRED_APPLICATIONS";
    Err(env.throw("java/lang/SecurityException", text))
}

/// If an intent asks for everything that a home screen can start.
fn asks_for_apps(env: &Env, intent: Ref) -> Result<bool, Thrown> {
    let is_open = java::text_field(env, intent, "mPackage")?.is_none_or(|p| p == crate::system::PACKAGE)
        && env.field::<Ref>(intent, "mComponent")?.is_null();
    Ok(is_open && is_main(env, intent)?)
}

/// If an intent is the one that the icon of an app sends.
pub(crate) fn is_main(env: &Env, intent: Ref) -> Result<bool, Thrown> {
    if java::text_field(env, intent, "mAction")?.as_deref() != Some(MAIN) {
        return Ok(false);
    }
    env.call(intent, "hasCategory", "(Ljava/lang/String;)Z", (env.new_string(LAUNCHER)?,))
}

/// Runs `each` for the `ActivityInfo` of everything that a home screen can start: activities of the app and of the packages
/// beside it, then screens of the system.
pub(crate) fn launchable(env: &Env, mut each: impl FnMut(Ref) -> Result<(), Thrown>) -> Result<(), Thrown> {
    let session = crate::session::session(env);
    let is_shown = |c: &Component| c.filters.iter().any(|f| f.has_action(MAIN) && f.has_category(LAUNCHER));
    for app in session.packages() {
        for component in app.manifest.activities.iter().filter(|c| is_shown(c) && app.is_enabled(c)) {
            each(info::component(env, &app, component, 0)?)?;
        }
    }
    crate::system::launchable(env, each)
}

/// `ApplicationInfo` of a package, or null when the device does not have it.
pub(crate) fn application(env: &Env, name: &str, flags: i64) -> Result<Ref, Thrown> {
    match crate::session::session(env).package(name) {
        Some(app) => info::application(env, &app, flags),
        None => {
            google::looked_for(env, name);
            platform::application(env, name)
        }
    }
}

/// `ProviderInfo` of the providers of a package in a process, those that start first in front.
pub(crate) fn providers_of(
    env: &Env,
    app: &InstalledApp,
    process: Option<&str>,
    flags: i64,
) -> Result<Ref, Thrown> {
    use bareapk_apk::manifest::attr::INIT_ORDER;
    let all = app.manifest.providers.iter();
    let mut own: Vec<_> = all.filter(|p| p.enabled && process.is_none_or(|name| p.process == name)).collect();
    own.sort_by_key(|p| std::cmp::Reverse(p.attributes.int(INIT_ORDER).unwrap_or(0)));
    let application = info::application(env, app, flags)?;
    java::list(env, own, |p| info::component_in(env, app, application, p, flags))
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let value = Packages { session: context.session.clone() };
    let service = context
        .service(value)
        .method("getPackageInfo", Packages::package_info)
        .method("getApplicationInfo", Packages::application_info)
        .method("getActivityInfo", Packages::activity_info)
        .method("getReceiverInfo", Packages::receiver_info)
        .method("getServiceInfo", Packages::service_info)
        .method("getProviderInfo", Packages::provider_info)
        .method("getInstrumentationInfoAsUser", Packages::tests_info)
        .method("queryInstrumentationAsUser", Packages::query_tests)
        .method("isPackageAvailable", |p: &Packages, env: &Env, name: String| {
            google::looked_for(env, &name);
            p.is_installed(&name) || platform::uid(&name).is_some()
        })
        .method("getPackageUid", Packages::uid)
        .method("getPackagesForUid", Packages::packages_for_uid)
        .method("getNameForUid", Packages::name_for_uid)
        .method("getTargetSdkVersion", |p: &Packages, _: &Env, name: String| {
            let of_device = platform::uid(&name).map_or(-1, |_| p.session.device.api as i32);
            p.session.package(&name).map_or(of_device, |app| app.manifest.target_sdk)
        })
        .method("getInstalledPackages", Packages::installed_packages)
        .method("getInstalledApplications", Packages::installed_applications)
        .method("queryIntentActivities", Packages::query_activities)
        .method("queryIntentActivityOptions", options::query)
        .method("queryIntentReceivers", Packages::query_receivers)
        .method("queryIntentServices", Packages::query_services)
        .method("queryIntentContentProviders", Packages::query_providers)
        .method("resolveIntent", Packages::resolve_activity)
        .method("resolveService", Packages::resolve_service)
        .method("resolveContentProvider", Packages::resolve_provider)
        .method("queryContentProviders", Packages::query_content_providers)
        .method("checkSignatures", Packages::check_signatures)
        .method(
            "checkUidSignatures",
            |_: &Packages, _: &Env, one: i32, other: i32| {
                if one == other { SIGNATURE_MATCH } else { SIGNATURE_NO_MATCH }
            },
        )
        .method("isProtectedBroadcast", |_: &Packages, env: &Env, action: String| {
            super::activity::broadcasts::is_protected(env, &action)
        })
        .method("getPackageGids", |_: &Packages, env: &Env| env.new_array::<i32>(0))
        .method("getSharedLibraries", |_: &Packages, env: &Env| java::empty_slice(env))
        .method("getSystemAvailableFeatures", Packages::features)
        .method("hasSystemFeature", Packages::has_feature)
        .method("checkPermission", Packages::check_permission)
        .method("getSystemSharedLibraryNames", Packages::library_names)
        .method("getInstallSourceInfo", Packages::install_source)
        .method("hasSigningCertificate", Packages::has_certificate)
        // It has no modules that are updated on their own.
        .method("getModuleInfo", |_: &Packages, _: &Env| Ref::NULL)
        .method("getInstalledModules", |_: &Packages, env: &Env| {
            env.new_object("java/util/ArrayList", "()V", ())
        })
        .method("canRequestPackageInstalls", |p: &Packages, _: &Env| {
            let asks = |name: &String| name == "android.permission.REQUEST_INSTALL_PACKAGES";
            p.session.app.manifest.permissions.iter().any(|p| asks(&p.name))
        })
        .method("getInstallReason", |_: &Packages, _: &Env| 0)
        .method("getPackageInstaller", {
            let slot = std::sync::OnceLock::<bareapk_vm::Global>::new();
            // The service lives as long as the runtime, and so does this one.
            move |p: &Packages, env: &Env| {
                if let Some(known) = slot.get() {
                    return Ok(known.get(env));
                }
                let new = installer::find(env, &p.session)?;
                Ok::<Ref, Thrown>(slot.get_or_init(|| env.global(new)).get(env))
            }
        })
        .method(
            "getPermissionControllerPackageName",
            |_: &Packages, _: &Env| "com.android.permissioncontroller",
        )
        .method("getPropertyAsUser", properties::get)
        .method("queryProperty", properties::query)
        .method("getInstallerPackageName", |_: &Packages, _: &Env| Ref::NULL)
        .method("setSplashScreenTheme", |_: &Packages, _: &Env| {})
        // Permissions of apps that nobody uses stay here.
        .method("isAutoRevokeWhitelisted", |_: &Packages, _: &Env| false)
        .method("isInstantApp", |_: &Packages, _: &Env| false)
        .method("isSafeMode", |_: &Packages, _: &Env| false)
        .method("getComponentEnabledSetting", Packages::enabled)
        .method("setComponentEnabledSetting", Packages::set_enabled)
        .method("setComponentEnabledSettings", Packages::set_all_enabled)
        .method("getApplicationEnabledSetting", Packages::whole_enabled)
        .method("setApplicationEnabledSetting", Packages::set_whole_enabled)
        .method("getNamesForUids", Packages::names_for_uids)
        .method("getPackagesHoldingPermissions", Packages::holders)
        .method("getLaunchIntentSenderForPackage", Packages::launch_sender)
        .method("addPreferredActivity", |_: &Packages, env: &Env| refuse_preference(env))
        .method("replacePreferredActivity", |_: &Packages, env: &Env| refuse_preference(env))
        // Nobody can choose an app for good, so there is nothing to tell or to forget.
        .method("getPreferredActivities", |_: &Packages, _: &Env| 0)
        .method("clearPackagePreferredActivities", |_: &Packages, _: &Env| {})
        .method("notifyPackageUse", |_: &Packages, _: &Env| {})
        .method("getServicesSystemSharedLibraryPackageName", |_: &Packages, _: &Env| "android.ext.services")
        .method("getSharedSystemSharedLibraryPackageName", |_: &Packages, _: &Env| "android.ext.shared");
    service.build(env)
}
