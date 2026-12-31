//! What apps write into `MediaStore`: new files, other names and folders, and files that go away.

use bareapk_os::abi::AT_FDCWD;
use bareapk_sql::Value;
use bareapk_vm::{Env, Ref, Thrown};

use super::super::documents::{STORAGE, create, free_name, full_name, mime_of};
use super::super::rows::{Row, text_of};
use super::super::{Query, Uri};
use super::lists::{MEMBERS, list_of, with_file_name};
use super::place::{self, Rules};
use super::{ABSENT, Found, Media, has_files, is_empty, schema, target};

/// `MediaStore.VOLUME_EXTERNAL` and `VOLUME_EXTERNAL_PRIMARY`: two names for the only storage.
const VOLUMES: [&str; 2] = ["external", "external_primary"];

/// A row that an app has made, changes or deletes.
struct Chosen {
    id: i64,
    path: String,
    media_type: i64,
    is_download: bool,
    mime: String,
}

/// The table in the addresses of files of a type.
fn typed(media_type: i64) -> Option<&'static str> {
    match media_type {
        schema::IMAGE => Some("images/media"),
        schema::AUDIO => Some("audio/media"),
        schema::VIDEO => Some("video/media"),
        schema::LIST => Some("audio/playlists"),
        _ => None,
    }
}

/// All addresses of a file. It is in the table of all files and in the one for its type, and the storage has two names.
fn addresses(row: &Chosen) -> impl Iterator<Item = String> {
    let tables = [Some("file"), typed(row.media_type), row.is_download.then_some("downloads")];
    let id = row.id;
    VOLUMES.into_iter().flat_map(move |volume| {
        tables.into_iter().flatten().map(move |table| format!("content://media/{volume}/{table}/{id}"))
    })
}

impl Media {
    /// The files that an address and a selection name.
    fn chosen(&self, env: &Env, uri: &Uri, query: &Query) -> Result<Vec<Chosen>, Thrown> {
        let (table, id) = target(uri).ok_or_else(|| Self::unknown(env, uri))?;
        if is_empty(table) {
            return Ok(Vec::new());
        }
        if !has_files(table) {
            return Err(Self::fixed(env, uri));
        }
        let (condition, arguments) = self.condition(uri, table, id, query);
        let sql = format!("SELECT _id, _data, media_type, is_download, mime_type FROM {table}{condition}");
        let rows = self.sql(env, &sql, &arguments)?;
        let text = |v: &Value| v.to_text().text().into_owned();
        let one = |row: &Vec<Value>| Chosen {
            id: row[0].to_int(),
            path: text(&row[1]),
            media_type: row[2].to_int(),
            is_download: row[3].to_int() != 0,
            mime: text(&row[4]),
        };
        Ok(rows.iter().map(one).collect())
    }

    /// Tells those who watch the files.
    fn tell(&self, env: &Env, rows: &[Chosen]) -> Result<(), Thrown> {
        for uri in rows.iter().flat_map(addresses) {
            crate::services::content::changed(env, Uri::object(env, &uri)?)?;
        }
        Ok(())
    }

    /// Albums, artists and genres come from the files, so nobody can write them.
    fn fixed(env: &Env, uri: &Uri) -> Thrown {
        let text = format!("Unknown or unsupported URL: {uri}");
        env.throw("java/lang/UnsupportedOperationException", &text)
    }

    /// The folder on the device for a path in the storage. Makes it when it is not there.
    fn folder(&self, env: &Env, uri: &Uri, table: &str, wish: &str, mime: &str) -> Result<String, Thrown> {
        let wish = wish.trim_matches('/');
        if wish.split('/').any(|p| p == "..") {
            return Err(env.throw_argument(&format!("the path {wish} leaves the storage")));
        }
        let rules = Rules::of(table);
        if !rules.allows(wish, mime, self.session.app.package()) {
            let top = wish.split('/').next().unwrap_or_default();
            let text = format!(
                "Primary directory {top} not allowed for {uri}; allowed directories are [{}]",
                rules.folders.join(", ")
            );
            return Err(env.throw_argument(&text));
        }
        let mut full = STORAGE.to_owned();
        for part in wish.split('/').filter(|p| !p.is_empty()) {
            full = format!("{full}/{part}");
            // A folder that exists is fine, and the file cannot be made if there is another reason.
            let _ = env.disk(|os| os.mkdirat(AT_FDCWD, &full, 0o770));
        }
        Ok(full)
    }

    /// Makes an empty file for a new row and gives its path.
    fn new_file(&self, env: &Env, uri: &Uri, table: &str, values: &Row) -> Result<String, Thrown> {
        let rules = Rules::of(table);
        let now = std::time::UNIX_EPOCH.elapsed().map_or(0, |t| t.as_millis()).to_string();
        let name = text_of(values, "_display_name").or_else(|| text_of(values, "title")).unwrap_or(now);
        let mime = match text_of(values, "mime_type").filter(|m| !m.is_empty()) {
            Some(mime) => mime,
            None => {
                let mime = mime_of(env, &name)?;
                if rules.takes(&mime) { mime } else { rules.mime.to_owned() }
            }
        };
        if !rules.takes(&mime) {
            let kind = rules.kind;
            let text =
                format!("MIME type {mime} cannot be inserted into {uri}; expected MIME type under {kind}/*");
            return Err(env.throw_argument(&text));
        }
        let wish = text_of(values, "relative_path").unwrap_or_else(|| rules.usual.to_owned());
        let folder = self.folder(env, uri, table, &wish, &mime)?;
        // A file of an unknown type keeps the name that it has.
        create(env, &folder, if mime == "application/octet-stream" { "" } else { &mime }, &name)
    }

    /// Gives a file the folder and the name that the app wants.
    fn place(&self, env: &Env, uri: &Uri, row: &Chosen, values: &Row) -> Result<(), Thrown> {
        let (wish, name) = (text_of(values, "relative_path"), text_of(values, "_display_name"));
        if wish.is_none() && name.is_none() {
            return Ok(());
        }
        let (old_folder, old_name) = row.path.rsplit_once('/').unwrap_or_default();
        let folder = match wish {
            Some(wish) => self.folder(env, uri, target(uri).map_or("files", |t| t.0), &wish, &row.mime)?,
            None => old_folder.to_owned(),
        };
        let name = match name {
            Some(name) if name != old_name => full_name(env, &row.mime, &name)?,
            _ => old_name.to_owned(),
        };
        if format!("{folder}/{name}") == row.path {
            return Ok(());
        }
        let (to, moved) = env.disk(|os| {
            let to = format!("{folder}/{}", free_name(os, &folder, &name));
            let moved = os.rename(&row.path, &to);
            (to, moved)
        });
        moved
            .map_err(|e| env.throw_state(&format!("Failed to move {} to {to}: {}", row.path, e.message())))?;
        self.sql(env, "DELETE FROM files WHERE _data = ?", &[Value::from(to.as_str())])?;
        let columns = place::columns(&to);
        let names: Vec<String> = columns.iter().map(|(name, _)| format!("{name} = ?")).collect();
        let sql = format!("UPDATE files SET {} WHERE _id = {}", names.join(", "), row.id);
        let values: Vec<Value> = columns.into_iter().map(|(_, value)| value).collect();
        self.sql(env, &sql, &values).map(drop)
    }

    /// The row for a file that an app names by its path. The file can come later. Its type is one that the table takes.
    fn row_at(
        &self,
        env: &Env,
        table: &str,
        path: &str,
        mime: Option<String>,
        owner: Option<&str>,
    ) -> Result<i64, Thrown> {
        let (rules, named) = (Rules::of(table), mime_of(env, path)?);
        let mime = mime.filter(|m| !m.is_empty() && rules.takes(m));
        let mime = mime.or_else(|| rules.takes(&named).then(|| named.clone()));
        let mime = mime.unwrap_or_else(|| rules.mime.to_owned());
        let id = match self.row_for(env, path, owner)? {
            Some(id) => id,
            None => {
                let now = std::time::UNIX_EPOCH.elapsed().map_or(0, |t| t.as_secs() as i64);
                let file = Found { path: path.to_owned(), size: ABSENT, changed: now };
                let id = self.add(env, &file, &mime, Vec::new(), owner)?;
                self.sql(env, "UPDATE files SET _size = NULL WHERE _id = ?", &[Value::Int(id)])?;
                id
            }
        };
        if !rules.kind.is_empty() && mime != named {
            let values = [Value::from(mime.as_str()), Value::Int(schema::media_type(&mime)), Value::Int(id)];
            self.sql(env, "UPDATE files SET mime_type = ?, media_type = ? WHERE _id = ?", &values)?;
        }
        Ok(id)
    }

    pub(super) fn write_new(&self, env: &Env, uri: &Uri, values: &Row) -> Result<Ref, Thrown> {
        if let Some(list) = list_of(uri) {
            return self.add_member(env, uri, list, values);
        }
        let (table, None) = target(uri).ok_or_else(|| Self::unknown(env, uri))? else {
            return Err(Self::unknown(env, uri));
        };
        if is_empty(table) {
            return super::super::unsupported(env, "insert into thumbnails", uri);
        }
        if !has_files(table) {
            return Err(Self::fixed(env, uri));
        }
        let values = &with_file_name(table, values);
        let owner = Some(self.session.app.package());
        let id = match text_of(values, "_data") {
            Some(path) => {
                let path = path.replacen("/sdcard/", &format!("{STORAGE}/"), 1);
                self.row_at(env, table, &path, text_of(values, "mime_type"), owner)?
            }
            None => {
                let path = self.new_file(env, uri, table, values)?;
                self.row_at(env, table, &path, None, owner)?
            }
        };
        self.set(env, id, values)?;
        let own = Uri::parse(&format!("content://media/external/file/{id}"));
        self.tell(env, &self.chosen(env, &own, &Query::default())?)?;
        let volume = uri.path.first().map_or("external", String::as_str);
        let kind = match table {
            "images" => "images/media",
            "video" => "video/media",
            "audio" => "audio/media",
            "downloads" => "downloads",
            "playlists" => "audio/playlists",
            _ => "file",
        };
        Uri::object(env, &format!("content://media/{volume}/{kind}/{id}"))
    }

    pub(super) fn change(&self, env: &Env, uri: &Uri, values: &Row, query: &Query) -> Result<i32, Thrown> {
        if let (Some(list), Some((MEMBERS, member))) = (list_of(uri), target(uri)) {
            return self.move_member(env, uri, list, member, values, query);
        }
        let values = &with_file_name(target(uri).map_or("", |(table, _)| table), values);
        // The size and other facts come from the file, so a wish for them changes nothing.
        let is_wish = |name: &str| name == "_display_name" || schema::WRITABLE.contains(&name);
        if !values.iter().any(|(name, _)| is_wish(name)) && text_of(values, "relative_path").is_none() {
            return Ok(0);
        }
        let rows = self.chosen(env, uri, query)?;
        for row in &rows {
            self.place(env, uri, row, values)?;
            self.set(env, row.id, values)?;
        }
        self.tell(env, &rows)?;
        Ok(rows.len() as i32)
    }

    pub(super) fn erase(&self, env: &Env, uri: &Uri, query: &Query) -> Result<i32, Thrown> {
        if let (Some(list), Some((MEMBERS, member))) = (list_of(uri), target(uri)) {
            return self.remove_members(env, uri, list, member, query);
        }
        let rows = self.chosen(env, uri, query)?;
        for row in &rows {
            // The row of a file that is gone already goes too.
            let _ = env.disk(|os| os.unlinkat(AT_FDCWD, row.path.as_bytes(), 0));
            for sql in ["DELETE FROM files WHERE _id = ?", "DELETE FROM members WHERE playlist_id = ?"] {
                self.sql(env, sql, &[Value::Int(row.id)])?;
            }
        }
        self.tell(env, &rows)?;
        Ok(rows.len() as i32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_has_several_addresses() {
        let row = |media_type, is_download| Chosen {
            id: 7,
            path: String::new(),
            media_type,
            is_download,
            mime: String::new(),
        };
        let photo: Vec<String> = addresses(&row(schema::IMAGE, true)).collect();
        assert_eq!(photo.len(), 6);
        assert!(photo.contains(&"content://media/external/images/media/7".into()));
        assert!(photo.contains(&"content://media/external_primary/downloads/7".into()));
        assert_eq!(addresses(&row(0, false)).count(), 2);
    }
}
