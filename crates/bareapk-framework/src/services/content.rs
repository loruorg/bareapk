//! `IContentService`: who hears about changes of content.

use std::sync::Arc;

use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::Context;
use crate::java;

/// `ContentResolver.NOTIFY_SKIP_NOTIFY_FOR_DESCENDANTS`.
const SKIP_DESCENDANTS: i32 = 1 << 1;

#[derive(Clone)]
struct Observer {
    /// `IContentObserver`.
    object: Arc<Global>,
    authority: Option<String>,
    path: Vec<String>,
    descendants: bool,
}

type Observers = Mutex<Vec<Observer>>;

/// Authority and parts of the path of a `Uri`.
fn parts(env: &Env, uri: Ref) -> Result<(Option<String>, Vec<String>), Thrown> {
    let authority = env.call(uri, "getAuthority", "()Ljava/lang/String;", ())?;
    let mut path = Vec::new();
    java::for_each(env, env.call(uri, "getPathSegments", "()Ljava/util/List;", ())?, |part| {
        path.push(env.string(part)?);
        Ok(())
    })?;
    Ok((java::string(env, authority)?, path))
}

impl Observer {
    fn hears(&self, authority: &Option<String>, path: &[String], flags: i32) -> bool {
        self.authority == *authority && covers(&self.path, self.descendants, path, flags)
    }
}

/// If somebody who watches `own` hears of a change of `changed`. A change of a list reaches those that watch one of its
/// items. With `descendants` it is also the other way round.
fn covers(own: &[String], descendants: bool, changed: &[String], flags: i32) -> bool {
    let above = own.starts_with(changed) && (own.len() == changed.len() || flags & SKIP_DESCENDANTS == 0);
    above || (descendants && changed.starts_with(own))
}

fn register(all: &Observers, env: &Env, uri: Ref, descendants: bool, object: Ref) -> Result<(), Thrown> {
    let (authority, path) = parts(env, uri)?;
    let object = Arc::new(env.global(object));
    all.lock().push(Observer { object, authority, path, descendants });
    Ok(())
}

fn notify(
    all: &Observers,
    env: &Env,
    uris: Ref,
    sender: Ref,
    sender_wants: bool,
    flags: i32,
) -> Result<(), Thrown> {
    for uri in env.elements::<Ref>(uris)?.iter() {
        let (authority, path) = parts(env, uri)?;
        let hearing: Vec<Observer> =
            all.lock().iter().filter(|o| o.hears(&authority, &path, flags)).cloned().collect();
        for observer in hearing {
            let object = observer.object.get(env);
            let own = object == sender;
            if own && !sender_wants {
                continue;
            }
            let one = env.new_object_array(env.find_class("android/net/Uri")?, 1)?;
            env.elements::<Ref>(one)?.set(0, uri);
            env.call::<()>(object, "onChangeEtc", "(Z[Landroid/net/Uri;II)V", (own, one, flags, 0))?;
        }
    }
    Ok(())
}

/// Tells the observers of the app that content of the system has changed.
pub(crate) fn changed(env: &Env, uri: Ref) -> Result<(), Thrown> {
    let app: Ref = env.call_static(
        "android/app/ActivityThread",
        "currentApplication",
        "()Landroid/app/Application;",
        (),
    )?;
    if app.is_null() {
        return Ok(());
    }
    let resolver: Ref = env.call(app, "getContentResolver", "()Landroid/content/ContentResolver;", ())?;
    let types = "(Landroid/net/Uri;Landroid/database/ContentObserver;)V";
    env.call(resolver, "notifyChange", types, (uri, Ref::NULL))
}

/// Accounts are not synchronized, so everything about that has its empty answer.
pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type O = Observers;
    context
        .service(O::default())
        .method("registerContentObserver", register)
        .method("unregisterContentObserver", |all: &O, env: &Env, object: Ref| {
            all.lock().retain(|o| o.object.get(env) != object);
        })
        .method("notifyChange", notify)
        .method("getMasterSyncAutomatically", |_: &O, _: &Env| false)
        .method("getSyncAutomatically", |_: &O, _: &Env| false)
        .method("getIsSyncable", |_: &O, _: &Env| 0)
        .method("isSyncActive", |_: &O, _: &Env| false)
        .method("isSyncPending", |_: &O, _: &Env| false)
        .method("requestSync", |_: &O, _: &Env| {})
        .method("setSyncAutomaticallyAsUser", |_: &O, _: &Env| {})
        .method("setMasterSyncAutomatically", |_: &O, _: &Env| {})
        .method("setIsSyncable", |_: &O, _: &Env| {})
        .method("addPeriodicSync", |_: &O, _: &Env| {})
        .method("removePeriodicSync", |_: &O, _: &Env| {})
        .method("getPeriodicSyncs", |_: &O, env: &Env| env.new_object("java/util/ArrayList", "()V", ()))
        .method("cancelSync", |_: &O, _: &Env| {})
        .method("addStatusChangeListener", |_: &O, _: &Env| {})
        .method("removeStatusChangeListener", |_: &O, _: &Env| {})
        .build(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_decide_who_hears() {
        let path =
            |text: &str| text.split('/').filter(|p| !p.is_empty()).map(String::from).collect::<Vec<_>>();
        let hears =
            |own: &str, descendants: bool, changed: &str| covers(&path(own), descendants, &path(changed), 0);
        assert!(hears("notes", false, "notes"));
        assert!(hears("notes/5", false, "notes"));
        assert!(!hears("notes", false, "notes/5"));
        assert!(hears("notes", true, "notes/5"));
        assert!(!hears("notes", true, "books/5"));
    }
}
