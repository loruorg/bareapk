//! Files that the app itself offers with a `DocumentsProvider`, such as those of a server. On a phone they are in the file
//! picker of all apps.

use std::time::Duration;

use bareapk_vm::{Env, Ref, Thrown};

use crate::java;
use crate::services::bound;
use crate::session::{Session, session};

const ACTION: &str = "android.content.action.DOCUMENTS_PROVIDER";
const CONTRACT: &str = "android/provider/DocumentsContract";
/// The type of folders.
pub(super) const FOLDER: &str = "vnd.android.document/directory";
/// `Root.FLAG_SUPPORTS_CREATE` and `Root.FLAG_SUPPORTS_IS_CHILD`.
const CAN_CREATE: i32 = 1;
const HAS_TREES: i32 = 1 << 4;
/// How often and how long a provider can say that it still loads.
const ROUNDS: u32 = 100;
const PAUSE: Duration = Duration::from_millis(200);

/// A place with files.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Root {
    pub authority: String,
    /// Its own name, which is not that of its first folder.
    pub name: String,
    /// The first folder.
    pub id: String,
    pub title: String,
    flags: i32,
}

impl Root {
    pub fn can_create(&self) -> bool {
        self.flags & CAN_CREATE != 0
    }

    pub fn has_trees(&self) -> bool {
        self.flags & HAS_TREES != 0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Document {
    pub id: String,
    pub name: String,
    pub mime: String,
}

impl Document {
    pub fn is_folder(&self) -> bool {
        self.mime == FOLDER
    }
}

fn authorities(session: &Session) -> Vec<String> {
    let offers =
        session.app.manifest.providers.iter().filter(|p| p.filters.iter().any(|f| f.has_action(ACTION)));
    let enabled = offers.filter(|p| session.app.is_enabled(p));
    enabled.filter_map(|p| p.authorities.first().cloned()).collect()
}

pub(super) fn exist(env: &Env) -> bool {
    !authorities(&session(env)).is_empty()
}

fn resolver(env: &Env) -> Result<Ref, Thrown> {
    env.call(bound::application(env)?, "getContentResolver", "()Landroid/content/ContentResolver;", ())
}

/// Rows of a provider with the wanted columns as texts. It waits while the provider says that more is coming.
fn rows<const N: usize>(env: &Env, uri: Ref, columns: [&str; N]) -> Result<Vec<[String; N]>, Thrown> {
    let resolver = resolver(env)?;
    for round in 1.. {
        let types = "(Landroid/net/Uri;[Ljava/lang/String;Ljava/lang/String;[Ljava/lang/String;\
                     Ljava/lang/String;)Landroid/database/Cursor;";
        let cursor: Ref =
            env.call(resolver, "query", types, (uri, Ref::NULL, Ref::NULL, Ref::NULL, Ref::NULL))?;
        if cursor.is_null() {
            break;
        }
        let extras: Ref = env.call(cursor, "getExtras", "()Landroid/os/Bundle;", ())?;
        // `DocumentsContract.EXTRA_LOADING` and `EXTRA_ERROR`.
        let loads: bool =
            env.call(extras, "getBoolean", "(Ljava/lang/String;)Z", (env.new_string("loading")?,))?;
        let types = "(Ljava/lang/String;)Ljava/lang/String;";
        let error = java::string(env, env.call(extras, "getString", types, (env.new_string("error")?,))?)?;
        let found = crate::engine::cursor_rows(env, cursor)?;
        if let Some(error) = error.filter(|_| found.is_empty()) {
            return Err(env.throw("java/io/IOException", &error));
        }
        if loads && round < ROUNDS {
            env.blocking(|| std::thread::sleep(PAUSE));
            continue;
        }
        let value = |row: &bareapk_shell::Row, name: &str| {
            row.iter().find(|(n, _)| n == name).and_then(|(_, v)| v.clone()).unwrap_or_default()
        };
        return Ok(found.iter().map(|row| columns.map(|name| value(row, name))).collect());
    }
    Ok(Vec::new())
}

/// Everything that the app offers. A provider that fails has nothing to show.
pub(super) fn roots(env: &Env) -> Result<Vec<Root>, Thrown> {
    let mut out = Vec::new();
    for authority in authorities(&session(env)) {
        let types = "(Ljava/lang/String;)Landroid/net/Uri;";
        let uri: Ref = env.call_static(CONTRACT, "buildRootsUri", types, (env.new_string(&authority)?,))?;
        let found = env
            .ignore(rows(env, uri, ["root_id", "document_id", "title", "summary", "flags"]))
            .unwrap_or_default();
        out.extend(found.into_iter().map(|[name, id, title, summary, flags]| {
            let title = [title, summary].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(", ");
            Root { authority: authority.clone(), name, id, title, flags: flags.parse().unwrap_or_default() }
        }));
    }
    Ok(out)
}

/// The address of a document. `method` says of what kind.
pub(super) fn address(env: &Env, method: &str, authority: &str, id: &str) -> Result<Ref, Thrown> {
    let types = "(Ljava/lang/String;Ljava/lang/String;)Landroid/net/Uri;";
    env.call_static(CONTRACT, method, types, (env.new_string(authority)?, env.new_string(id)?))
}

pub(super) fn children(env: &Env, authority: &str, id: &str) -> Result<Vec<Document>, Thrown> {
    let uri = address(env, "buildChildDocumentsUri", authority, id)?;
    let found = rows(env, uri, ["document_id", "_display_name", "mime_type"])?;
    Ok(found.into_iter().map(|[id, name, mime]| Document { id, name, mime }).collect())
}

/// Makes a file in a folder and gives its address.
pub(super) fn create(env: &Env, authority: &str, id: &str, mime: &str, name: &str) -> Result<String, Thrown> {
    let parent = address(env, "buildDocumentUri", authority, id)?;
    let types = "(Landroid/content/ContentResolver;Landroid/net/Uri;Ljava/lang/String;Ljava/lang/String;)\
                 Landroid/net/Uri;";
    let args = (resolver(env)?, parent, env.new_string(mime)?, env.new_string(name)?);
    let made: Ref = env.call_static(CONTRACT, "createDocument", types, args)?;
    let text = java::string(env, made)?;
    text.ok_or_else(|| env.throw("java/io/IOException", &format!("{name} cannot be made in this folder")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_have_their_type() {
        let one = |mime: &str| Document { id: "1".into(), name: "a".into(), mime: mime.into() };
        assert!(one(FOLDER).is_folder() && !one("text/plain").is_folder());
    }
}
