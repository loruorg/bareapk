//! `IUriGrantsManager`: the addresses that the app may use for good, because a person chose them. They stay in the profile.

use std::path::PathBuf;

use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use super::Context;
use crate::java;

const FILE: &str = "grants.json";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Grant {
    uri: String,
    /// `Intent.FLAG_GRANT_READ_URI_PERMISSION` and `FLAG_GRANT_WRITE_URI_PERMISSION`.
    mode: i32,
    /// Milliseconds since 1970.
    since: i64,
}

struct Grants {
    file: PathBuf,
    all: Mutex<Vec<Grant>>,
}

impl Grants {
    fn change(&self, change: impl FnOnce(&mut Vec<Grant>)) {
        let mut all = self.all.lock();
        change(&mut all);
        // A profile that cannot be written loses this only at its next start.
        if let Ok(text) = serde_json::to_vec(&*all) {
            let _ = std::fs::write(&self.file, text);
        }
    }

    fn take(&self, env: &Env, uri: Ref, mode: i32) -> Result<(), Thrown> {
        let uri = java::string(env, uri)?.unwrap_or_default();
        let since = std::time::UNIX_EPOCH.elapsed().map_or(0, |t| t.as_millis() as i64);
        self.change(|all| match all.iter_mut().find(|g| g.uri == uri) {
            Some(known) => known.mode |= mode & 3,
            None => all.push(Grant { uri, mode: mode & 3, since }),
        });
        Ok(())
    }

    fn release(&self, env: &Env, uri: Ref, mode: i32) -> Result<(), Thrown> {
        let uri = java::string(env, uri)?.unwrap_or_default();
        self.change(|all| {
            all.iter_mut().filter(|g| g.uri == uri).for_each(|g| g.mode &= !mode);
            all.retain(|g| g.mode != 0);
        });
        Ok(())
    }

    /// `UriPermission`s of what the app holds. It has given none to others.
    fn list(&self, env: &Env, _package: Ref, incoming: bool) -> Result<Ref, Thrown> {
        let all = if incoming { self.all.lock().clone() } else { Vec::new() };
        let list = java::list(env, all, |g| {
            let uri: Ref = env.call_static(
                "android/net/Uri",
                "parse",
                "(Ljava/lang/String;)Landroid/net/Uri;",
                (env.new_string(&g.uri)?,),
            )?;
            env.new_object("android/content/UriPermission", "(Landroid/net/Uri;IJ)V", (uri, g.mode, g.since))
        })?;
        java::slice(env, list)
    }
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let file = context.session.options.profile.join(FILE);
    let all = std::fs::read(&file).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default();
    context
        .service(Grants { file, all: Mutex::new(all) })
        .method("takePersistableUriPermission", Grants::take)
        .method("releasePersistableUriPermission", Grants::release)
        .method("getUriPermissions", Grants::list)
        .method("getGrantedUriPermissions", |_: &Grants, env: &Env| java::empty_slice(env))
        .build(env)
}
