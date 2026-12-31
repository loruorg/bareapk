//! The question if an app may change, delete, mark or throw away files of the shared storage.

use bareapk_vm::{Env, Ref, Thrown};

use super::ui::{self, Answer, Dialog};
use crate::java;
use crate::services::app_ops::app_ops;
use crate::services::provider::Uri;
use crate::services::provider::consent::{
    DELETE, FAVORITE, FILES, TRASH, VALUES, column_of, files_in, is_on,
};

/// The operation of an app that may do this without a question.
const MANAGE: &str = "android:manage_media";

/// The words for files of one kind, or of several.
fn noun(files: &[Uri]) -> &'static str {
    let kind = |uri: &Uri| match uri.path.get(1).map(String::as_str) {
        Some("images") => "photo",
        Some("video") => "video",
        Some("audio") => "audio file",
        _ => "item",
    };
    let first = files.first().map_or("item", kind);
    if files.iter().all(|uri| kind(uri) == first) { first } else { "item" }
}

fn question(label: &str, action: &str, is_on: bool, files: &[Uri]) -> String {
    let (verb, tail) = match (action, is_on) {
        (DELETE, _) => ("delete", ""),
        (TRASH, true) => ("move", " to trash"),
        (TRASH, false) => ("move", " out of trash"),
        (FAVORITE, true) => ("add", " to favorites"),
        (FAVORITE, false) => ("remove", " from favorites"),
        _ => ("modify", ""),
    };
    let noun = noun(files);
    let what = match files.len() {
        1 => format!("this {noun}"),
        count => format!("these {count} {noun}s"),
    };
    format!("Allow {label} to {verb} {what}{tail}?")
}

/// Does what a person has allowed. An app writes all files of the storage, so the right to write needs nothing.
fn act(env: &Env, activity: Ref, action: &str, is_on: bool, files: &[Uri]) -> Result<(), Thrown> {
    let resolver = ui::resolver(env, activity)?;
    for file in files {
        let uri = Uri::object(env, &file.text)?;
        if action == DELETE {
            let types = "(Landroid/net/Uri;Ljava/lang/String;[Ljava/lang/String;)I";
            env.call::<i32>(resolver, "delete", types, (uri, Ref::NULL, Ref::NULL))?;
        } else if let Some(column) = column_of(action) {
            let values = env.new_object("android/content/ContentValues", "()V", ())?;
            let value: Ref = env.call_static(
                "java/lang/Integer",
                "valueOf",
                "(I)Ljava/lang/Integer;",
                (i32::from(is_on),),
            )?;
            let types = "(Ljava/lang/String;Ljava/lang/Integer;)V";
            env.call::<()>(values, "put", types, (env.new_string(column)?, value))?;
            let types =
                "(Landroid/net/Uri;Landroid/content/ContentValues;Ljava/lang/String;[Ljava/lang/String;)I";
            env.call::<i32>(resolver, "update", types, (uri, values, Ref::NULL, Ref::NULL))?;
        }
    }
    Ok(())
}

pub(super) fn open(env: &Env, activity: Ref) -> Result<(), Thrown> {
    let intent = ui::intent(env, activity)?;
    let action = java::text_field(env, intent, "mAction")?.unwrap_or_default();
    let files = files_in(env, ui::object_extra(env, intent, FILES)?)?;
    let is_on = is_on(env, ui::object_extra(env, intent, VALUES)?)?;
    let finish = move |env: &Env, activity: Ref, action: &str, files: &[Uri]| {
        act(env, activity, action, is_on, files)?;
        ui::finish(env, activity, env.new_object("android/content/Intent", "()V", ())?)
    };
    if app_ops(env).allows(env, MANAGE)? {
        return finish(env, activity, &action, &files);
    }
    let session = crate::session::session(env);
    let title = question(&session.app.label, &action, is_on, &files);
    let dialog = Dialog { title: &title, yes: Some("Allow"), no: Some("Deny"), ..Dialog::default() };
    let screen = env.global(activity);
    ui::dialog(env, activity, &dialog, move |env, answer| match answer {
        Answer::Yes => finish(env, screen.get(env), &action, &files),
        _ => ui::finish(env, screen.get(env), Ref::NULL),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_about_the_files() {
        let files = |tables: &[&str]| -> Vec<Uri> {
            tables
                .iter()
                .map(|table| Uri::parse(&format!("content://media/external/{table}/media/7")))
                .collect()
        };
        let ask = |action, is_on, tables: &[&str]| question("Gallery", action, is_on, &files(tables));
        assert_eq!(ask(DELETE, false, &["images"]), "Allow Gallery to delete this photo?");
        assert_eq!(ask(TRASH, true, &["video", "video"]), "Allow Gallery to move these 2 videos to trash?");
        assert_eq!(
            ask(FAVORITE, false, &["audio"]),
            "Allow Gallery to remove this audio file from favorites?"
        );
        assert_eq!(
            ask("create_write_request", false, &["images", "video"]),
            "Allow Gallery to modify these 2 items?"
        );
    }
}
