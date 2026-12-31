//! `IPackageManager` and `IPermissionManager`: what is installed, and what may use what.
//!
//! The device has the platform, called `android`, the app of the session, and what tools installed beside it.

pub(crate) mod domains;
pub(crate) mod info;
pub(crate) mod installer;
mod intents;

use std::sync::Arc;

use bareapk_apk::manifest::{Component, ComponentKind, Instrumentation};
use bareapk_vm::{Env, Ref, Thrown};
use sha2::Digest;

use super::Context;
use crate::app::InstalledApp;
use crate::java;
use crate::session::Session;
use info::get;
pub(crate) use intents::{Filters, matches};

const GRANTED: i32 = 0;
const DENIED: i32 = -1;
/// Results of `checkSignatures`.
const SIGNATURE_MATCH: i32 = 0;
const SIGNATURE_NO_MATCH: i32 = -3;
const SIGNATURE_UNKNOWN_PACKAGE: i32 = -4;

/// What the device can do, as `PackageManager.FEATURE_*`.
const FEATURES: [&str; 22] = [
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
    "android.software.file_based_encryption",
    "android.software.input_methods",
    "android.software.print",
    "android.software.verified_boot",
    "android.software.webview",
];
/// OpenGL ES 3.2.
const GL_ES: i32 = 0x3_0002;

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
        self.session.package(&name).map_or(Ok(Ref::NULL), |app| info::package(env, &app, flags))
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
        match name.as_str() {
            "android" => 1000,
            _ if self.is_installed(&name) => env.vm().os().getuid() as i32,
            _ => -1,
        }
    }

    fn packages_for_uid(&self, env: &Env, uid: i32) -> Result<Ref, Thrown> {
        if uid == 1000 {
            return env.new_string_array(&["android"]);
        }
        if uid != env.vm().os().getuid() as i32 {
            return Ok(Ref::NULL);
        }
        let all = self.session.packages();
        env.new_string_array(&all.iter().map(|app| app.package()).collect::<Vec<_>>())
    }

    fn name_for_uid(&self, env: &Env, uid: i32) -> Option<String> {
        match uid {
            1000 => Some("android.uid.system:1000".into()),
            _ if uid == env.vm().os().getuid() as i32 => Some(self.session.app.package().to_owned()),
            _ => None,
        }
    }

    fn installed_packages(&self, env: &Env, flags: i64) -> Result<Ref, Thrown> {
        let list = java::list(env, self.session.packages(), |app| info::package(env, &app, flags))?;
        java::slice(env, list)
    }

    fn installed_applications(&self, env: &Env, flags: i64) -> Result<Ref, Thrown> {
        let list = java::list(env, self.session.packages(), |app| info::application(env, &app, flags))?;
        java::slice(env, list)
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

    fn check_signatures(&self, _env: &Env, first: String, second: String) -> i32 {
        let keys = |app: &InstalledApp| {
            let signers = app.signature.iter().flat_map(|s| &s.signers);
            signers.filter_map(|s| s.first().cloned()).collect::<Vec<_>>()
        };
        match (self.session.package(&first), self.session.package(&second)) {
            (Some(first), Some(second)) if keys(&first) == keys(&second) => SIGNATURE_MATCH,
            (Some(_), Some(_)) => SIGNATURE_NO_MATCH,
            _ => SIGNATURE_UNKNOWN_PACKAGE,
        }
    }

    fn features(&self, env: &Env) -> Result<Ref, Thrown> {
        let gl = [None];
        let names = FEATURES.iter().copied().map(Some).chain(gl);
        let list = java::list(env, names, |name| {
            info::feature(env, name, 0, if name.is_none() { GL_ES } else { 0 }, 0)
        })?;
        java::slice(env, list)
    }

    fn has_feature(&self, _env: &Env, name: String, version: i32) -> bool {
        version <= 0 && FEATURES.contains(&name.as_str())
    }

    fn check_permission(&self, _env: &Env, name: String, package: String) -> i32 {
        let has = self.session.package(&package).is_some_and(|app| app.has_permission(&name));
        if has { GRANTED } else { DENIED }
    }

    /// `PackageManager.COMPONENT_ENABLED_STATE_*`. 0 stands for what the manifest says.
    fn enabled(&self, env: &Env, name: Ref) -> Result<i32, Thrown> {
        let Some((package, class)) = component_name(env, name)? else { return Ok(0) };
        Ok(self.session.package(&package).map_or(0, |app| app.switch(&class)))
    }

    fn set_enabled(&self, env: &Env, name: Ref, state: i32) -> Result<(), Thrown> {
        if let Some((package, class)) = component_name(env, name)?
            && let Some(app) = self.session.package(&package)
        {
            app.set_switch(class, state);
        }
        Ok(())
    }

    fn set_all_enabled(&self, env: &Env, list: Ref) -> Result<(), Thrown> {
        java::for_each(env, list, |one| {
            let name = env.call(one, "getComponentName", "()Landroid/content/ComponentName;", ())?;
            self.set_enabled(env, name, env.call(one, "getEnabledState", "()I", ())?)
        })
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

/// If an intent asks for everything that a home screen can start.
fn asks_for_apps(env: &Env, intent: Ref) -> Result<bool, Thrown> {
    let is_open = java::text_field(env, intent, "mPackage")?.is_none_or(|p| p == crate::system::PACKAGE)
        && env.field::<Ref>(intent, "mComponent")?.is_null();
    if !is_open || java::text_field(env, intent, "mAction")?.as_deref() != Some(MAIN) {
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
    let session = crate::session::session(env);
    if let Some(app) = session.package(name) {
        info::application(env, &app, flags)
    } else if name == crate::system::PACKAGE {
        platform(env, session.device.api)
    } else {
        Ok(Ref::NULL)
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
    java::list(env, own, |p| info::component(env, app, p, flags))
}

/// The package of the platform, which some code asks for its version or resources.
pub(crate) fn platform(env: &Env, api: u32) -> Result<Ref, Thrown> {
    let out = env.new_object("android/content/pm/ApplicationInfo", "()V", ())?;
    for field in ["packageName", "processName"] {
        java::set_text(env, out, field, Some("android"))?;
    }
    for field in ["sourceDir", "publicSourceDir"] {
        java::set_text(env, out, field, Some("/system/framework/framework-res.apk"))?;
    }
    java::set_text(env, out, "dataDir", Some("/data/system"))?;
    env.set_field(out, "uid", 1000)?;
    // `FLAG_SYSTEM`, `FLAG_HAS_CODE`, `FLAG_PERSISTENT`, `FLAG_INSTALLED`.
    env.set_field(out, "flags", 1 | 1 << 2 | 1 << 3 | 1 << 23)?;
    env.set_field(out, "targetSdkVersion", api as i32)?;
    Ok(out)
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
        .method("isPackageAvailable", |p: &Packages, _: &Env, name: String| p.is_installed(&name))
        .method("getPackageUid", Packages::uid)
        .method("getPackagesForUid", Packages::packages_for_uid)
        .method("getNameForUid", Packages::name_for_uid)
        .method("getTargetSdkVersion", |p: &Packages, _: &Env, name: String| {
            p.session.package(&name).map_or(-1, |app| app.manifest.target_sdk)
        })
        .method("getInstalledPackages", Packages::installed_packages)
        .method("getInstalledApplications", Packages::installed_applications)
        .method("queryIntentActivities", Packages::query_activities)
        .method("queryIntentReceivers", Packages::query_receivers)
        .method("queryIntentServices", Packages::query_services)
        .method("queryIntentContentProviders", Packages::query_providers)
        .method("resolveIntent", Packages::resolve_activity)
        .method("resolveService", Packages::resolve_service)
        .method("resolveContentProvider", Packages::resolve_provider)
        .method("queryContentProviders", Packages::query_content_providers)
        .method("checkSignatures", Packages::check_signatures)
        .method("getSystemAvailableFeatures", Packages::features)
        .method("hasSystemFeature", Packages::has_feature)
        .method("checkPermission", Packages::check_permission)
        .method("getSystemSharedLibraryNames", Packages::library_names)
        .method("getInstallSourceInfo", Packages::install_source)
        .method("hasSigningCertificate", Packages::has_certificate)
        // It has no modules that are updated on their own.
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
            let installer = installer::make(env, context.session)?;
            // The service lives as long as the runtime, and so does this one.
            let _ = slot.set(env.global(installer));
            move |_: &Packages, env: &Env| slot.get().map_or(Ref::NULL, |i| i.get(env))
        })
        .method(
            "getPermissionControllerPackageName",
            |_: &Packages, _: &Env| "com.android.permissioncontroller",
        )
        .method("getPropertyAsUser", |_: &Packages, _: &Env| Ref::NULL)
        .method("getInstallerPackageName", |_: &Packages, _: &Env| Ref::NULL)
        .method("setSplashScreenTheme", |_: &Packages, _: &Env| {})
        // Permissions of apps that nobody uses stay here.
        .method("isAutoRevokeWhitelisted", |_: &Packages, _: &Env| false)
        .method("isInstantApp", |_: &Packages, _: &Env| false)
        .method("isSafeMode", |_: &Packages, _: &Env| false)
        .method("getComponentEnabledSetting", Packages::enabled)
        .method("setComponentEnabledSetting", Packages::set_enabled)
        .method("setComponentEnabledSettings", Packages::set_all_enabled)
        .method("getApplicationEnabledSetting", |_: &Packages, _: &Env| 0)
        .method("notifyPackageUse", |_: &Packages, _: &Env| {})
        .method("getServicesSystemSharedLibraryPackageName", |_: &Packages, _: &Env| "android.ext.services")
        .method("getSharedSystemSharedLibraryPackageName", |_: &Packages, _: &Env| "android.ext.shared");
    service.build(env)
}
