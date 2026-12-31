//! The addresses of a file: that of its table, and the one that it has as a document.

use bareapk_sql::Value;
use bareapk_vm::{Env, Ref, Thrown};

use super::super::documents::{AUTHORITY, id_of, path_of};
use super::super::{Uri, encode, is_granted};
use super::{Media, schema};
use crate::java;

/// The table in the addresses of files of a type.
pub(super) fn typed(media_type: i64) -> Option<&'static str> {
    match media_type {
        schema::IMAGE => Some("images/media"),
        schema::AUDIO => Some("audio/media"),
        schema::VIDEO => Some("video/media"),
        schema::LIST => Some("audio/playlists"),
        _ => None,
    }
}

impl Media {
    /// The address of the file with a path, in the table for its type. Null for a file that is not there.
    pub(super) fn address_of(&self, env: &Env, path: &str) -> Result<Ref, Thrown> {
        self.compare(env, false)?;
        let Some(id) = self.row_for(env, path, self.owner_by_place(path))? else { return Ok(Ref::NULL) };
        let rows = self.sql(env, "SELECT media_type FROM files WHERE _id = ?", &[Value::Int(id)])?;
        let table = rows.first().and_then(|row| typed(row[0].to_int())).unwrap_or("file");
        Uri::object(env, &format!("content://media/external_primary/{table}/{id}"))
    }

    /// `MediaStore.getMediaUri`: the address here for a document that the app may read, or null.
    pub(super) fn of_document(&self, env: &Env, extras: Ref) -> Result<Ref, Thrown> {
        let Some(document) = given(env, extras)? else { return Ok(Ref::NULL) };
        if !is_granted(env, &document.text) {
            let text = format!("Permission Denial: reading {document} requires that you obtain access to it");
            return Err(env.throw("java/lang/SecurityException", &text));
        }
        // The last part names the document, also below a folder that a person has chosen.
        let path = document.path.last().and_then(|id| path_of(id));
        path.map_or(Ok(Ref::NULL), |path| self.address_of(env, &path))
    }

    /// `MediaStore.getDocumentUri`: the address of the same file as a document, if a person gave the app access to it.
    pub(super) fn as_document(&self, env: &Env, extras: Ref) -> Result<Ref, Thrown> {
        let Some(uri) = given(env, extras)? else { return Ok(Ref::NULL) };
        let Some(path) = self.path_of(env, &uri)? else { return Ok(Ref::NULL) };
        let types = "(Ljava/lang/String;)Ljava/util/ArrayList;";
        let key = env.new_string("uriPermissions")?;
        let permissions: Ref = env.call(extras, "getParcelableArrayList", types, (key,))?;
        let mut found = None;
        if !permissions.is_null() {
            java::for_each(env, permissions, |permission| {
                let granted = Uri::read(env, env.call(permission, "getUri", "()Landroid/net/Uri;", ())?)?;
                found = found.take().or_else(|| document_at(&granted, &path));
                Ok(())
            })?;
        }
        match found {
            Some(address) => Uri::object(env, &address),
            None => {
                let text = format!("The app is not given any access to the document under path {path}");
                Err(env.throw("java/lang/SecurityException", &text))
            }
        }
    }
}

/// The address that a call is about.
fn given(env: &Env, extras: Ref) -> Result<Option<Uri>, Thrown> {
    let types = "(Ljava/lang/String;)Landroid/os/Parcelable;";
    let uri: Ref = env.call(extras, "getParcelable", types, (env.new_string("uri")?,))?;
    uri.non_null().map(|uri| Uri::read(env, uri)).transpose()
}

/// The document for a path with the right to `granted`, which is a document or a folder with all that lies in it.
fn document_at(granted: &Uri, path: &str) -> Option<String> {
    if granted.authority != AUTHORITY {
        return None;
    }
    let parts: Vec<&str> = granted.path.iter().map(String::as_str).collect();
    match parts[..] {
        ["tree", tree] => {
            let folder = path_of(tree)?;
            let is_below = path.strip_prefix(&folder).is_some_and(|rest| rest.starts_with('/'));
            let id = id_of(path).filter(|_| is_below)?;
            Some(format!("content://{AUTHORITY}/tree/{}/document/{}", encode(tree), encode(&id)))
        }
        ["document", id] | ["tree", _, "document", id] => {
            path_of(id).is_some_and(|own| own == path).then(|| granted.text.clone())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_right_leads_to_a_document() {
        let of = |granted: &str, path: &str| {
            document_at(&Uri::parse(&format!("content://{granted}")), &format!("/storage/emulated/0/{path}"))
        };
        let tree = format!("{AUTHORITY}/tree/primary%3ADCIM");
        let wanted = format!("content://{tree}/document/primary%3ADCIM%2Fa.jpg");
        assert_eq!(of(&tree, "DCIM/a.jpg"), Some(wanted));
        assert_eq!(of(&tree, "DCIM2/a.jpg"), None);
        let one = format!("{AUTHORITY}/document/primary%3Aa.jpg");
        assert_eq!(of(&one, "a.jpg"), Some(format!("content://{one}")));
        assert_eq!(of(&one, "b.jpg"), None);
        assert_eq!(of("other/tree/primary%3ADCIM", "DCIM/a.jpg"), None);
    }
}
