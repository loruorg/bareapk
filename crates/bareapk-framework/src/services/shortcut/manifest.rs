//! Shortcuts that an app has in its manifest: an XML file that belongs to an activity with an icon on the home screen.

use std::sync::Arc;

use bareapk_apk::manifest::Component;
use bareapk_vm::{Env, Global, Ref, Thrown};

use super::order::Place;
use super::saved::Picture;
use super::{FLAG_HAS_ICON_RES, FLAG_IMMUTABLE, FLAG_MANIFEST, Shortcut, add_flags};
use crate::app::InstalledApp;
use crate::java;
use crate::services::bound::context_of;
use crate::services::package::info;
use crate::session::Session;

const META: &str = "android.app.shortcuts";
const SPACE: &str = "http://schemas.android.com/apk/res/android";
const PARSER: &str = "Landroid/content/res/XmlResourceParser;";
/// `XmlPullParser.END_DOCUMENT`, `START_TAG` and `END_TAG`.
const END: i32 = 1;
const OPEN: i32 = 2;
const CLOSE: i32 = 3;

/// A `<shortcut>` that is not closed yet.
struct Open {
    id: Option<String>,
    is_enabled: bool,
    /// Numbers of resources, or 0.
    icon: i32,
    short: i32,
    long: i32,
    /// An `ArrayList` of `Intent`, and an `ArraySet` of texts.
    intents: Global,
    categories: Global,
}

/// The shortcuts of all activities of a package. A file with a fault has no shortcuts, as on a phone.
pub(super) fn read(env: &Env, session: &Session, app: &InstalledApp) -> Result<Vec<Shortcut>, Thrown> {
    let mut out: Vec<Shortcut> = Vec::new();
    let own = app.manifest.activities.iter().filter(|a| a.is_launcher() && app.is_enabled(a));
    for activity in own.filter(|a| a.meta_data.iter().any(|m| m.name == META)) {
        match read_file(env, app, activity) {
            Ok(new) => out.extend(new),
            Err(thrown) => {
                let text = env.describe(env.catch(thrown));
                session.log_error("ShortcutService", &format!("the shortcuts of {}: {text}", activity.name));
            }
        }
    }
    Ok(out)
}

fn read_file(env: &Env, app: &InstalledApp, activity: &Component) -> Result<Vec<Shortcut>, Thrown> {
    let context = context_of(env, app.package())?;
    let packages: Ref =
        env.call(context, "getPackageManager", "()Landroid/content/pm/PackageManager;", ())?;
    let entry = info::component(env, app, activity, info::get::META_DATA)?;
    let types = format!("(Landroid/content/pm/PackageManager;Ljava/lang/String;){PARSER}");
    let parser: Ref = env.call(entry, "loadXmlMetaData", &types, (packages, env.new_string(META)?))?;
    if parser.is_null() {
        return Ok(Vec::new());
    }
    let resources: Ref = env.call(context, "getResources", "()Landroid/content/res/Resources;", ())?;
    let (mut out, mut open) = (Vec::new(), None::<Open>);
    loop {
        let event: i32 = env.call(parser, "next", "()I", ())?;
        if event == END {
            break;
        }
        if event != OPEN && event != CLOSE {
            continue;
        }
        let name = java::string(env, env.call(parser, "getName", "()Ljava/lang/String;", ())?)?;
        match (event, name.as_deref()) {
            (OPEN, Some("shortcut")) => open = Some(start(env, parser)?),
            (OPEN, Some("intent")) => {
                if let Some(open) = &open {
                    let types = "(Landroid/content/res/Resources;Lorg/xmlpull/v1/XmlPullParser;\
                                 Landroid/util/AttributeSet;)Landroid/content/Intent;";
                    let intent: Ref = env.call_static(
                        "android/content/Intent",
                        "parseIntent",
                        types,
                        (resources, parser, parser),
                    )?;
                    env.call::<bool>(open.intents.get(env), "add", "(Ljava/lang/Object;)Z", (intent,))?;
                }
            }
            (OPEN, Some("categories")) => {
                if let Some(open) = &open
                    && let Some(name) = attribute(env, parser, "name")?
                {
                    let name = env.new_string(&name)?;
                    env.call::<bool>(open.categories.get(env), "add", "(Ljava/lang/Object;)Z", (name,))?;
                }
            }
            (CLOSE, Some("shortcut")) => {
                if let Some(open) = open.take()
                    && let Some(new) = finish(env, context, app, activity, open, out.len() as i32)?
                {
                    out.push(new);
                }
            }
            _ => {}
        }
    }
    env.call::<()>(parser, "close", "()V", ())?;
    Ok(out)
}

fn attribute(env: &Env, parser: Ref, name: &str) -> Result<Option<String>, Thrown> {
    let types = "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;";
    let names = (env.new_string(SPACE)?, env.new_string(name)?);
    java::string(env, env.call(parser, "getAttributeValue", types, names)?)
}

fn start(env: &Env, parser: Ref) -> Result<Open, Thrown> {
    let resource = |name: &str| -> Result<i32, Thrown> {
        let names = (env.new_string(SPACE)?, env.new_string(name)?, 0);
        env.call(parser, "getAttributeResourceValue", "(Ljava/lang/String;Ljava/lang/String;I)I", names)
    };
    let names = (env.new_string(SPACE)?, env.new_string("enabled")?, true);
    let types = "(Ljava/lang/String;Ljava/lang/String;Z)Z";
    Ok(Open {
        id: attribute(env, parser, "shortcutId")?,
        is_enabled: env.call(parser, "getAttributeBooleanValue", types, names)?,
        icon: resource("icon")?,
        short: resource("shortcutShortLabel")?,
        long: resource("shortcutLongLabel")?,
        intents: env.global(env.new_object("java/util/ArrayList", "()V", ())?),
        categories: env.global(env.new_object("android/util/ArraySet", "()V", ())?),
    })
}

/// Makes the shortcut. One that is switched off, or that has no ID, name or intent, is not shown.
fn finish(
    env: &Env,
    context: Ref,
    app: &InstalledApp,
    activity: &Component,
    open: Open,
    rank: i32,
) -> Result<Option<Shortcut>, Thrown> {
    const BUILDER: &str = "android/content/pm/ShortcutInfo$Builder";
    let intents = open.intents.get(env);
    let count: i32 = env.call(intents, "size", "()I", ())?;
    let Some(id) = open.id.filter(|_| open.is_enabled && open.short != 0 && count > 0) else {
        return Ok(None);
    };
    let types = "(Landroid/content/Context;Ljava/lang/String;)V";
    let builder = env.new_object(BUILDER, types, (context, env.new_string(&id)?))?;
    let empty = env.new_object_array(env.find_class("android/content/Intent")?, count as usize)?;
    let types = "([Ljava/lang/Object;)[Ljava/lang/Object;";
    let intents: Ref = env.call(intents, "toArray", types, (empty,))?;
    let types = "(Ljava/lang/String;Ljava/lang/String;)V";
    let names = (env.new_string(app.package())?, env.new_string(&activity.name)?);
    let name = env.new_object("android/content/ComponentName", types, names)?;
    let result = "Landroid/content/pm/ShortcutInfo$Builder;";
    env.call::<Ref>(builder, "setIntents", &format!("([Landroid/content/Intent;){result}"), (intents,))?;
    env.call::<Ref>(builder, "setActivity", &format!("(Landroid/content/ComponentName;){result}"), (name,))?;
    let categories = open.categories.get(env);
    env.call::<Ref>(builder, "setCategories", &format!("(Ljava/util/Set;){result}"), (categories,))?;
    let number = format!("(I){result}");
    env.call::<Ref>(builder, "setShortLabelResId", &number, (open.short,))?;
    if open.long != 0 {
        env.call::<Ref>(builder, "setLongLabelResId", &number, (open.long,))?;
    }
    env.call::<Ref>(builder, "setRank", &number, (rank,))?;
    let info: Ref = env.call(builder, "build", "()Landroid/content/pm/ShortcutInfo;", ())?;
    add_flags(env, info, FLAG_MANIFEST | FLAG_IMMUTABLE)?;
    let mut icon = Picture::None;
    if open.icon != 0 {
        env.call::<()>(info, "setIconResourceId", "(I)V", (open.icon,))?;
        add_flags(env, info, FLAG_HAS_ICON_RES)?;
        let types = "(Ljava/lang/String;I)Landroid/graphics/drawable/Icon;";
        let package = env.new_string(app.package())?;
        let made: Ref = env.call_static(
            "android/graphics/drawable/Icon",
            "createWithResource",
            types,
            (package, open.icon),
        )?;
        icon = Picture::Object(Arc::new(env.global(made)));
    }
    Ok(Some(Shortcut {
        id,
        activity: activity.name.clone(),
        is_fixed: true,
        place: Place::kept(rank),
        info: Arc::new(env.global(info)),
        icon,
    }))
}
