//! `IPackageManager` and `IPermissionManager`: what is installed, and what may use what.
//!
//! The device has two packages: the platform, called `android`, and the app of the session.

pub(crate) mod info;
pub(crate) mod installer;
mod intents;

use std::sync::Arc;

use bareapk_apk::manifest::{Component, ComponentKind};
use bareapk_vm::{Env, Ref, Thrown};
use sha2::Digest;

use super::Context;
use crate::java;
use crate::session::Session;
use info::get;
use intents::Intents;
pub(crate) use intents::matches;

const GRANTED: i32 = 0;
const DENIED: i32 = -1;
/// Results of `checkSignatures`.
const SIGNATURE_MATCH: i32 = 0;
const SIGNATURE_UNKNOWN_PACKAGE: i32 = -4;

/// What the device can do, as `PackageManager.FEATURE_*`.
const FEATURES: [&str; 19] = [
    "android.hardware.audio.output",
    "android.hardware.faketouch",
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
    intents: Intents,
}

/// Package and class of a `ComponentName`.
pub(crate) fn component_name(env: &Env, name: Ref) -> Result<Option<(String, String)>, Thrown> {
    let Some(name) = name.non_null() else { return Ok(None) };
    let package = java::text_field(env, name, "mPackage")?.unwrap_or_default();
    Ok(Some((package, java::text_field(env, name, "mClass")?.unwrap_or_default())))
}

impl Packages {
    fn is_app(&self, name: &str) -> bool {
        name == self.session.app.package()
    }

    fn package_info(&self, env: &Env, name: String, flags: i64) -> Result<Ref, Thrown> {
        if self.is_app(&name) { info::package(env, &self.session, flags) } else { Ok(Ref::NULL) }
    }

    fn application_info(&self, env: &Env, name: String, flags: i64) -> Result<Ref, Thrown> {
        application(env, &name, flags)
    }

    fn component_info(&self, env: &Env, kind: ComponentKind, name: Ref, flags: i64) -> Result<Ref, Thrown> {
        let Some((package, class)) = component_name(env, name)? else { return Ok(Ref::NULL) };
        let found = self.session.app.component(kind, &class).filter(|_| self.is_app(&package));
        found.map_or(Ok(Ref::NULL), |c| info::component(env, &self.session, c, flags))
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

    fn uid(&self, env: &Env, name: String, _flags: i64) -> i32 {
        match name.as_str() {
            "android" => 1000,
            _ if self.is_app(&name) => env.vm().os().getuid() as i32,
            _ => -1,
        }
    }

    fn packages_for_uid(&self, env: &Env, uid: i32) -> Result<Ref, Thrown> {
        match uid {
            1000 => env.new_string_array(&["android"]),
            _ if uid == env.vm().os().getuid() as i32 => env.new_string_array(&[self.session.app.package()]),
            _ => Ok(Ref::NULL),
        }
    }

    fn name_for_uid(&self, env: &Env, uid: i32) -> Option<String> {
        match uid {
            1000 => Some("android.uid.system:1000".into()),
            _ if uid == env.vm().os().getuid() as i32 => Some(self.session.app.package().to_owned()),
            _ => None,
        }
    }

    fn installed_packages(&self, env: &Env, flags: i64) -> Result<Ref, Thrown> {
        let list = java::list(env, [()], |()| info::package(env, &self.session, flags))?;
        java::slice(env, list)
    }

    fn installed_applications(&self, env: &Env, flags: i64) -> Result<Ref, Thrown> {
        let list = java::list(env, [()], |()| info::application(env, &self.session, flags))?;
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
        let found = self.intents.query(env, &self.session, kind, intent, kind_text.as_deref(), flags)?;
        let list = java::list(env, found, |m| m.resolve_info(env, &self.session, flags))?;
        if kind == ComponentKind::Activity
            && let Some(screen) = crate::system::resolve(env, intent)?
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
        let found = self.intents.query(env, &self.session, kind, intent, mime.as_deref(), flags)?;
        found.first().map_or(Ok(Ref::NULL), |m| m.resolve_info(env, &self.session, flags))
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
        let own = self.intents.query(env, &self.session, kind, intent, mime.as_deref(), flags)?;
        let screen = crate::system::resolve(env, intent)?;
        // Several can do it equally well, so a person chooses.
        let is_open = match &own[..] {
            [_] => screen.is_some(),
            [first, second, ..] => first.is_equal(second) || screen.is_some(),
            [] => false,
        };
        match (own.first(), screen) {
            _ if is_open => resolve_info(env, crate::system::resolver(env)?),
            (Some(own), _) => own.resolve_info(env, &self.session, flags),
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
        let providers = &self.session.app.manifest.providers;
        match providers.iter().find(|p| p.authorities.contains(&authority)) {
            Some(own) => info::component(env, &self.session, own, flags),
            None => Ok(super::provider::system_info(env, &authority)?.unwrap_or_default()),
        }
    }

    /// Providers of a process, which the app makes when it starts.
    fn query_content_providers(
        &self,
        env: &Env,
        process: Option<String>,
        _uid: i32,
        flags: i64,
    ) -> Result<Ref, Thrown> {
        let list = self.providers_of(env, process.as_deref(), flags)?;
        java::slice(env, list)
    }

    fn providers_of(&self, env: &Env, process: Option<&str>, flags: i64) -> Result<Ref, Thrown> {
        providers_of(env, &self.session, process, flags)
    }

    fn check_signatures(&self, _env: &Env, first: String, second: String) -> i32 {
        match (self.is_app(&first), self.is_app(&second)) {
            (true, true) => SIGNATURE_MATCH,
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
        if self.is_app(&package) && self.session.app.has_permission(&name) { GRANTED } else { DENIED }
    }

    /// `PackageManager.COMPONENT_ENABLED_STATE_*`. 0 stands for what the manifest says.
    fn enabled(&self, env: &Env, name: Ref) -> Result<i32, Thrown> {
        let name = component_name(env, name)?.map(|(_, class)| class).unwrap_or_default();
        Ok(self.session.app.switch(&name))
    }

    fn set_enabled(&self, env: &Env, name: Ref, state: i32) -> Result<(), Thrown> {
        if let Some((_, class)) = component_name(env, name)? {
            self.session.app.set_switch(&self.session.options.profile, class, state);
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
        let Some(signature) = self.session.app.signature.as_ref().filter(|_| self.is_app(&package)) else {
            return Ok(false);
        };
        let wanted: Vec<u8> = env.read_array::<i8>(wanted)?.into_iter().map(|b| b as u8).collect();
        let present = signature.signers.iter().filter_map(|s| s.first());
        Ok(present.chain(&signature.lineage).any(|der| match kind {
            1 => sha2::Sha256::digest(der)[..] == wanted[..],
            _ => der[..] == wanted[..],
        }))
    }

    /// `null` says that nobody knows who installed the app, as for one that came from a computer.
    fn install_source(&self, env: &Env, package: String) -> Result<Ref, Thrown> {
        if !self.is_app(&package) {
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

/// Runs `each` for the `ActivityInfo` of everything that a home screen can start: activities of the app, then screens of the
/// system.
pub(crate) fn launchable(env: &Env, mut each: impl FnMut(Ref) -> Result<(), Thrown>) -> Result<(), Thrown> {
    let session = crate::session::session(env);
    let is_shown = |c: &&Component| {
        c.filters.iter().any(|f| f.has_action(MAIN) && f.has_category(LAUNCHER)) && session.app.is_enabled(c)
    };
    for component in session.app.manifest.activities.iter().filter(is_shown) {
        each(info::component(env, &session, component, 0)?)?;
    }
    crate::system::launchable(env, each)
}

/// `ApplicationInfo` of a package, or null when the device does not have it.
pub(crate) fn application(env: &Env, name: &str, flags: i64) -> Result<Ref, Thrown> {
    let session = crate::session::session(env);
    if name == session.app.package() {
        info::application(env, &session, flags)
    } else if name == crate::system::PACKAGE {
        platform(env, session.device.api)
    } else {
        Ok(Ref::NULL)
    }
}

/// `ProviderInfo` of the providers of a process, those that start first in front.
pub(crate) fn providers_of(
    env: &Env,
    session: &Session,
    process: Option<&str>,
    flags: i64,
) -> Result<Ref, Thrown> {
    use bareapk_apk::manifest::attr::INIT_ORDER;
    let all = session.app.manifest.providers.iter();
    let mut own: Vec<_> = all.filter(|p| p.enabled && process.is_none_or(|name| p.process == name)).collect();
    own.sort_by_key(|p| std::cmp::Reverse(p.attributes.int(INIT_ORDER).unwrap_or(0)));
    java::list(env, own, |p| info::component(env, session, p, flags))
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
    let value = Packages { session: context.session.clone(), intents: Intents::default() };
    let service = context
        .service(value)
        .method("getPackageInfo", Packages::package_info)
        .method("getApplicationInfo", Packages::application_info)
        .method("getActivityInfo", Packages::activity_info)
        .method("getReceiverInfo", Packages::receiver_info)
        .method("getServiceInfo", Packages::service_info)
        .method("getProviderInfo", Packages::provider_info)
        .method("isPackageAvailable", |p: &Packages, _: &Env, name: String| p.is_app(&name))
        .method("getPackageUid", Packages::uid)
        .method("getPackagesForUid", Packages::packages_for_uid)
        .method("getNameForUid", Packages::name_for_uid)
        .method(
            "getTargetSdkVersion",
            |p: &Packages, _: &Env, name: String| {
                if p.is_app(&name) { p.session.app.manifest.target_sdk } else { -1 }
            },
        )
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
