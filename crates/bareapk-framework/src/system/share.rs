//! What a person can do with content that an app hands on: open it with a part of the same app, copy it, keep it in the
//! shared storage, or open it on the computer.

use std::sync::Arc;

use bareapk_vm::{Env, Global, Ref, Thrown};

use super::ui::{self, Answer, Dialog};
use crate::java;
use crate::services::activity::open_url;
use crate::services::package::component_name;
use crate::services::provider::create_document;

/// This screen.
const CLASS: &str = "com.bareapk.system.Share";
const DOWNLOADS: &str = "/storage/emulated/0/Download";

enum Target {
    /// An intent that names its activity.
    Activity(Global),
    Copy(String),
    /// Files behind addresses.
    Keep(Vec<String>),
    Host(String),
}

/// If the host has a program for an address.
fn is_for_host(address: &str) -> bool {
    ["http:", "https:", "mailto:"].iter().any(|scheme| address.starts_with(scheme))
}

/// The first web address in a text.
fn link_in(text: &str) -> Option<&str> {
    text.split_whitespace().find(|word| word.starts_with("https://") || word.starts_with("http://"))
}

/// The files that an intent carries.
fn streams(env: &Env, intent: Ref) -> Result<Vec<String>, Thrown> {
    let name = "android.intent.extra.STREAM";
    let mut out = Vec::new();
    if java::text_field(env, intent, "mAction")?.is_some_and(|a| a.ends_with("SEND_MULTIPLE")) {
        let types = "(Ljava/lang/String;)Ljava/util/ArrayList;";
        let list = env.call(intent, "getParcelableArrayListExtra", types, (env.new_string(name)?,))?;
        java::for_each(env, list, |one| {
            out.extend(java::string(env, one)?);
            Ok(())
        })?;
    } else {
        out.extend(java::string(env, ui::object_extra(env, intent, name)?)?);
        let data = java::string(env, env.field(intent, "mData")?)?;
        out.extend(data.filter(|d| d.starts_with("content:") || d.starts_with("file:")));
    }
    Ok(out)
}

/// An array of parcelables among the extras of an intent.
fn objects_extra(env: &Env, intent: Ref, name: &str) -> Result<Vec<Ref>, Thrown> {
    let types = "(Ljava/lang/String;)[Landroid/os/Parcelable;";
    let array: Ref = env.call(intent, "getParcelableArrayExtra", types, (env.new_string(name)?,))?;
    if array.is_null() { Ok(Vec::new()) } else { Ok(env.elements::<Ref>(array)?.iter().collect()) }
}

/// The activities for an intent, each with its label and an intent that names it.
fn activities(env: &Env, activity: Ref, intent: Ref) -> Result<Vec<(String, Target)>, Thrown> {
    let mut out = Vec::new();
    let packages: Ref =
        env.call(activity, "getPackageManager", "()Landroid/content/pm/PackageManager;", ())?;
    let types = "(Landroid/content/Intent;I)Ljava/util/List;";
    // `MATCH_DEFAULT_ONLY`.
    let found = env.call(packages, "queryIntentActivities", types, (intent, 0x1_0000))?;
    java::for_each(env, found, |one| {
        let info: Ref = env.field(one, "activityInfo")?;
        let class = java::text_field(env, info, "name")?.unwrap_or_default();
        if class == CLASS {
            return Ok(());
        }
        let types = "(Landroid/content/pm/PackageManager;)Ljava/lang/CharSequence;";
        let label = java::string(env, env.call(one, "loadLabel", types, (packages,))?)?;
        let package = java::text_field(env, info, "packageName")?.unwrap_or_default();
        let named = env.new_object("android/content/Intent", "(Landroid/content/Intent;)V", (intent,))?;
        let names = (env.new_string(&package)?, env.new_string(&class)?);
        let types = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
        env.call::<Ref>(named, "setClassName", types, names)?;
        out.push((label.unwrap_or(class), Target::Activity(env.global(named))));
        Ok(())
    })?;
    Ok(out)
}

/// Everything that can be done with an intent, with the texts for the list. `own` is the intent of this screen, which can
/// name more activities or leave some out.
fn targets(env: &Env, activity: Ref, own: Ref, intent: Ref) -> Result<Vec<(String, Target)>, Thrown> {
    let mut out = Vec::new();
    for more in objects_extra(env, own, "android.intent.extra.INITIAL_INTENTS")? {
        out.extend(activities(env, activity, more)?);
    }
    out.extend(activities(env, activity, intent)?);
    let mut hidden = Vec::new();
    for name in objects_extra(env, own, "android.intent.extra.EXCLUDE_COMPONENTS")? {
        hidden.extend(component_name(env, name)?.map(|(_, class)| class));
    }
    let mut seen = Vec::new();
    for (label, target) in std::mem::take(&mut out) {
        let Target::Activity(named) = &target else { continue };
        let component: Ref = env.field(named.get(env), "mComponent")?;
        let class = component_name(env, component)?.map(|(_, class)| class).unwrap_or_default();
        if !hidden.contains(&class) && !seen.contains(&class) {
            seen.push(class);
            out.push((label, target));
        }
    }
    let data = java::string(env, env.field(intent, "mData")?)?;
    if let Some(address) = data.filter(|d| is_for_host(d)) {
        out.push(("Open on this computer".into(), Target::Host(address)));
    }
    if let Some(text) = ui::text_extra(env, intent, "android.intent.extra.TEXT")? {
        if let Some(link) = link_in(&text) {
            out.push(("Open the link on this computer".into(), Target::Host(link.to_owned())));
        }
        out.push((ui::text(env, activity, "copy")?, Target::Copy(text)));
    }
    let files = streams(env, intent)?;
    if !files.is_empty() {
        out.push(("Save to Download".into(), Target::Keep(files)));
    }
    Ok(out)
}

/// The name that a provider gives a file, or the end of its address.
fn name_of(env: &Env, resolver: Ref, address: &str, uri: Ref) -> Result<String, Thrown> {
    let types = "(Landroid/net/Uri;[Ljava/lang/String;Ljava/lang/String;[Ljava/lang/String;Ljava/lang/String;)\
                 Landroid/database/Cursor;";
    let columns = env.new_string_array(&["_display_name"])?;
    let end = address.rsplit('/').next().unwrap_or("file").to_owned();
    if !address.starts_with("content:") {
        return Ok(end);
    }
    let asked = env.call(resolver, "query", types, (uri, columns, Ref::NULL, Ref::NULL, Ref::NULL));
    let cursor: Ref = match asked {
        Ok(cursor) => cursor,
        Err(thrown) => {
            // A provider without names is allowed.
            env.catch(thrown);
            return Ok(end);
        }
    };
    if cursor.is_null() {
        return Ok(end);
    }
    let mut name = None;
    if env.call::<bool>(cursor, "moveToFirst", "()Z", ())?
        && env.call::<i32>(cursor, "getColumnCount", "()I", ())? > 0
    {
        name = java::string(env, env.call(cursor, "getString", "(I)Ljava/lang/String;", (0,))?)?;
    }
    env.call::<()>(cursor, "close", "()V", ())?;
    Ok(name.unwrap_or(end))
}

/// Copies files into the folder `Download`. Gives the names that they have there.
fn keep(env: &Env, activity: Ref, files: &[String]) -> Result<Vec<String>, Thrown> {
    let resolver: Ref =
        env.call(activity, "getContentResolver", "()Landroid/content/ContentResolver;", ())?;
    // A folder that exists is fine.
    let _ = env.vm().os().mkdirat(bareapk_os::abi::AT_FDCWD, DOWNLOADS, 0o770);
    let mut names = Vec::new();
    for address in files {
        let text = env.new_string(address)?;
        let uri: Ref =
            env.call_static("android/net/Uri", "parse", "(Ljava/lang/String;)Landroid/net/Uri;", (text,))?;
        let path = create_document(env, DOWNLOADS, "", &name_of(env, resolver, address, uri)?)?;
        let input: Ref =
            env.call(resolver, "openInputStream", "(Landroid/net/Uri;)Ljava/io/InputStream;", (uri,))?;
        let output =
            env.new_object("java/io/FileOutputStream", "(Ljava/lang/String;)V", (env.new_string(&path)?,))?;
        let types = "(Ljava/io/InputStream;Ljava/io/OutputStream;)J";
        env.call_static::<i64>("android/os/FileUtils", "copy", types, (input, output))?;
        env.call::<()>(output, "close", "()V", ())?;
        env.call::<()>(input, "close", "()V", ())?;
        names.push(path.rsplit('/').next().unwrap_or_default().to_owned());
    }
    Ok(names)
}

fn toast(env: &Env, activity: Ref, text: &str) -> Result<(), Thrown> {
    let types = "(Landroid/content/Context;Ljava/lang/CharSequence;I)Landroid/widget/Toast;";
    let toast: Ref =
        env.call_static("android/widget/Toast", "makeText", types, (activity, env.new_string(text)?, 0))?;
    env.call(toast, "show", "()V", ())
}

fn run(env: &Env, activity: Ref, target: &Target) -> Result<(), Thrown> {
    match target {
        Target::Activity(intent) => {
            let intent = intent.get(env);
            // `FLAG_ACTIVITY_FORWARD_RESULT`: the result goes to the one who asked for this screen.
            env.call::<Ref>(intent, "addFlags", "(I)Landroid/content/Intent;", (0x0200_0000,))?;
            env.call(activity, "startActivity", "(Landroid/content/Intent;)V", (intent,))
        }
        Target::Copy(text) => {
            let types = "(Ljava/lang/String;)Ljava/lang/Object;";
            let clipboard: Ref =
                env.call(activity, "getSystemService", types, (env.new_string("clipboard")?,))?;
            let text = env.new_string(text)?;
            let types = "(Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Landroid/content/ClipData;";
            let data: Ref =
                env.call_static("android/content/ClipData", "newPlainText", types, (text, text))?;
            env.call(clipboard, "setPrimaryClip", "(Landroid/content/ClipData;)V", (data,))
        }
        Target::Keep(files) => match keep(env, activity, files) {
            Ok(names) => toast(env, activity, &format!("Saved to Download: {}", names.join(", "))),
            Err(thrown) => {
                let reason = java::string(env, env.catch(thrown))?.unwrap_or_default();
                toast(env, activity, &format!("The file cannot be saved: {reason}"))
            }
        },
        Target::Host(address) => {
            open_url(&crate::session::session(env), address.clone());
            Ok(())
        }
    }
}

/// The text of the platform above a list of activities for an action.
fn title_for(action: &str) -> &'static str {
    match action.rsplit('.').next().unwrap_or_default() {
        "VIEW" => "whichViewApplication",
        "EDIT" => "whichEditApplication",
        "SEND" | "SEND_MULTIPLE" => "whichSendApplication",
        "SENDTO" => "whichSendToApplication",
        "IMAGE_CAPTURE" => "whichImageCaptureApplication",
        "MAIN" => "whichHomeApplication",
        _ => "whichApplication",
    }
}

pub(super) fn open(env: &Env, activity: Ref) -> Result<(), Thrown> {
    let own = ui::intent(env, activity)?;
    let is_chooser = java::text_field(env, own, "mAction")?.is_some_and(|a| a.ends_with(".CHOOSER"));
    let inner = if is_chooser { ui::object_extra(env, own, "android.intent.extra.INTENT")? } else { own };
    if inner.is_null() {
        return ui::finish(env, activity, Ref::NULL);
    }
    let action = java::text_field(env, inner, "mAction")?.unwrap_or_default();
    let (labels, targets): (Vec<String>, Vec<Target>) =
        targets(env, activity, own, inner)?.into_iter().unzip();
    if let [only @ Target::Activity(_)] = &targets[..]
        && !action.contains(".SEND")
    {
        // There is nothing to choose.
        run(env, activity, only)?;
        return env.call(activity, "finish", "()V", ());
    }
    let title = ui::text_extra(env, own, "android.intent.extra.TITLE")?.filter(|_| is_chooser);
    let title = title.map_or_else(|| ui::text(env, activity, title_for(&action)), Ok)?;
    let screen = env.global(activity);
    let targets = Arc::new(targets);
    let nothing = targets.is_empty().then_some("This device has no app for it.");
    let ok = ui::text(env, activity, "ok")?;
    let dialog = Dialog {
        title: &title,
        message: nothing,
        items: &labels,
        yes: nothing.map(|_| ok.as_str()),
        no: None,
    };
    ui::dialog(env, activity, &dialog, move |env, answer| {
        let activity = screen.get(env);
        if let Answer::Item(at) = answer
            && let Some(target) = targets.get(at)
        {
            run(env, activity, target)?;
        }
        ui::finish(env, activity, Ref::NULL)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_links() {
        assert_eq!(link_in("see https://bareapk.com now"), Some("https://bareapk.com"));
        assert_eq!(link_in("nothing here"), None);
        assert!(is_for_host("mailto:a@b.c") && !is_for_host("content://a"));
    }
}
