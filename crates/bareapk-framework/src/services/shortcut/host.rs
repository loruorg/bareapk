//! What the host shows of the shortcuts, and what a click on one does.

use bareapk_control::ShortcutInfo;
use bareapk_vm::{Env, Ref, Thrown};

use super::{Shortcut, read_texts, shortcuts};
use crate::java;
use crate::services::activity::tasks;
use crate::services::bound::context_of;
use crate::services::from_first;
use crate::session::session;

/// `Intent.FLAG_ACTIVITY_NEW_TASK` and `FLAG_ACTIVITY_CLEAR_TASK`.
const NEW_TASK: i32 = 0x1000_0000;
const CLEAR_TASK: i32 = 0x8000;

fn own(env: &Env) -> Result<Vec<Shortcut>, Thrown> {
    shortcuts(env).list(env, session(env).app.package())
}

fn find(env: &Env, id: &str) -> Result<Option<Shortcut>, Thrown> {
    Ok(own(env)?.into_iter().find(|s| s.id == id))
}

/// All shortcuts of the app in the order of a phone: those of the manifest first.
pub(crate) fn infos(env: &Env) -> Result<Vec<ShortcutInfo>, Thrown> {
    let package = session(env).app.package().to_owned();
    let mut out = Vec::new();
    for shortcut in own(env)? {
        let info = shortcut.info.get(env);
        read_texts(env, &package, info)?;
        let text =
            |getter: &str| java::string(env, env.call(info, getter, "()Ljava/lang/CharSequence;", ())?);
        out.push(ShortcutInfo {
            label: text("getShortLabel")?.unwrap_or_default(),
            long_label: text("getLongLabel")?,
            id: shortcut.id,
        });
    }
    Ok(out)
}

/// The `Drawable` of a shortcut. Null when it has none, or when there is no such shortcut.
pub(crate) fn icon(env: &Env, id: &str) -> Result<Ref, Thrown> {
    let icon = from_first(env, "android/graphics/drawable/Icon", |env| {
        find(env, id)?.map_or(Ok(Ref::NULL), |shortcut| shortcut.icon.object(env))
    })?;
    if icon.is_null() {
        return Ok(icon);
    }
    let context = context_of(env, session(env).app.package())?;
    let types = "(Landroid/content/Context;)Landroid/graphics/drawable/Drawable;";
    env.call(icon, "loadDrawable", types, (context,))
}

/// Does what a click on a shortcut does. False if there is no such shortcut.
pub(crate) fn open(env: &Env, id: &str) -> Result<bool, Thrown> {
    let Some(shortcut) = find(env, id)? else { return Ok(false) };
    let types = "()[Landroid/content/Intent;";
    let info = shortcut.info.get(env);
    let intents: Ref = env.call(info, "getIntents", types, ())?;
    if intents.is_null() {
        return Ok(false);
    }
    // One of the manifest begins the app anew. One that the app has made says itself what becomes of the open activities.
    let is_static: bool = env.call(info, "isDeclaredInManifest", "()Z", ())?;
    let flags = if is_static { NEW_TASK | CLEAR_TASK } else { NEW_TASK };
    if let Some(first) = env.elements::<Ref>(intents)?.iter().next() {
        env.call::<Ref>(first, "addFlags", "(I)Landroid/content/Intent;", (flags,))?;
    }
    tasks::open_all(env, intents, Ref::NULL).map(|_| true)
}
