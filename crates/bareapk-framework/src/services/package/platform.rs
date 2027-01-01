//! The packages that each device has: the platform and its command line. Their facts are in the resources of the platform.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use bareapk_apk::manifest::Manifest;
use bareapk_apk::res::{ApkAssets, AssetManager, Usage};
use bareapk_apk::sign::{self, Signature, SignatureScheme};
use bareapk_vm::{Env, Ref, Thrown};

use super::info::{self, get};
use crate::java;
use crate::session::session;
use crate::system::PACKAGE;

pub(crate) const SHELL: &str = "com.android.shell";
const APK: &str = "/system/framework/framework-res.apk";
/// In the platform folder, in DER.
const CERTIFICATE: &str = "etc/security/platform.cer";
pub(crate) const SYSTEM_UID: i32 = 1000;
pub(crate) const SHELL_UID: i32 = 2000;
/// 2009-01-01, the date of each file in a system image.
const INSTALLED_AT: i64 = 1_230_768_000_000;

pub(crate) struct Platform {
    pub manifest: Manifest,
    pub signature: Option<Signature>,
}

#[derive(Default)]
struct Known(OnceLock<Option<Arc<Platform>>>);

/// The description of the platform. It is large, so only the first question about it reads it.
pub(crate) fn platform(env: &Env) -> Option<Arc<Platform>> {
    env.vm().extension::<Known>().0.get_or_init(|| read(env)).clone()
}

fn read(env: &Env) -> Option<Arc<Platform>> {
    let session = session(env);
    let file = session.options.image.join("framework-res.apk");
    let read = || -> bareapk_apk::Result<Platform> {
        let apk = Arc::new(ApkAssets::open(file, None, Usage { system: true, ..Usage::default() })?);
        let mut assets = AssetManager::new();
        assets.set_apks(vec![apk.clone()]);
        let manifest = Manifest::read(&mut assets, 0)?;
        let signature = apk.archive().and_then(|archive| sign::signers(archive, session.device.api).ok());
        let signature = signature.or_else(|| unsigned(&session.options.image.join(CERTIFICATE)));
        Ok(Platform { manifest, signature })
    };
    match read() {
        Ok(platform) => Some(Arc::new(platform)),
        Err(error) => {
            env.vm().note_missing(&format!("description of the platform: {error}"));
            None
        }
    }
}

/// The signature of a platform that is made from sources, not by a vendor. Nobody has signed its resources, so the certificate
/// lies beside them.
fn unsigned(certificate: &Path) -> Option<Signature> {
    let der = std::fs::read(certificate).ok()?;
    Some(Signature { scheme: SignatureScheme::V1, signers: vec![vec![der.into()]], lineage: Vec::new() })
}

/// The user of a package of the device.
pub(super) fn uid(name: &str) -> Option<i32> {
    match name {
        PACKAGE => Some(SYSTEM_UID),
        SHELL => Some(SHELL_UID),
        _ => None,
    }
}

/// The package of a user of the device, and the name of the user.
pub(super) fn user(uid: i32) -> Option<(&'static str, &'static str)> {
    match uid {
        SYSTEM_UID => Some((PACKAGE, "android.uid.system:1000")),
        SHELL_UID => Some((SHELL, "android.uid.shell:2000")),
        _ => None,
    }
}

/// `ApplicationInfo` of a package of the device, or null for another name.
pub(crate) fn application(env: &Env, name: &str) -> Result<Ref, Thrown> {
    let Some(uid) = uid(name) else { return Ok(Ref::NULL) };
    let out = env.new_object("android/content/pm/ApplicationInfo", "()V", ())?;
    for field in ["packageName", "processName"] {
        java::set_text(env, out, field, Some(name))?;
    }
    let is_shell = name == SHELL;
    let file = if is_shell { "/system/priv-app/Shell/Shell.apk" } else { APK };
    for field in ["sourceDir", "publicSourceDir"] {
        java::set_text(env, out, field, Some(file))?;
    }
    if is_shell {
        java::set_text(env, out, "nonLocalizedLabel", Some("Shell"))?;
    }
    java::set_text(
        env,
        out,
        "dataDir",
        Some(if is_shell { "/data/user_de/0/com.android.shell" } else { "/data/system" }),
    )?;
    env.set_field(out, "uid", uid)?;
    // `FLAG_SYSTEM`, `FLAG_HAS_CODE`, `FLAG_PERSISTENT`, `FLAG_INSTALLED`.
    env.set_field(out, "flags", 1 | 1 << 2 | i32::from(!is_shell) << 3 | 1 << 23)?;
    env.set_field(out, "targetSdkVersion", session(env).device.api as i32)?;
    Ok(out)
}

/// `PackageInfo` of a package of the device, or null for another name.
pub(super) fn package(env: &Env, name: &str, flags: i64) -> Result<Ref, Thrown> {
    if uid(name).is_none() {
        return Ok(Ref::NULL);
    }
    let Some(platform) = platform(env) else { return Ok(Ref::NULL) };
    let m = &platform.manifest;
    let out = env.new_object("android/content/pm/PackageInfo", "()V", ())?;
    java::set_text(env, out, "packageName", Some(name))?;
    java::set_text(env, out, "versionName", m.version_name.as_deref())?;
    env.set_field(out, "versionCode", m.version_code as i32)?;
    env.set_field(out, "applicationInfo", application(env, name)?)?;
    for field in ["firstInstallTime", "lastUpdateTime"] {
        env.set_field(out, field, INSTALLED_AT)?;
    }
    if flags & get::PERMISSIONS != 0 && name == SHELL {
        // The command line asks for nearly all that the platform defines, and has it.
        let names: Vec<&str> = m.defined_permissions.iter().map(|p| p.name.as_str()).collect();
        env.set_field(out, "requestedPermissions", env.new_string_array(&names)?)?;
        // `REQUESTED_PERMISSION_REQUIRED` and `REQUESTED_PERMISSION_GRANTED`.
        env.set_field(out, "requestedPermissionsFlags", env.new_array_from(&vec![1 | 2; names.len()])?)?;
    } else if flags & get::PERMISSIONS != 0 {
        let list = java::array(env, "android/content/pm/PermissionInfo", &m.defined_permissions, |p| {
            info::permission(env, PACKAGE, p, flags)
        })?;
        env.set_field(out, "permissions", list)?;
    }
    if let Some(signature) = &platform.signature {
        info::signing(env, signature, out, flags)?;
    }
    Ok(out)
}
