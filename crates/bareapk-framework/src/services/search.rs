//! `ISearchManager`: how an activity is searched, from the meta-data of the manifest.

use std::sync::Arc;

use bareapk_vm::{Env, Ref, Thrown};

use super::package::{component_name, info};
use super::{Context, bound};
use crate::session::Session;

/// Meta-data with the name of the activity that searches for others.
const DEFAULT: &str = "android.app.default_searchable";

/// `SearchableInfo` of an activity that searches itself, or null.
fn described(env: &Env, session: &Session, class: &str) -> Result<Ref, Thrown> {
    let Some(activity) = session.app.manifest.activities.iter().find(|a| a.name == class) else {
        return Ok(Ref::NULL);
    };
    let info = info::component(env, session, activity, info::get::META_DATA)?;
    let types = "(Landroid/content/Context;Landroid/content/pm/ActivityInfo;I)Landroid/app/SearchableInfo;";
    let context = bound::application(env)?;
    env.call_static("android/app/SearchableInfo", "getActivityMetaData", types, (context, info, 0))
}

/// The class of the activity that searches for another one: the activity says it, or the application for all.
fn default_for(session: &Session, class: &str) -> Option<String> {
    let manifest = &session.app.manifest;
    let own = manifest.activities.iter().find(|a| a.name == class).map(|a| &a.meta_data);
    let named =
        own.into_iter().chain([&manifest.application.meta_data]).flatten().find(|m| m.name == DEFAULT)?;
    // `*` was the search of the whole phone.
    named.text.as_deref().filter(|name| *name != "*").map(|name| session.app.full_name(name))
}

fn searchable(session: &Arc<Session>, env: &Env, activity: Ref) -> Result<Ref, Thrown> {
    let Some((package, class)) = component_name(env, activity)? else { return Ok(Ref::NULL) };
    if package != session.app.package() {
        return Ok(Ref::NULL);
    }
    let own = described(env, session, &class)?;
    match default_for(session, &class) {
        Some(other) if own.is_null() => described(env, session, &other),
        _ => Ok(own),
    }
}

/// The activities of the app that a search of the whole phone would ask. No part of this device does that.
fn none(_: &Arc<Session>, env: &Env) -> Result<Ref, Thrown> {
    env.new_object("java/util/ArrayList", "()V", ())
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    context
        .service(context.session.clone())
        .method("getSearchableInfo", searchable)
        .method("getSearchablesInGlobalSearch", none)
        .method("getGlobalSearchActivities", none)
        .build(env)
}
