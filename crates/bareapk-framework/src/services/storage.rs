//! `IStorageManager`: the shared folder of the device, as its one volume.

use bareapk_os::abi::AT_FDCWD;
use bareapk_vm::{Env, Ref, Thrown};

use super::Context;
use crate::java;
use crate::natives::os::proxy_files;

/// Where the shared folder is mounted.
const SHARED: &str = "/storage/emulated/0";

fn file(env: &Env, path: &str) -> Result<Ref, Thrown> {
    env.new_object("java/io/File", "(Ljava/lang/String;)V", (env.new_string(path)?,))
}

fn volumes(_: &(), env: &Env) -> Result<Ref, Thrown> {
    java::array(env, "android/os/storage/StorageVolume", [()], |()| {
        let owner: Ref = env.static_field("android/os/UserHandle", "SYSTEM")?;
        let uuid: Ref = env.static_field("android/os/storage/StorageManager", "UUID_DEFAULT")?;
        let text = "(Ljava/lang/String;Ljava/io/File;Ljava/io/File;Ljava/lang/String;ZZZZZJLandroid/os/UserHandle;\
                    Ljava/util/UUID;Ljava/lang/String;Ljava/lang/String;)V";
        let arguments = (
            env.new_string("emulated;0")?,
            file(env, SHARED)?,
            file(env, SHARED)?,
            env.new_string("Internal shared storage")?,
            // It is the main volume, stays in the device and is a folder of the internal one.
            true,
            false,
            true,
            false,
            false,
            0i64,
            owner,
            uuid,
            Ref::NULL,
            env.new_string("mounted")?,
        );
        env.new_object("android/os/storage/StorageVolume", text, arguments)
    })
}

/// `VolumeInfo` of the internal storage and of the shared folder in it. Neither has a number of its own, so both belong to
/// `StorageManager.UUID_DEFAULT`.
fn volume_infos(_: &(), env: &Env) -> Result<Ref, Thrown> {
    /// `TYPE_PRIVATE`, `TYPE_EMULATED`, `STATE_MOUNTED`, and `MOUNT_FLAG_PRIMARY` with `MOUNT_FLAG_VISIBLE_FOR_WRITE`.
    const PRIVATE: i32 = 1;
    const EMULATED: i32 = 2;
    const MOUNTED: i32 = 2;
    const SHOWN: i32 = 1 | 1 << 2;
    const CLASS: &str = "android/os/storage/VolumeInfo";
    let all = [("private", PRIVATE, 0, "/data"), ("emulated;0", EMULATED, SHOWN, "/storage/emulated")];
    java::array(env, CLASS, all, |(id, kind, flags, path)| {
        let types = "(Ljava/lang/String;ILandroid/os/storage/DiskInfo;Ljava/lang/String;)V";
        let out = env.new_object(CLASS, types, (env.new_string(id)?, kind, Ref::NULL, Ref::NULL))?;
        env.set_field(out, "state", MOUNTED)?;
        env.set_field(out, "mountFlags", flags)?;
        java::set_text(env, out, "path", Some(path))?;
        java::set_text(env, out, "internalPath", Some(path))?;
        Ok(out)
    })
}

/// How much an app can still write.
fn free_bytes(env: &Env) -> i64 {
    // A host that does not tell it has no limit that the app would hear of.
    let Ok(facts) = env.vm().os().statfs("/data") else { return i64::MAX };
    facts.bavail.saturating_mul(facts.bsize).min(i64::MAX as u64) as i64
}

/// Makes the folders that an app may have on the shared volume.
fn make_folders(_: &(), env: &Env, _package: Ref, path: String) -> Result<(), Thrown> {
    env.disk(|os| {
        let mut end = 0;
        while let Some(next) = path[end..].find('/') {
            end += next + 1;
            let part = &path[..end - 1];
            if part.len() > SHARED.len() {
                // A folder that exists is fine. For any other error the app finds no folder, as on a phone.
                let _ = os.mkdirat(AT_FDCWD, part.as_bytes(), 0o770);
            }
        }
        let _ = os.mkdirat(AT_FDCWD, path.trim_end_matches('/').as_bytes(), 0o770);
    });
    Ok(())
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    context
        .service(())
        .method("getVolumeList", volumes)
        .method("getVolumes", volume_infos)
        .method("getAllocatableBytes", |_: &(), env: &Env| free_bytes(env))
        .method("mkdirs", make_folders)
        .method("mountProxyFileDescriptorBridge", |_: &(), env: &Env| proxy_files::mount(env))
        .method("openProxyFileDescriptor", |_: &(), env: &Env, mount: i32, file: i32, mode: i32| {
            proxy_files::open(env, mount, file, mode)
        })
        .method("fixupAppDir", |_: &(), _: &Env| {})
        .method("registerListener", |_: &(), _: &Env| {})
        .method("unregisterListener", |_: &(), _: &Env| {})
        .method("getPrimaryStorageUuid", |_: &(), _: &Env| Ref::NULL)
        .method("isUserKeyUnlocked", |_: &(), _: &Env| true)
        .method("getCacheQuotaBytes", |_: &(), _: &Env| super::storage_stats::CACHE_QUOTA)
        .method("getCacheSizeBytes", |_: &(), _: &Env| 0i64)
        .method("allocateBytes", |_: &(), _: &Env| {})
        .method("supportsCheckpoint", |_: &(), _: &Env| false)
        // `StorageManager.MOUNT_MODE_EXTERNAL_DEFAULT`.
        .method("getExternalStorageMountMode", |_: &(), _: &Env| 1)
        .build(env)
}
