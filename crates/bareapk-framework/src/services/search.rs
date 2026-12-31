//! `ISearchManager`: which activities of the app can search. No other app of the device searches.

use std::sync::Arc;

use bareapk_apk::manifest::{Component, ComponentKind, MetaData};
use bareapk_vm::{Env, Ref, Thrown};

use super::package::{component_name, info};
use super::{Context, bound};
use crate::session::Session;

/// Names the activity that searches for another one, or for the whole app.
const DEFAULT: &str = "android.app.default_searchable";

fn default_in(meta: &[MetaData]) -> Option<&str> {
    meta.iter().find(|m| m.name == DEFAULT)?.text.as_deref()
}

fn describe(env: &Env, session: &Session, activity: &Component) -> Result<Ref, Thrown> {
    let info = info::component(env, &session.app, activity, info::get::META_DATA)?;
    let types = "(Landroid/content/Context;Landroid/content/pm/ActivityInfo;I)Landroid/app/SearchableInfo;";
    let args = (bound::application(env)?, info, 0);
    env.call_static("android/app/SearchableInfo", "getActivityMetaData", types, args)
}

/// `SearchableInfo` of an activity, or null if it neither searches nor names one that does.
fn searchable(session: &Arc<Session>, env: &Env, name: Ref) -> Result<Ref, Thrown> {
    let Some((package, class)) = component_name(env, name)? else { return Ok(Ref::NULL) };
    let app = &session.app;
    let own = app.component(ComponentKind::Activity, &class).filter(|_| package == app.package());
    let Some(own) = own else { return Ok(Ref::NULL) };
    let found = describe(env, session, own)?;
    if !found.is_null() {
        return Ok(found);
    }
    let named = default_in(&own.meta_data).or_else(|| default_in(&app.manifest.application.meta_data));
    // `*` stands for a search in all apps, which this device does not have.
    let Some(named) = named.filter(|n| *n != "*") else { return Ok(Ref::NULL) };
    let full = if named.starts_with('.') { format!("{package}{named}") } else { named.to_owned() };
    match app.component(ComponentKind::Activity, &full) {
        Some(other) => describe(env, session, other),
        None => Ok(Ref::NULL),
    }
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    context
        .service(context.session.clone())
        .method("getSearchableInfo", searchable)
        .method("getSearchablesInGlobalSearch", |_: &Arc<Session>, env: &Env| {
            env.new_object("java/util/ArrayList", "()V", ())
        })
        .method("getGlobalSearchActivities", |_: &Arc<Session>, env: &Env| {
            env.new_object("java/util/ArrayList", "()V", ())
        })
        .method("getGlobalSearchActivity", |_: &Arc<Session>, _: &Env| Ref::NULL)
        .method("getWebSearchActivity", |_: &Arc<Session>, _: &Env| Ref::NULL)
        .build(env)
}
