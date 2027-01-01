//! `IContentService`: who hears about changes of content, and the sync adapters.

use std::sync::Arc;

use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::Mutex;

use super::given::{Given, binder_of};
use super::sync::{self, Syncs};
use super::{Context, policy};
use crate::java;
use crate::session::Session;

/// `ContentResolver.NOTIFY_SYNC_TO_NETWORK` and `NOTIFY_SKIP_NOTIFY_FOR_DESCENDANTS`.
const TO_NETWORK: i32 = 1;
const SKIP_DESCENDANTS: i32 = 1 << 1;

#[derive(Clone)]
struct Observer {
    /// `IContentObserver`.
    object: Given,
    authority: Option<String>,
    path: Vec<String>,
    descendants: bool,
}

struct Content {
    session: Arc<Session>,
    observers: Mutex<Vec<Observer>>,
    syncs: Arc<Syncs>,
}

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

fn register(
    c: &Content,
    env: &Env,
    uri: Ref,
    descendants: bool,
    object: Ref,
    user: i32,
) -> Result<(), Thrown> {
    policy::check_user(env, &c.session, user)?;
    let (authority, path) = parts(env, uri)?;
    let object = Given::new(env, object);
    c.observers.lock().push(Observer { object, authority, path, descendants });
    Ok(())
}

fn notify(
    c: &Content,
    env: &Env,
    uris: Ref,
    sender: Ref,
    sender_wants: bool,
    flags: i32,
) -> Result<(), Thrown> {
    let uris = env.elements::<Ref>(uris)?;
    // Each observer hears once of all that it watches, with the numbers of these addresses.
    let mut calls: Vec<(Given, Vec<usize>)> = Vec::new();
    let mut changed = Vec::new();
    for (at, uri) in uris.iter().enumerate() {
        let (authority, path) = parts(env, uri)?;
        for observer in c.observers.lock().iter().filter(|o| o.hears(&authority, &path, flags)) {
            match calls.iter_mut().find(|(known, _)| known.is(env, &observer.object)) {
                Some((_, all)) => all.push(at),
                None => calls.push((observer.object.clone(), vec![at])),
            }
        }
        changed.extend(authority);
    }
    let sender = binder_of(env, sender);
    for (object, numbers) in calls {
        let own = object.has(env, sender);
        let object = object.get(env);
        if own && !sender_wants {
            continue;
        }
        let heard = env.new_object_array(env.find_class("android/net/Uri")?, numbers.len())?;
        for (at, number) in numbers.into_iter().enumerate() {
            env.elements::<Ref>(heard)?.set(at, uris.get(number));
        }
        env.call::<()>(object, "onChangeEtc", "(Z[Landroid/net/Uri;II)V", (own, heard, flags, 0))?;
    }
    if flags & TO_NETWORK != 0 {
        changed.into_iter().for_each(|authority| c.syncs.local_change(env, authority));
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

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type C = Content;
    let value = C {
        session: context.session.clone(),
        observers: Mutex::default(),
        syncs: Syncs::new(env, context.session)?,
    };
    context
        .service(value)
        .method("registerContentObserver", register)
        .method("unregisterContentObserver", |c: &C, env: &Env, object: Ref| {
            let binder = binder_of(env, object);
            c.observers.lock().retain(|o| !o.object.has(env, binder));
        })
        .method("notifyChange", notify)
        .method("onDbCorruption", |c: &C, _: &Env, tag: String, message: String, trace: String| {
            c.session.log_error(&tag, &format!("{message}\n{trace}"));
        })
        .method("sync", |c: &C, env: &Env, wanted: Ref| sync::sync(&c.syncs, env, wanted))
        .method("syncAsUser", |c: &C, env: &Env, wanted: Ref| sync::sync(&c.syncs, env, wanted))
        .method("requestSync", |c: &C, env: &Env, account: Ref, authority: Option<String>, extras: Ref| {
            sync::request(&c.syncs, env, account, authority, extras)
        })
        .method("cancelSync", |c: &C, env: &Env, account: Ref, authority: Option<String>| {
            sync::cancel(&c.syncs, env, account, authority)
        })
        .method("cancelSyncAsUser", |c: &C, env: &Env, account: Ref, authority: Option<String>| {
            sync::cancel(&c.syncs, env, account, authority)
        })
        .method("cancelRequest", |c: &C, env: &Env, wanted: Ref| {
            let authority = java::text_field(env, wanted, "mAuthority")?;
            sync::cancel(&c.syncs, env, env.field(wanted, "mAccountToSync")?, authority)
        })
        .method(
            "addPeriodicSync",
            |c: &C, env: &Env, account: Ref, authority: String, extras: Ref, seconds: i64| {
                sync::add_period(&c.syncs, env, account, authority, extras, seconds)
            },
        )
        .method("removePeriodicSync", |c: &C, env: &Env, account: Ref, authority: String, extras: Ref| {
            sync::remove_period(&c.syncs, env, account, authority, extras)
        })
        .method("getPeriodicSyncs", |c: &C, env: &Env, account: Ref, authority: String| {
            sync::periods(&c.syncs, env, account, authority)
        })
        .method("getIsSyncable", |c: &C, env: &Env, account: Ref, authority: String| {
            sync::syncable(&c.syncs, env, account, authority)
        })
        .method("getIsSyncableAsUser", |c: &C, env: &Env, account: Ref, authority: String| {
            sync::syncable(&c.syncs, env, account, authority)
        })
        .method("setIsSyncable", |c: &C, env: &Env, account: Ref, authority: String, value: i32| {
            sync::set_syncable(&c.syncs, env, account, authority, value)
        })
        .method("setIsSyncableAsUser", |c: &C, env: &Env, account: Ref, authority: String, value: i32| {
            sync::set_syncable(&c.syncs, env, account, authority, value)
        })
        .method("getSyncAutomatically", |c: &C, env: &Env, account: Ref, authority: String| {
            sync::automatic(&c.syncs, env, account, authority)
        })
        .method("getSyncAutomaticallyAsUser", |c: &C, env: &Env, account: Ref, authority: String| {
            sync::automatic(&c.syncs, env, account, authority)
        })
        .method("setSyncAutomatically", |c: &C, env: &Env, account: Ref, authority: String, on: bool| {
            sync::set_automatic(&c.syncs, env, account, authority, on)
        })
        .method(
            "setSyncAutomaticallyAsUser",
            |c: &C, env: &Env, account: Ref, authority: String, on: bool| {
                sync::set_automatic(&c.syncs, env, account, authority, on)
            },
        )
        .method("getMasterSyncAutomatically", |c: &C, _: &Env| sync::master(&c.syncs))
        .method("getMasterSyncAutomaticallyAsUser", |c: &C, _: &Env| sync::master(&c.syncs))
        .method("setMasterSyncAutomatically", |c: &C, env: &Env, on: bool| {
            sync::set_master(&c.syncs, env, on)
        })
        .method("setMasterSyncAutomaticallyAsUser", |c: &C, env: &Env, on: bool| {
            sync::set_master(&c.syncs, env, on)
        })
        .method("isSyncActive", |c: &C, env: &Env, account: Ref, authority: String| {
            sync::is_active(&c.syncs, env, account, authority)
        })
        .method("isSyncPending", |c: &C, env: &Env, account: Ref, authority: String| {
            sync::is_pending(&c.syncs, env, account, authority)
        })
        .method("isSyncPendingAsUser", |c: &C, env: &Env, account: Ref, authority: String| {
            sync::is_pending(&c.syncs, env, account, authority)
        })
        .method("getCurrentSyncs", |c: &C, env: &Env| sync::running(&c.syncs, env))
        .method("getCurrentSyncsAsUser", |c: &C, env: &Env| sync::running(&c.syncs, env))
        .method("getSyncStatus", |c: &C, env: &Env, account: Ref, authority: String| {
            sync::status(&c.syncs, env, account, authority)
        })
        .method("getSyncStatusAsUser", |c: &C, env: &Env, account: Ref, authority: String| {
            sync::status(&c.syncs, env, account, authority)
        })
        .method("getSyncAdapterTypes", |c: &C, env: &Env| sync::types(&c.syncs, env))
        .method("getSyncAdapterTypesAsUser", |c: &C, env: &Env| sync::types(&c.syncs, env))
        .method("addStatusChangeListener", |c: &C, env: &Env, mask: i32, observer: Ref| {
            sync::observe(&c.syncs, env, mask, observer)
        })
        .method("removeStatusChangeListener", |c: &C, env: &Env, observer: Ref| {
            sync::forget(&c.syncs, env, observer)
        })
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
