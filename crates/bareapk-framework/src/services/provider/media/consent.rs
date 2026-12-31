//! `MediaStore.createDeleteRequest` and its sisters: an app that wants to change files of others gets a `PendingIntent`, which
//! asks the person.

use bareapk_sql::Value;
use bareapk_vm::{Env, Ref, Thrown};

use super::super::Uri;
use super::super::rows::values_of;
use super::{Media, schema, target};

pub(crate) const WRITE: &str = "create_write_request";
pub(crate) const TRASH: &str = "create_trash_request";
pub(crate) const FAVORITE: &str = "create_favorite_request";
pub(crate) const DELETE: &str = "create_delete_request";

/// The files of a request as a `ClipData`, and for some the `ContentValues` that they get.
pub(crate) const FILES: &str = "clip_data";
pub(crate) const VALUES: &str = "content_values";

/// The only column that a request sets.
pub(crate) fn column_of(request: &str) -> Option<&'static str> {
    match request {
        TRASH => Some("is_trashed"),
        FAVORITE => Some("is_favorite"),
        _ => None,
    }
}

/// The addresses in a `ClipData`.
pub(crate) fn files_in(env: &Env, clip: Ref) -> Result<Vec<Uri>, Thrown> {
    let count = if clip.is_null() { 0 } else { env.call::<i32>(clip, "getItemCount", "()I", ())? };
    let mut out = Vec::new();
    for i in 0..count {
        let item: Ref = env.call(clip, "getItemAt", "(I)Landroid/content/ClipData$Item;", (i,))?;
        let uri: Ref = env.call(item, "getUri", "()Landroid/net/Uri;", ())?;
        if !uri.is_null() {
            out.push(Uri::read(env, uri)?);
        }
    }
    Ok(out)
}

/// The value that a request gives to its column.
pub(crate) fn is_on(env: &Env, values: Ref) -> Result<bool, Thrown> {
    Ok(values_of(env, values)?.first().is_some_and(|(_, value)| value.to_int() != 0))
}

impl Media {
    /// The `PendingIntent` for a request.
    pub(super) fn ask_person(&self, env: &Env, request: &str, extras: Ref) -> Result<Ref, Thrown> {
        let extra = |name: &str| {
            let types = "(Ljava/lang/String;)Landroid/os/Parcelable;";
            env.call::<Ref>(extras, "getParcelable", types, (env.new_string(name)?,))
        };
        for uri in files_in(env, extra(FILES)?)? {
            match target(&uri) {
                Some(("images" | "video" | "audio" | "playlists", Some(_))) => {}
                // Subtitles have no table of their own.
                Some(("files", Some(id))) => {
                    let sql = "SELECT media_type FROM files WHERE _id = ?";
                    let rows = self.sql(env, sql, &[Value::Int(id)])?;
                    if rows.first().is_none_or(|row| row[0].to_int() != schema::SUBTITLE) {
                        return Err(env.throw_argument("All requested items must be Media items"));
                    }
                }
                _ => {
                    let text = "All requested items must be referenced by specific ID";
                    return Err(env.throw_argument(text));
                }
            }
        }
        let values = values_of(env, extra(VALUES)?)?;
        if let Some((name, _)) = values.iter().find(|(name, _)| Some(name.as_str()) != column_of(request)) {
            return Err(env.throw_argument(&format!("Invalid column {name}")));
        }
        let intent = crate::system::consent_intent(env)?;
        let action = env.new_string(request)?;
        env.call::<Ref>(intent, "setAction", "(Ljava/lang/String;)Landroid/content/Intent;", (action,))?;
        env.call::<Ref>(intent, "putExtras", "(Landroid/os/Bundle;)Landroid/content/Intent;", (extras,))?;
        // `PendingIntent.FLAG_ONE_SHOT`, `FLAG_CANCEL_CURRENT` and `FLAG_IMMUTABLE`.
        let flags = (1 << 30) | (1 << 28) | (1 << 26);
        let types = "(Landroid/content/Context;ILandroid/content/Intent;I)Landroid/app/PendingIntent;";
        let arguments = (crate::services::bound::application(env)?, 0, intent, flags);
        env.call_static("android/app/PendingIntent", "getActivity", types, arguments)
    }
}
