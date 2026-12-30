//! `ILocaleManager`: a language that the app has for itself, beside that of the device.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use bareapk_vm::{Env, Ref, Thrown};

use super::Context;
use crate::java;
use crate::session::Session;

const FILE: &str = "locales.txt";

/// The file with the languages that the app has chosen.
pub(crate) fn file(profile: &Path) -> PathBuf {
    profile.join(FILE)
}

fn list(env: &Env, tags: &str) -> Result<Ref, Thrown> {
    let types = "(Ljava/lang/String;)Landroid/os/LocaleList;";
    env.call_static("android/os/LocaleList", "forLanguageTags", types, (env.new_string(tags)?,))
}

fn set(session: &Arc<Session>, env: &Env, _package: Ref, _user: i32, locales: Ref) -> Result<(), Thrown> {
    let tags = if locales.is_null() {
        String::new()
    } else {
        java::string(env, env.call(locales, "toLanguageTags", "()Ljava/lang/String;", ())?)?
            .unwrap_or_default()
    };
    if tags == session.device.state().app_locales {
        return Ok(());
    }
    // A profile that cannot be written loses this only at its next start.
    let _ = std::fs::write(file(&session.options.profile), &tags);
    let Some(main) = crate::natives::os::looper::main(env.vm()) else { return Ok(()) };
    main.post(|env| super::activity::stack(env).change_device(env, move |state| state.app_locales = tags));
    Ok(())
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type S = Arc<Session>;
    context
        .service(context.session.clone())
        .method("setApplicationLocales", set)
        .method("getApplicationLocales", |s: &S, env: &Env| list(env, &s.device.state().app_locales))
        .method("getSystemLocales", |s: &S, env: &Env| list(env, &s.device.state().locale))
        .method("setOverrideLocaleConfig", |_: &S, _: &Env| {})
        .method("getOverrideLocaleConfig", |_: &S, _: &Env| Ref::NULL)
        .build(env)
}
