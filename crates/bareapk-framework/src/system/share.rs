//! What a person can do with content that an app hands on: open it with a part of the same app, copy it, keep it in the
//! shared storage, or open it on the computer.

use std::sync::Arc;

use bareapk_vm::{Env, Ref, Thrown};

use super::ui::{self, Answer, Dialog};
use crate::java;
use crate::services::activity::open_url;
use crate::services::provider::create_document;

const DOWNLOADS: &str = "/storage/emulated/0/Download";

enum Target {
    /// An activity of the app: package and class.
    Activity(String, String),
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

/// Everything that can be done with an intent, with the texts for the list.
fn targets(env: &Env, activity: Ref, intent: Ref) -> Result<Vec<(String, Target)>, Thrown> {
    let mut out = Vec::new();
    let packages: Ref =
        env.call(activity, "getPackageManager", "()Landroid/content/pm/PackageManager;", ())?;
    let types = "(Landroid/content/Intent;I)Ljava/util/List;";
    // `MATCH_DEFAULT_ONLY`.
    let found = env.call(packages, "queryIntentActivities", types, (intent, 0x1_0000))?;
    java::for_each(env, found, |one| {
        let info: Ref = env.field(one, "activityInfo")?;
        let package = java::text_field(env, info, "packageName")?.unwrap_or_default();
        if package != super::PACKAGE {
            let types = "(Landroid/content/pm/PackageManager;)Ljava/lang/CharSequence;";
            let label = java::string(env, env.call(one, "loadLabel", types, (packages,))?)?;
            let class = java::text_field(env, info, "name")?.unwrap_or_default();
            out.push((label.unwrap_or_else(|| class.clone()), Target::Activity(package, class)));
        }
        Ok(())
    })?;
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

fn run(env: &Env, activity: Ref, intent: Ref, target: &Target) -> Result<(), Thrown> {
    match target {
        Target::Activity(package, class) => {
            let names = (env.new_string(package)?, env.new_string(class)?);
            let types = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
            env.call::<Ref>(intent, "setClassName", types, names)?;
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

pub(super) fn open(env: &Env, activity: Ref) -> Result<(), Thrown> {
    let own = ui::intent(env, activity)?;
    let is_chooser = java::text_field(env, own, "mAction")?.is_some_and(|a| a.ends_with(".CHOOSER"));
    let inner = if is_chooser { ui::object_extra(env, own, "android.intent.extra.INTENT")? } else { own };
    if inner.is_null() {
        return ui::finish(env, activity, Ref::NULL);
    }
    let action = java::text_field(env, inner, "mAction")?.unwrap_or_default();
    if is_chooser && super::screen_for(&action, None).is_some_and(|s| s.class != "com/bareapk/system/Share") {
        // One screen can do it, so there is nothing to choose. It gives its result to the one who asked for this one.
        // `FLAG_ACTIVITY_FORWARD_RESULT`.
        env.call::<Ref>(inner, "addFlags", "(I)Landroid/content/Intent;", (0x0200_0000,))?;
        env.call::<()>(activity, "startActivity", "(Landroid/content/Intent;)V", (inner,))?;
        return env.call(activity, "finish", "()V", ());
    }
    let (labels, targets): (Vec<String>, Vec<Target>) = targets(env, activity, inner)?.into_iter().unzip();
    let title = ui::text_extra(env, own, "android.intent.extra.TITLE")?.filter(|_| is_chooser);
    let title = title.map_or_else(|| ui::text(env, activity, "share"), Ok)?;
    let (screen, inner) = (env.global(activity), env.global(inner));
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
            run(env, activity, inner.get(env), target)?;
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
