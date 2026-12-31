//! `IUriGrantsManager`: the addresses that the app may use for good, because a person chose them. They stay in the profile.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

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

#[derive(Default)]
struct Slot(OnceLock<Arc<Grants>>);

fn grants(env: &Env) -> Arc<Grants> {
    let make = || {
        let file = crate::session::session(env).options.profile.join(FILE);
        let all = std::fs::read(&file).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default();
        Arc::new(Grants { file, all: Mutex::new(all) })
    };
    env.vm().extension::<Slot>().0.get_or_init(make).clone()
}

/// The addresses that the app may use since an earlier run.
pub(super) fn kept(env: &Env, fits: impl Fn(&str) -> bool) -> bool {
    grants(env).all.lock().iter().any(|grant| fits(&grant.uri))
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
    fn list(&self, env: &Env, incoming: bool) -> Result<Ref, Thrown> {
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
    type G = Arc<Grants>;
    context
        .service(grants(env))
        .method("takePersistableUriPermission", |g: &G, env: &Env, uri: Ref, mode: i32| {
            g.take(env, uri, mode)
        })
        .method("releasePersistableUriPermission", |g: &G, env: &Env, uri: Ref, mode: i32| {
            g.release(env, uri, mode)
        })
        .method("getUriPermissions", |g: &G, env: &Env, _package: Ref, incoming: bool| g.list(env, incoming))
        .method("getGrantedUriPermissions", |_: &G, env: &Env| java::empty_slice(env))
        .build(env)
}
