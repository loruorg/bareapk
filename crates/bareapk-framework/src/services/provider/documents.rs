//! `DocumentsProvider` for the shared storage, under the authority that phones use for it.
//!
//! The name of a document is `primary:` and its path below `/storage/emulated/0`.

use bareapk_os::abi::{AT_FDCWD, O_CLOEXEC, O_CREAT, O_EXCL, O_RDONLY, O_RDWR, O_TRUNC, O_WRONLY};
use bareapk_os::{Fd, Os};
use bareapk_vm::{Env, Ref, Thrown};

use super::{Cell, Provider, Query, Uri, table};
use crate::files;
use crate::java;

pub(crate) const AUTHORITY: &str = "com.android.externalstorage.documents";
/// Where the shared storage is.
pub(crate) const STORAGE: &str = "/storage/emulated/0";
const ROOT: &str = "primary";
pub(crate) const FOLDER: &str = "vnd.android.document/directory";

const COLUMNS: [&str; 7] =
    ["document_id", "mime_type", "_display_name", "last_modified", "flags", "_size", "summary"];
const ROOT_COLUMNS: [&str; 7] =
    ["root_id", "flags", "icon", "title", "document_id", "available_bytes", "mime_types"];

/// Flags of `DocumentsContract.Document`.
mod flag {
    pub const WRITE: i64 = 1 << 1;
    pub const DELETE: i64 = 1 << 2;
    pub const CREATE: i64 = 1 << 3;
    pub const RENAME: i64 = 1 << 6;
    pub const COPY: i64 = 1 << 7;
    pub const MOVE: i64 = 1 << 8;
}

pub(super) struct Documents;

/// The name of the document for a path on the device.
pub(crate) fn id_of(path: &str) -> Option<String> {
    let rest = path.strip_prefix(STORAGE)?;
    (rest.is_empty() || rest.starts_with('/')).then(|| format!("{ROOT}:{}", rest.trim_matches('/')))
}

/// The path of a document. Names that would lead out of the storage have none.
pub(crate) fn path_of(id: &str) -> Option<String> {
    let rest = id.strip_prefix(ROOT)?.strip_prefix(':')?.trim_matches('/');
    if rest.split('/').any(|part| part == "..") {
        return None;
    }
    Some(if rest.is_empty() { STORAGE.to_owned() } else { format!("{STORAGE}/{rest}") })
}

/// The type that the platform gives a file name.
pub(crate) fn mime_of(env: &Env, name: &str) -> Result<String, Thrown> {
    let class = "android/webkit/MimeTypeMap";
    let map: Ref = env.call_static(class, "getSingleton", "()Landroid/webkit/MimeTypeMap;", ())?;
    let end = name.rsplit_once('.').map_or("", |(_, end)| end).to_lowercase();
    let types = "(Ljava/lang/String;)Ljava/lang/String;";
    let mime: Ref = env.call(map, "getMimeTypeFromExtension", types, (env.new_string(&end)?,))?;
    Ok(java::string(env, mime)?.unwrap_or_else(|| "application/octet-stream".into()))
}

/// The usual ending for a type, with its dot.
fn ending_of(env: &Env, mime: &str) -> Result<String, Thrown> {
    let class = "android/webkit/MimeTypeMap";
    let map: Ref = env.call_static(class, "getSingleton", "()Landroid/webkit/MimeTypeMap;", ())?;
    let types = "(Ljava/lang/String;)Ljava/lang/String;";
    let end: Ref = env.call(map, "getExtensionFromMimeType", types, (env.new_string(mime)?,))?;
    Ok(java::string(env, end)?.map_or_else(String::new, |e| format!(".{e}")))
}

fn missing(env: &Env, what: &str) -> Thrown {
    env.throw("java/io/FileNotFoundException", &format!("Missing file for {what}"))
}

/// A name that no file in the folder has yet: `a.txt`, `a (1).txt` and so on.
pub(super) fn free_name(os: &Os, folder: &str, name: &str) -> String {
    let (stem, end) = match name.rsplit_once('.') {
        Some((stem, end)) if !stem.is_empty() => (stem, format!(".{end}")),
        _ => (name, String::new()),
    };
    let names = std::iter::once(name.to_owned()).chain((1..).map(|n| format!("{stem} ({n}){end}")));
    // The list has no end, so there is always a free one.
    names.into_iter().find(|n| os.stat(format!("{folder}/{n}")).is_err()).unwrap_or_default()
}

/// The name of a file as a folder can have it, with the usual ending for its type.
pub(super) fn full_name(env: &Env, mime: &str, name: &str) -> Result<String, Thrown> {
    let clean: String = name.chars().map(|c| if "/\\\0".contains(c) { '_' } else { c }).collect();
    let mut name = if clean.is_empty() { "document".to_owned() } else { clean };
    if mime != FOLDER && !mime.is_empty() && mime_of(env, &name)? != mime {
        name += &ending_of(env, mime)?;
    }
    Ok(name)
}

/// Makes an empty file or a folder and gives its path.
pub(crate) fn create(env: &Env, folder: &str, mime: &str, name: &str) -> Result<String, Thrown> {
    let name = full_name(env, mime, name)?;
    let (path, done) = env.disk(|os| {
        let path = format!("{folder}/{}", free_name(os, folder, &name));
        let done = if mime == FOLDER {
            os.mkdirat(AT_FDCWD, &path, 0o770)
        } else {
            os.open(&path, O_CLOEXEC | O_CREAT | O_EXCL | O_WRONLY, 0o660).and_then(|fd| os.close(fd))
        };
        (path, done)
    });
    done.map_err(|e| {
        env.throw("java/lang/IllegalStateException", &format!("Failed to make {path}: {}", e.message()))
    })?;
    Ok(path)
}

/// Copies a file or a folder with everything in it.
fn copy(os: &Os, from: &str, to: &str) -> bareapk_os::Result<()> {
    if os.stat(from)?.is_dir() {
        os.mkdirat(AT_FDCWD, to, 0o770)?;
        return files::list(os, from)
            .iter()
            .try_for_each(|name| copy(os, &format!("{from}/{name}"), &format!("{to}/{name}")));
    }
    files::write(os, to, &files::read(os, from)?)
}

/// The flags of `open` for a mode of `ParcelFileDescriptor`: `r`, `w`, `wt`, `wa`, `rw`, `rwt`.
pub(super) fn open_flags(mode: &str) -> i32 {
    const APPEND: i32 = bareapk_os::abi::O_APPEND;
    let access = match (mode.contains('r'), mode.contains('w')) {
        (true, true) => O_RDWR,
        (false, true) => O_WRONLY,
        _ => return O_RDONLY | O_CLOEXEC,
    };
    let has = |letter: char, flag: i32| if mode.contains(letter) { flag } else { 0 };
    // `w` alone empties the file too, as it did before Android 10 and still does here.
    let cut = if mode == "w" { O_TRUNC } else { has('t', O_TRUNC) };
    access | O_CLOEXEC | O_CREAT | cut | has('a', APPEND)
}

/// The document that an address names, and the tree through which it does.
fn document<'a>(parts: &[&'a str]) -> Option<(Option<&'a str>, &'a str, bool)> {
    match *parts {
        ["document", id] => Some((None, id, false)),
        ["document", id, "children"] => Some((None, id, true)),
        ["tree", tree] => Some((Some(tree), tree, false)),
        ["tree", tree, "document", id] => Some((Some(tree), id, false)),
        ["tree", tree, "document", id, "children"] => Some((Some(tree), id, true)),
        _ => None,
    }
}

impl Documents {
    fn path(&self, env: &Env, uri: &Uri) -> Result<String, Thrown> {
        let parts = uri.parts();
        let (tree, id, _) =
            document(&parts).ok_or_else(|| env.throw_argument(&format!("Unknown URI {uri}")))?;
        let path = path_of(id).ok_or_else(|| missing(env, id))?;
        if let Some(tree) = tree.and_then(path_of)
            && path != tree
            && !path.starts_with(&format!("{tree}/"))
        {
            let text = format!("Document {id} is not a descendant of the tree of {uri}");
            return Err(env.throw("java/lang/SecurityException", &text));
        }
        Ok(path)
    }

    fn row(&self, env: &Env, path: &str) -> Result<Option<Vec<(&'static str, Cell)>>, Thrown> {
        let Ok(stat) = env.disk(|os| os.stat(path)) else { return Ok(None) };
        let id = id_of(path).unwrap_or_default();
        let name =
            if path == STORAGE { "Internal storage" } else { path.rsplit('/').next().unwrap_or_default() };
        let folder = stat.is_dir();
        let mime = if folder { FOLDER.to_owned() } else { mime_of(env, name)? };
        let mut flags = if folder { flag::CREATE } else { flag::WRITE };
        if path != STORAGE {
            flags |= flag::DELETE | flag::RENAME | flag::COPY | flag::MOVE;
        }
        let size = if folder { Cell::Null } else { Cell::Number(stat.size) };
        Ok(Some(vec![
            ("document_id", Cell::Text(id)),
            ("mime_type", Cell::Text(mime)),
            ("_display_name", Cell::Text(name.to_owned())),
            ("last_modified", Cell::Number(stat.mtime.sec * 1000)),
            ("flags", Cell::Number(flags)),
            ("_size", size),
        ]))
    }

    /// The address of a document in the form of another one: through the same tree, if there is one.
    fn uri_like(&self, env: &Env, like: Ref, path: &str) -> Result<Ref, Thrown> {
        let id = env.new_string(&id_of(path).unwrap_or_default())?;
        let class = "android/provider/DocumentsContract";
        if Uri::read(env, like)?.path.first().is_some_and(|p| p == "tree") {
            let types = "(Landroid/net/Uri;Ljava/lang/String;)Landroid/net/Uri;";
            return env.call_static(class, "buildDocumentUriUsingTree", types, (like, id));
        }
        let types = "(Ljava/lang/String;Ljava/lang/String;)Landroid/net/Uri;";
        env.call_static(class, "buildDocumentUri", types, (env.new_string(AUTHORITY)?, id))
    }

    fn change(&self, env: &Env, method: &str, extras: Ref) -> Result<Ref, Thrown> {
        let named = |name: &str| -> Result<Ref, Thrown> {
            let types = "(Ljava/lang/String;)Landroid/os/Parcelable;";
            env.call(extras, "getParcelable", types, (env.new_string(name)?,))
        };
        let text = |name: &str| {
            let types = "(Ljava/lang/String;)Ljava/lang/String;";
            java::string(env, env.call(extras, "getString", types, (env.new_string(name)?,))?)
        };
        let uri = named("uri")?;
        let path = self.path(env, &Uri::read(env, uri)?)?;
        let fail = |e: bareapk_os::Errno| {
            let text = format!("Failed to change {path}: {}", e.message());
            env.throw("java/lang/IllegalStateException", &text)
        };
        let parent = |path: &str| path.rsplit_once('/').map_or(STORAGE, |(p, _)| p).to_owned();
        let file_name = path.rsplit('/').next().unwrap_or_default();
        let new = match method {
            "createDocument" => {
                let mime = text("mime_type")?.unwrap_or_default();
                create(env, &path, &mime, &text("_display_name")?.unwrap_or_default())?
            }
            "deleteDocument" | "removeDocument" => {
                env.disk(|os| files::remove_all(os, &path)).map_err(fail)?;
                self.notify(env, &path)?;
                return Ok(Ref::NULL);
            }
            "renameDocument" => {
                let folder = parent(&path);
                let wanted = text("_display_name")?.unwrap_or_default();
                let done = env.disk(|os| {
                    let to = format!("{folder}/{}", free_name(os, &folder, &wanted));
                    os.rename(&path, &to).map(|()| to)
                });
                done.map_err(fail)?
            }
            "copyDocument" | "moveDocument" => {
                let folder = self.path(env, &Uri::read(env, named("android.content.extra.TARGET_URI")?)?)?;
                let is_copy = method == "copyDocument";
                let done = env.disk(|os| {
                    let to = format!("{folder}/{}", free_name(os, &folder, file_name));
                    let done = if is_copy { copy(os, &path, &to) } else { os.rename(&path, &to) };
                    done.map(|()| to)
                });
                done.map_err(fail)?
            }
            _ => return Ok(Ref::NULL),
        };
        self.notify(env, &new)?;
        let out = env.new_object("android/os/Bundle", "()V", ())?;
        let new = self.uri_like(env, uri, &new)?;
        let key = env.new_string("uri")?;
        env.call::<()>(out, "putParcelable", "(Ljava/lang/String;Landroid/os/Parcelable;)V", (key, new))?;
        Ok(out)
    }

    /// Tells those who watch the folder of a document that it has changed.
    fn notify(&self, env: &Env, path: &str) -> Result<(), Thrown> {
        let folder = path.rsplit_once('/').map_or(STORAGE, |(p, _)| p);
        let id = env.new_string(&id_of(folder).unwrap_or_default())?;
        let types = "(Ljava/lang/String;Ljava/lang/String;)Landroid/net/Uri;";
        let class = "android/provider/DocumentsContract";
        let uri: Ref =
            env.call_static(class, "buildChildDocumentsUri", types, (env.new_string(AUTHORITY)?, id))?;
        crate::services::content::changed(env, uri)
    }

    fn is_child(&self, env: &Env, extras: Ref) -> Result<Ref, Thrown> {
        let types = "(Ljava/lang/String;)Landroid/os/Parcelable;";
        let path = |name: &str| -> Result<String, Thrown> {
            let uri = env.call(extras, "getParcelable", types, (env.new_string(name)?,))?;
            self.path(env, &Uri::read(env, uri)?)
        };
        let (parent, child) = (path("uri")?, path("android.content.extra.TARGET_URI")?);
        let out = env.new_object("android/os/Bundle", "()V", ())?;
        let is = child == parent || child.starts_with(&format!("{parent}/"));
        env.call::<()>(out, "putBoolean", "(Ljava/lang/String;Z)V", (env.new_string("result")?, is))?;
        Ok(out)
    }
}

impl Provider for Documents {
    fn query(&self, env: &Env, uri: &Uri, query: &Query) -> Result<Ref, Thrown> {
        if uri.path.first().is_some_and(|p| p == "root") {
            let free = env.disk(|os| os.statfs(STORAGE)).map_or(0, |s| (s.bavail * s.bsize) as i64);
            // `FLAG_SUPPORTS_CREATE`, `FLAG_LOCAL_ONLY`, `FLAG_SUPPORTS_IS_CHILD`.
            let row = vec![
                ("root_id", Cell::Text(ROOT.into())),
                ("flags", Cell::Number(1 | 1 << 1 | 1 << 4)),
                ("title", Cell::Text("Internal storage".into())),
                ("document_id", Cell::Text(format!("{ROOT}:"))),
                ("available_bytes", Cell::Number(free)),
            ];
            return table(env, query, &ROOT_COLUMNS, [row]);
        }
        let path = self.path(env, uri)?;
        if !uri.path.last().is_some_and(|p| p == "children") || uri.path.len() < 3 {
            let row = self.row(env, &path)?.ok_or_else(|| missing(env, &path))?;
            return table(env, query, &COLUMNS, [row]);
        }
        let mut rows = Vec::new();
        let names = env.disk(|os| files::list(os, &path));
        for name in names.iter().filter(|n| !n.starts_with('.')) {
            rows.extend(self.row(env, &format!("{path}/{name}"))?);
        }
        table(env, query, &COLUMNS, rows)
    }

    fn mime(&self, env: &Env, uri: &Uri) -> Result<Option<String>, Thrown> {
        let path = self.path(env, uri)?;
        match env.disk(|os| os.stat(&path)) {
            Ok(stat) if stat.is_dir() => Ok(Some(FOLDER.into())),
            Ok(_) => mime_of(env, &path).map(Some),
            Err(_) => Ok(None),
        }
    }

    fn open(&self, env: &Env, uri: &Uri, mode: &str) -> Result<Fd, Thrown> {
        let path = self.path(env, uri)?;
        // Documents are made with `createDocument`, not by opening them.
        let flags = open_flags(mode) & !O_CREAT;
        env.disk(|os| os.open(&path, flags, 0)).map_err(|_| missing(env, &uri.text))
    }

    fn delete(&self, env: &Env, uri: &Uri, _query: &Query) -> Result<i32, Thrown> {
        let path = self.path(env, uri)?;
        Ok(i32::from(env.disk(|os| files::remove_all(os, &path)).is_ok()))
    }

    fn call(&self, env: &Env, method: &str, _argument: Option<String>, extras: Ref) -> Result<Ref, Thrown> {
        match method.strip_prefix("android:") {
            Some("isChildDocument") => self.is_child(env, extras),
            Some(
                name @ ("createDocument" | "deleteDocument" | "removeDocument" | "renameDocument"
                | "copyDocument" | "moveDocument"),
            ) => self.change(env, name, extras),
            _ => {
                env.vm().note_missing(&format!("documents provider, method {method}"));
                Ok(Ref::NULL)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_documents() {
        assert_eq!(id_of("/storage/emulated/0/Download/a.txt").as_deref(), Some("primary:Download/a.txt"));
        assert_eq!(id_of(STORAGE).as_deref(), Some("primary:"));
        assert_eq!(id_of("/storage/emulated/01"), None);
        assert_eq!(path_of("primary:Download").as_deref(), Some("/storage/emulated/0/Download"));
        assert_eq!((path_of("primary:a/../../b"), path_of("home:a")), (None, None));
    }

    #[test]
    fn reads_modes() {
        assert_eq!(open_flags("r"), O_RDONLY | O_CLOEXEC);
        assert_eq!(open_flags("rw"), O_RDWR | O_CLOEXEC | O_CREAT);
        assert_eq!(open_flags("wt"), O_WRONLY | O_CLOEXEC | O_CREAT | O_TRUNC);
        assert_eq!(open_flags("wa") & O_TRUNC, 0);
    }
}
