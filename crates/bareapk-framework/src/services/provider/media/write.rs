//! What apps write into `MediaStore`: new files, other names and folders, and files that go away.

use std::collections::BTreeSet;

use bareapk_os::Errno;
use bareapk_os::abi::AT_FDCWD;
use bareapk_sql::Value;
use bareapk_vm::{Env, Ref, Thrown};

use super::super::documents::{STORAGE, create, free_name, full_name, mime_of};
use super::super::rows::{Row, text_of};
use super::super::{Query, Uri};
use super::address::typed;
use super::lists::{MEMBERS, list_of, with_file_name};
use super::place::{self, Rules};
use super::{ABSENT, Found, Media, has_files, now, schema, target, thumbs};

/// `MediaStore.VOLUME_EXTERNAL` and `VOLUME_EXTERNAL_PRIMARY`: two names for the only storage.
const VOLUMES: &[&str] = &["external", "external_primary"];
/// The sounds of the device.
const INSIDE: &[&str] = &["internal"];

/// A row that an app has made, changes or deletes.
struct Chosen {
    id: i64,
    path: String,
    media_type: i64,
    is_download: bool,
    is_pending: bool,
    mime: String,
}

/// All addresses of a file. It is in the table of all files and in the one for its type.
fn addresses(volumes: &'static [&'static str], row: &Chosen) -> impl Iterator<Item = String> + use<> {
    let tables = [Some("file"), typed(row.media_type), row.is_download.then_some("downloads")];
    let id = row.id;
    volumes.iter().flat_map(move |volume| {
        tables.into_iter().flatten().map(move |table| format!("content://media/{volume}/{table}/{id}"))
    })
}

impl Media {
    /// The files that an address and a selection name.
    fn chosen(&self, env: &Env, uri: &Uri, query: &Query) -> Result<Vec<Chosen>, Thrown> {
        let (table, id) = target(uri).ok_or_else(|| Self::unknown(env, uri))?;
        if !has_files(table) {
            return Err(Self::fixed(env, uri));
        }
        let (mut condition, arguments) = self.condition(uri, table, id, query);
        if self.is_inside {
            // No app changes the sounds that came with the device.
            condition += " AND owner_package_name IS NOT NULL";
        }
        let columns = "_id, _data, media_type, is_download, is_pending, mime_type";
        let rows = self.sql(env, &format!("SELECT {columns} FROM {table}{condition}"), &arguments)?;
        let text = |v: &Value| v.to_text().text().into_owned();
        let one = |row: &Vec<Value>| Chosen {
            id: row[0].to_int(),
            path: text(&row[1]),
            media_type: row[2].to_int(),
            is_download: row[3].to_int() != 0,
            is_pending: row[4].to_int() != 0,
            mime: text(&row[5]),
        };
        Ok(rows.iter().map(one).collect())
    }

    /// The file with a number.
    fn numbered(&self, env: &Env, id: i64) -> Result<Vec<Chosen>, Thrown> {
        let uri = Uri::parse(&format!("content://media/external/file/{id}"));
        self.chosen(env, &uri, &Query::default())
    }

    /// Tells those who watch the files.
    fn tell(&self, env: &Env, rows: &[Chosen]) -> Result<(), Thrown> {
        let volumes = if self.is_inside { INSIDE } else { VOLUMES };
        // A file can stand here with its old and its new table.
        let all: BTreeSet<String> = rows.iter().flat_map(|row| addresses(volumes, row)).collect();
        for uri in all {
            crate::services::content::changed(env, Uri::object(env, &uri)?)?;
        }
        Ok(())
    }

    /// Albums, artists and genres come from the files, so nobody can write them.
    fn fixed(env: &Env, uri: &Uri) -> Thrown {
        let text = format!("Unknown or unsupported URL: {uri}");
        env.throw("java/lang/UnsupportedOperationException", &text)
    }

    /// The usual form of a path that an app names. New apps hear when it is outside of the volume, older ones get None.
    pub(super) fn path_in(&self, env: &Env, path: &str) -> Result<Option<String>, Thrown> {
        let found = place::path_in(self.is_inside, path);
        if found.is_some() || self.session.app.manifest.target_sdk < 30 {
            return Ok(found);
        }
        let volumes = place::volumes(self.is_inside);
        Err(env.throw_argument(&format!("Requested path {path} doesn't appear under [{volumes}]")))
    }

    /// Makes the folders of a path. One that exists is fine, and the file cannot be made if there is another reason.
    fn make_folders(env: &Env, folder: &str) {
        let mut full = STORAGE.to_owned();
        for part in folder.strip_prefix(STORAGE).unwrap_or_default().split('/').filter(|p| !p.is_empty()) {
            full = format!("{full}/{part}");
            let _ = env.disk(|os| os.mkdirat(AT_FDCWD, &full, 0o770));
        }
    }

    /// If a new file may lie beside another one, which an app names when it edits a picture. The folder of that one is right
    /// for the same kind of file, also when it is not a usual one.
    fn is_beside(&self, env: &Env, near: Option<&Uri>, wish: &str, mime: &str) -> Result<bool, Thrown> {
        let Some((_, Some(id))) = near.and_then(target) else { return Ok(false) };
        let sql = "SELECT relative_path, media_type FROM files WHERE _id = ?";
        let rows = self.sql(env, sql, &[Value::Int(id)])?;
        Ok(rows.first().is_some_and(|row| {
            let folder = row[0].to_text().text().trim_matches('/').to_owned();
            folder.eq_ignore_ascii_case(wish) && row[1].to_int() == schema::media_type(mime)
        }))
    }

    /// The folder on the device for a path in the storage. Makes it when it is not there.
    fn folder(
        &self,
        env: &Env,
        uri: &Uri,
        near: Option<&Uri>,
        wish: &str,
        mime: &str,
    ) -> Result<String, Thrown> {
        let wish = wish.trim_matches('/');
        if wish.split('/').any(|p| p == "..") {
            return Err(env.throw_argument(&format!("the path {wish} leaves the storage")));
        }
        let rules = Rules::of(target(uri).map_or("files", |(table, _)| table));
        if !rules.allows(wish, mime, self.session.app.package()) && !self.is_beside(env, near, wish, mime)? {
            let top = wish.split('/').next().unwrap_or_default();
            let text = format!(
                "Primary directory {top} not allowed for {uri}; allowed directories are [{}]",
                rules.folders.join(", ")
            );
            return Err(env.throw_argument(&text));
        }
        let full = place::straight(&format!("{STORAGE}/{wish}"));
        Self::make_folders(env, &full);
        Ok(full)
    }

    /// Refuses a type that does not belong into a table.
    fn check_mime(env: &Env, uri: &Uri, rules: Rules, mime: &str) -> Result<(), Thrown> {
        if rules.takes(mime) {
            return Ok(());
        }
        let kind = rules.kind;
        let text =
            format!("MIME type {mime} cannot be inserted into {uri}; expected MIME type under {kind}/*");
        Err(env.throw_argument(&text))
    }

    /// Makes an empty file for a new row and gives its path.
    fn new_file(
        &self,
        env: &Env,
        uri: &Uri,
        table: &str,
        values: &Row,
        near: Option<&Uri>,
    ) -> Result<String, Thrown> {
        if self.is_inside {
            let text = "Writing to internal storage is not supported.";
            return Err(env.throw("java/lang/UnsupportedOperationException", text));
        }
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
        Self::check_mime(env, uri, rules, &mime)?;
        let wish = text_of(values, "relative_path").unwrap_or_else(|| rules.usual.to_owned());
        let folder = self.folder(env, uri, near, &wish, &mime)?;
        // A file of an unknown type keeps the name that it has.
        create(env, &folder, if mime == "application/octet-stream" { "" } else { &mime }, &name)
    }

    /// Gives a file the type that the app wants, and the path: the whole one in `path`, or a folder and a name.
    fn place(
        &self,
        env: &Env,
        uri: &Uri,
        row: &Chosen,
        values: &Row,
        path: Option<&str>,
    ) -> Result<(), Thrown> {
        let given = text_of(values, "mime_type").filter(|mime| !mime.is_empty());
        if let Some(mime) = &given {
            Self::check_mime(env, uri, Rules::of(target(uri).map_or("files", |t| t.0)), mime)?;
        }
        let mime = given.as_deref().unwrap_or(&row.mime);
        let (old_folder, old_name) = row.path.rsplit_once('/').unwrap_or_default();
        let to = if let Some(path) = path {
            path.to_owned()
        } else {
            let folder = match text_of(values, "relative_path") {
                Some(wish) => self.folder(env, uri, None, &wish, mime)?,
                None => old_folder.to_owned(),
            };
            let name = match text_of(values, "_display_name") {
                Some(name) if name != old_name => full_name(env, mime, &name)?,
                _ if given.is_some() => full_name(env, mime, old_name)?,
                _ => old_name.to_owned(),
            };
            if folder == old_folder && name == old_name {
                row.path.clone()
            } else {
                format!("{folder}/{}", env.disk(|os| free_name(os, &folder, &name)))
            }
        };
        // Another path without a type can have an ending that says it.
        let mime = match (&given, path) {
            (None, Some(path)) if path != row.path => mime_of(env, path)?,
            _ => mime.to_owned(),
        };
        if to != row.path {
            self.move_file(env, row, &to)?;
        }
        let named = values.iter().find(|(name, _)| name == "media_type").map(|(_, value)| value.to_int());
        if named.is_some() || mime != row.mime {
            let kind = named.unwrap_or_else(|| schema::media_type(&mime));
            let sql = "UPDATE files SET mime_type = ?, media_type = ? WHERE _id = ?";
            self.sql(env, sql, &[Value::from(mime.as_str()), Value::Int(kind), Value::Int(row.id)])?;
            if kind != row.media_type {
                self.erase_thumbnails_of(env, row.id)?;
            }
        }
        Ok(())
    }

    fn move_file(&self, env: &Env, row: &Chosen, to: &str) -> Result<(), Thrown> {
        Self::make_folders(env, to.rsplit_once('/').map_or("", |(folder, _)| folder));
        match env.disk(|os| os.rename(&row.path, to)) {
            // The app can have announced a file that is not there yet.
            Ok(()) | Err(Errno::ENOENT) => {}
            Err(e) => {
                let text = format!("Failed to move {} to {to}: {}", row.path, e.message());
                return Err(env.throw_state(&text));
            }
        }
        let id = Value::Int(row.id);
        self.sql(env, "DELETE FROM files WHERE _data = ? AND _id <> ?", &[Value::from(to), id.clone()])?;
        let columns = place::columns(to);
        let names: Vec<String> = columns.iter().map(|(name, _)| format!("{name} = ?")).collect();
        let sql = format!("UPDATE files SET {} WHERE _id = {}", names.join(", "), row.id);
        let values: Vec<Value> = columns.into_iter().map(|(_, value)| value).collect();
        self.sql(env, &sql, &values)?;
        // A file without a title of its own has that of its name.
        let (old, new) = (Value::from(place::stem(&row.path)), Value::from(place::stem(to)));
        self.sql(env, "UPDATE files SET title = ? WHERE _id = ? AND title = ?", &[new, id, old]).map(drop)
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
                let file = Found { path: path.to_owned(), size: ABSENT, changed: now() };
                self.add(env, &file, &mime, Vec::new(), owner)?
            }
        };
        if !rules.kind.is_empty() && mime != named {
            let values = [Value::from(mime.as_str()), Value::Int(schema::media_type(&mime)), Value::Int(id)];
            self.sql(env, "UPDATE files SET mime_type = ?, media_type = ? WHERE _id = ?", &values)?;
        }
        Ok(id)
    }

    /// Adds a file. `near` is another one that the app names as related.
    pub(super) fn write_new(
        &self,
        env: &Env,
        uri: &Uri,
        values: &Row,
        near: Option<&Uri>,
    ) -> Result<Ref, Thrown> {
        if let Some(list) = list_of(uri) {
            return self.add_member(env, uri, list, values);
        }
        let (table, None) = target(uri).ok_or_else(|| Self::unknown(env, uri))? else {
            return Err(Self::unknown(env, uri));
        };
        if table == thumbs::TABLE {
            return self.add_thumbnail(env, uri, values);
        }
        if !has_files(table) {
            return Err(Self::fixed(env, uri));
        }
        let values = &with_file_name(table, values);
        let owner = Some(self.session.app.package());
        let id = match text_of(values, "_data") {
            Some(path) => {
                let Some(path) = self.path_in(env, &path)? else { return Ok(Ref::NULL) };
                self.row_at(env, table, &path, text_of(values, "mime_type"), owner)?
            }
            None => {
                let path = self.new_file(env, uri, table, values, near)?;
                self.row_at(env, table, &path, None, owner)?
            }
        };
        self.set(env, id, values)?;
        self.tell(env, &self.numbered(env, id)?)?;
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
        let (table, id) = target(uri).ok_or_else(|| Self::unknown(env, uri))?;
        if table == thumbs::TABLE {
            return self.change_thumbnails(env, uri, id, values, query);
        }
        let values = &with_file_name(table, values);
        let path = match text_of(values, "_data") {
            Some(path) => match self.path_in(env, &path)? {
                Some(path) => Some(path),
                None => return Ok(0),
            },
            None => None,
        };
        // The command line can say who has made a file.
        let is_shell = super::super::is_from_shell();
        let owner = values.iter().find(|(name, _)| is_shell && name == "owner_package_name");
        let mut changed = Vec::new();
        for row in self.chosen(env, uri, query)? {
            if let Some((_, owner)) = owner {
                let sql = "UPDATE files SET owner_package_name = ? WHERE _id = ?";
                self.sql(env, sql, &[owner.clone(), Value::Int(row.id)])?;
            }
            // The other facts of a complete file come from the file, so a wish for them changes nothing.
            let is_open = |name: &str| {
                schema::PLACES.contains(&name)
                    || schema::LASTING.contains(&name)
                    || row.is_pending && schema::WRITABLE.contains(&name)
                    || table == "playlists" && name == "title"
            };
            let wishes: Row = values.iter().filter(|(name, _)| is_open(name)).cloned().collect();
            if wishes.is_empty() && owner.is_none() {
                continue;
            }
            self.place(env, uri, &row, &wishes, path.as_deref())?;
            self.set(env, row.id, &wishes)?;
            let is_complete = |(name, value): &(String, Value)| name == "is_pending" && value.to_int() == 0;
            if row.is_pending && wishes.iter().any(is_complete) {
                self.read_again(env, row.id)?;
            }
            changed.push(row);
        }
        let count = changed.len() as i32;
        // With another path or type they have other addresses too.
        for id in changed.iter().map(|row| row.id).collect::<Vec<_>>() {
            changed.extend(self.numbered(env, id)?);
        }
        self.tell(env, &changed)?;
        Ok(count)
    }

    pub(super) fn erase(&self, env: &Env, uri: &Uri, query: &Query) -> Result<i32, Thrown> {
        if let (Some(list), Some((MEMBERS, member))) = (list_of(uri), target(uri)) {
            return self.remove_members(env, uri, list, member, query);
        }
        if let Some((thumbs::TABLE, id)) = target(uri) {
            return self.erase_thumbnails(env, uri, id, query);
        }
        let rows = self.chosen(env, uri, query)?;
        for row in &rows {
            // The row of a file that is gone already goes too.
            let _ = env.disk(|os| os.unlinkat(AT_FDCWD, row.path.as_bytes(), 0));
            for sql in ["DELETE FROM files WHERE _id = ?", "DELETE FROM members WHERE playlist_id = ?"] {
                self.sql(env, sql, &[Value::Int(row.id)])?;
            }
            self.erase_thumbnails_of(env, row.id)?;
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
            is_pending: false,
            mime: String::new(),
        };
        let photo: Vec<String> = addresses(VOLUMES, &row(schema::IMAGE, true)).collect();
        assert_eq!(photo.len(), 6);
        assert!(photo.contains(&"content://media/external/images/media/7".into()));
        assert!(photo.contains(&"content://media/external_primary/downloads/7".into()));
        assert_eq!(addresses(VOLUMES, &row(0, false)).count(), 2);
        let own: Vec<String> = addresses(INSIDE, &row(schema::AUDIO, false)).collect();
        assert_eq!(own, ["content://media/internal/file/7", "content://media/internal/audio/media/7"]);
    }
}
