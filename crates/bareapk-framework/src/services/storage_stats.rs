//! `IStorageStatsManager`: how much room the app and the device have.

use std::sync::Arc;

use bareapk_os::Os;
use bareapk_vm::{Env, Ref, Thrown};

use super::Context;
use super::package::info;
use crate::files;
use crate::java;
use crate::session::Session;

/// The bytes that every app may keep in its cache.
pub(super) const CACHE_QUOTA: i64 = 64 << 20;
/// Folders inside of each other. Deeper ones come only from links that go round.
const DEEPEST: usize = 64;

/// Bytes of all files in a folder. What cannot be read counts as nothing.
fn size_of(os: &Os, path: &str, depth: usize) -> i64 {
    let Ok(state) = os.lstat(path) else { return 0 };
    if !state.is_dir() || depth == DEEPEST {
        return state.size;
    }
    files::list(os, path).iter().map(|name| size_of(os, &format!("{path}/{name}"), depth + 1)).sum()
}

/// A number of the volume with the data of the app. `/data` itself is no folder of the computer.
fn room(session: &Session, env: &Env, method: &str) -> Result<i64, Thrown> {
    let path = env.new_string(&session.app.data_dir())?;
    env.call(env.new_object("java/io/File", "(Ljava/lang/String;)V", (path,))?, method, "()J", ())
}

/// `StorageStats` of the app, which is the only one of its user.
fn stats(session: &Arc<Session>, env: &Env) -> Result<Ref, Thrown> {
    let app = info::application(env, &session.app, 0)?;
    let os = env.vm().os();
    let place = |field: &str| java::text_field(env, app, field).map(Option::unwrap_or_default);
    let (code, data) = (place("sourceDir")?, place("dataDir")?);
    let shared = format!("/storage/emulated/0/Android/data/{}", session.app.package());
    let caches: i64 = ["cache", "code_cache"].iter().map(|c| size_of(os, &format!("{data}/{c}"), 0)).sum();
    let outside = size_of(os, &format!("{shared}/cache"), 0);
    let code = code.rsplit_once('/').map_or(0, |(folder, _)| size_of(os, folder, 0));
    let out = env.new_object("android/app/usage/StorageStats", "()V", ())?;
    env.set_field(out, "codeBytes", code)?;
    // The caches are a part of the data, as on a phone.
    env.set_field(out, "dataBytes", size_of(os, &data, 0) + size_of(os, &shared, 0))?;
    env.set_field(out, "cacheBytes", caches + outside)?;
    java::set_known(env, out, "externalCacheBytes", outside)?;
    Ok(out)
}

/// `ExternalStorageStats` of the shared storage.
fn shared(_: &Arc<Session>, env: &Env) -> Result<Ref, Thrown> {
    const ROOT: &str = "/storage/emulated/0";
    let os = env.vm().os();
    let of = |folders: &[&str]| -> i64 {
        folders.iter().map(|folder| size_of(os, &format!("{ROOT}/{folder}"), 0)).sum()
    };
    let out = env.new_object("android/app/usage/ExternalStorageStats", "()V", ())?;
    for (field, bytes) in [
        ("totalBytes", size_of(os, ROOT, 0)),
        ("audioBytes", of(&["Music", "Podcasts", "Audiobooks", "Recordings", "Ringtones", "Alarms"])),
        ("videoBytes", of(&["Movies"])),
        ("imageBytes", of(&["Pictures", "DCIM"])),
        ("appBytes", of(&["Android/data", "Android/media"])),
        ("obbBytes", of(&["Android/obb"])),
    ] {
        java::set_known(env, out, field, bytes)?;
    }
    Ok(out)
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type S = Arc<Session>;
    context
        .service(context.session.clone())
        .method("getTotalBytes", |s: &S, env: &Env| room(s, env, "getTotalSpace"))
        .method("getFreeBytes", |s: &S, env: &Env| room(s, env, "getUsableSpace"))
        .method("getCacheBytes", |_: &S, _: &Env| 0i64)
        .method("getCacheQuotaBytes", |_: &S, _: &Env| CACHE_QUOTA)
        .method("isQuotaSupported", |_: &S, _: &Env| true)
        .method("isReservedSupported", |_: &S, _: &Env| false)
        .method("queryStatsForPackage", stats)
        .method("queryStatsForUid", stats)
        .method("queryStatsForUser", stats)
        .method("queryExternalStatsForUser", shared)
        .build(env)
}
