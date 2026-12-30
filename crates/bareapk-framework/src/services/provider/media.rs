//! `MediaStore`: the pictures, videos, sounds and other files of the shared storage as tables.
//!
//! The rows are kept in a database in the profile, so a file has the same number each time. Before a question is answered,
//! the database is compared with the files.

mod schema;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bareapk_os::abi::AT_FDCWD;
use bareapk_os::{Fd, Os};
use bareapk_sql::{Connection, Value};
use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::Mutex;

use super::documents::{STORAGE, create, mime_of, open_flags};
use super::{Provider, Query, Uri};
use crate::files;
use crate::java;
use crate::session::Session;

/// A second question within this time gets the same rows.
const FRESH: Duration = Duration::from_millis(1500);
/// A shared folder of the host can have any size.
const MOST_FILES: usize = 50_000;
/// As much of a picture as has its size in most files.
const HEAD: usize = 256 << 10;

pub(super) struct Media {
    session: Arc<Session>,
    base: Mutex<Connection>,
    compared: Mutex<Option<Instant>>,
}

/// A file that was found.
struct Found {
    path: String,
    size: i64,
    changed: i64,
}

/// Collects the files below a folder. Hidden folders and those with a file `.nomedia` are left out, as on a phone.
fn walk(os: &Os, folder: &str, out: &mut Vec<Found>) {
    let names = files::list(os, folder);
    if names.iter().any(|n| n == ".nomedia") {
        return;
    }
    for name in names.iter().filter(|n| !n.starts_with('.')) {
        let path = format!("{folder}/{name}");
        if out.len() >= MOST_FILES || path == format!("{STORAGE}/Android") {
            continue;
        }
        match os.stat(&path) {
            Ok(stat) if stat.is_dir() => walk(os, &path, out),
            Ok(stat) => out.push(Found { path, size: stat.size, changed: stat.mtime.sec }),
            Err(_) => {}
        }
    }
}

/// The table for an address, and the number of the row that it names.
fn target(uri: &Uri) -> Option<(&'static str, Option<i64>)> {
    let parts = uri.parts();
    let number = |text: &str| text.parse::<i64>().ok();
    Some(match parts.get(1..)? {
        ["images", "media"] => ("images", None),
        ["images", "media", id] => ("images", Some(number(id)?)),
        ["images" | "video", "thumbnails", ..] => ("thumbnails", None),
        ["video", "media"] => ("video", None),
        ["video", "media", id] => ("video", Some(number(id)?)),
        ["audio", "media"] => ("audio", None),
        ["audio", "media", id] => ("audio", Some(number(id)?)),
        ["audio", "albums"] => ("albums", None),
        ["audio", "albums", id] => ("albums", Some(number(id)?)),
        ["audio", "artists"] => ("artists", None),
        ["audio", "artists", id] => ("artists", Some(number(id)?)),
        ["audio", "genres" | "playlists", ..] => ("lists", None),
        ["file" | "object"] => ("files", None),
        ["file" | "object", id] => ("files", Some(number(id)?)),
        ["downloads"] => ("downloads", None),
        ["downloads", id] => ("downloads", Some(number(id)?)),
        _ => return None,
    })
}

/// Folder for new files of a table.
fn default_folder(table: &str) -> &'static str {
    match table {
        "images" => "Pictures",
        "video" => "Movies",
        "audio" => "Music",
        "downloads" => "Download",
        _ => "Documents",
    }
}

fn failed(env: &Env, error: bareapk_sql::Error) -> Thrown {
    env.throw("java/lang/IllegalArgumentException", &format!("the media table refuses: {}", error.message))
}

/// `ContentValues` as names and values.
fn values_of(env: &Env, values: Ref) -> Result<Vec<(String, Value)>, Thrown> {
    let mut out = Vec::new();
    if values.is_null() {
        return Ok(out);
    }
    let keys: Ref = env.call(values, "keySet", "()Ljava/util/Set;", ())?;
    let keys = env.new_object("java/util/ArrayList", "(Ljava/util/Collection;)V", (keys,))?;
    java::for_each(env, keys, |key| {
        let value: Ref = env.call(values, "get", "(Ljava/lang/String;)Ljava/lang/Object;", (key,))?;
        let text = java::string(env, value)?;
        let value = match text {
            None => Value::Null,
            Some(t) if t == "true" || t == "false" => Value::Int(i64::from(t == "true")),
            Some(t) => t.parse().map_or_else(|_| Value::from(t.as_str()), Value::Int),
        };
        out.push((env.string(key)?.to_lowercase(), value));
        Ok(())
    })?;
    Ok(out)
}

fn text_value<'a>(values: &'a [(String, Value)], name: &str) -> Option<std::borrow::Cow<'a, str>> {
    let value = &values.iter().find(|(n, _)| n == name)?.1;
    (!matches!(value, Value::Null)).then(|| value.to_text().text().into_owned().into())
}

impl Media {
    pub fn new(env: &Env, session: &Arc<Session>) -> Result<Self, Thrown> {
        let file = session.options.profile.join("media.db");
        let open = |path: &str| -> bareapk_sql::Result<Connection> {
            let mut base = Connection::open(path)?;
            base.execute(schema::TABLES)?;
            Ok(base)
        };
        // A damaged file loses only the numbers of the rows.
        let base = open(&file.to_string_lossy()).or_else(|_| open(":memory:")).map_err(|e| failed(env, e))?;
        Ok(Self { session: session.clone(), base: Mutex::new(base), compared: Mutex::default() })
    }

    fn sql(&self, env: &Env, sql: &str, values: &[Value]) -> Result<Vec<Vec<Value>>, Thrown> {
        let result = self.base.lock().query(sql, values);
        result.map_err(|e| failed(env, e))
    }

    /// Brings the rows in line with the files.
    fn compare(&self, env: &Env, always: bool) -> Result<(), Thrown> {
        let fresh = |at: &Instant| at.elapsed() < FRESH;
        if !always && self.compared.lock().as_ref().is_some_and(fresh) {
            return Ok(());
        }
        let os = env.vm().os().clone();
        let mut found = Vec::new();
        env.blocking(|| walk(&os, STORAGE, &mut found));
        let mut known: HashMap<String, (i64, i64, i64)> = HashMap::new();
        for row in self.sql(env, "SELECT _data, _id, _size, date_modified FROM files", &[])? {
            let path = row[0].to_text().text().into_owned();
            known.insert(path, (row[1].to_int(), row[2].to_int(), row[3].to_int()));
        }
        for file in &found {
            match known.remove(&file.path) {
                Some((_, size, changed)) if size == file.size && changed == file.changed => {}
                Some((id, ..)) => self.refresh(env, id, file)?,
                None => {
                    self.add(env, file, None)?;
                }
            }
        }
        for (id, ..) in known.into_values() {
            self.sql(env, "DELETE FROM files WHERE _id = ?", &[Value::Int(id)])?;
        }
        *self.compared.lock() = Some(Instant::now());
        Ok(())
    }

    fn refresh(&self, env: &Env, id: i64, file: &Found) -> Result<(), Thrown> {
        let (width, height) = self.size_of(env, &file.path);
        let sql = "UPDATE files SET _size = ?, date_modified = ?, width = ?, height = ? WHERE _id = ?";
        let values = [Value::Int(file.size), Value::Int(file.changed), width, height, Value::Int(id)];
        self.sql(env, sql, &values).map(|_| ())
    }

    fn size_of(&self, env: &Env, path: &str) -> (Value, Value) {
        let os = env.vm().os();
        let head = files::read_some(os, path, HEAD).unwrap_or_default();
        match bareapk_gfx::picture::inspect(&head) {
            Ok(info) => (Value::Int(info.width.into()), Value::Int(info.height.into())),
            Err(_) => (Value::Null, Value::Null),
        }
    }

    /// Adds a row for a file and gives its number.
    fn add(&self, env: &Env, file: &Found, owner: Option<&str>) -> Result<i64, Thrown> {
        let mime = mime_of(env, &file.path)?;
        let kind = schema::media_type(&mime);
        let (width, height) =
            if kind == schema::IMAGE { self.size_of(env, &file.path) } else { (Value::Null, Value::Null) };
        let (folder, name) = file.path.rsplit_once('/').unwrap_or_default();
        let relative = folder.strip_prefix(STORAGE).unwrap_or(folder).trim_start_matches('/');
        let bucket = folder.rsplit('/').next().unwrap_or_default();
        let is_download = relative == "Download" || relative.starts_with("Download/");
        let sql = "INSERT INTO files (_data, _display_name, title, mime_type, media_type, _size, date_added, \
                   date_modified, datetaken, width, height, bucket_id, bucket_display_name, relative_path, \
                   is_download, owner_package_name, is_music, album) \
                   VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?7 * 1000, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?11)";
        let music = kind == schema::AUDIO && !["Ringtones", "Alarms", "Notifications"].contains(&bucket);
        let values = [
            Value::from(file.path.as_str()),
            Value::from(name),
            Value::from(name.rsplit_once('.').map_or(name, |(stem, _)| stem)),
            Value::from(mime.as_str()),
            Value::Int(kind),
            Value::Int(file.size),
            Value::Int(file.changed),
            width,
            height,
            Value::Int(java_hash(&folder.to_lowercase())),
            Value::from(bucket),
            Value::from(if relative.is_empty() { "/".to_owned() } else { format!("{relative}/") }.as_str()),
            Value::Int(is_download.into()),
            owner.map_or(Value::Null, Value::from),
            Value::Int(music.into()),
        ];
        let mut base = self.base.lock();
        let result = base.query(sql, &values);
        let id = base.last_insert_rowid();
        drop(base);
        result.map_err(|e| failed(env, e))?;
        if kind == schema::AUDIO {
            self.number_names(env, id)?;
        }
        Ok(id)
    }

    /// The condition that all questions of the app get: without the permission it sees only its own files.
    fn visible(&self) -> &'static str {
        const NAMES: [&str; 5] = [
            "READ_EXTERNAL_STORAGE",
            "READ_MEDIA_IMAGES",
            "READ_MEDIA_VIDEO",
            "READ_MEDIA_AUDIO",
            "MANAGE_EXTERNAL_STORAGE",
        ];
        let app = &self.session.app;
        let may = NAMES.iter().any(|n| app.has_permission(&format!("android.permission.{n}")));
        if may { "1" } else { "owner_package_name IS NOT NULL" }
    }

    /// The part of a statement from `WHERE` on, with its values.
    fn condition(&self, table: &str, id: Option<i64>, query: &Query) -> (String, Vec<Value>) {
        let mut out = String::from(" WHERE (");
        out += query.selection.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or("1");
        out += ")";
        if let Some(id) = id {
            out += &format!(" AND _id = {id}");
        }
        if !["albums", "artists", "lists", "thumbnails"].contains(&table) {
            // It stands in front, because old apps close the bracket of the selection to add a `GROUP BY`.
            out = out.replacen(" WHERE (", &format!(" WHERE {} AND (", self.visible()), 1);
        }
        (out, query.arguments.iter().map(|a| Value::from(a.as_str())).collect())
    }

    fn uri_of(env: &Env, uri: &Uri, table: &str, id: i64) -> Result<Ref, Thrown> {
        let volume = uri.path.first().map_or("external", String::as_str);
        let kind = match table {
            "images" => "images/media",
            "video" => "video/media",
            "audio" => "audio/media",
            "downloads" => "downloads",
            _ => "file",
        };
        Uri::object(env, &format!("content://media/{volume}/{kind}/{id}"))
    }

    fn path_of(&self, env: &Env, uri: &Uri) -> Result<Option<String>, Thrown> {
        let Some((_, Some(id))) = target(uri) else { return Ok(None) };
        let rows = self.sql(env, "SELECT _data FROM files WHERE _id = ?", &[Value::Int(id)])?;
        Ok(rows.first().map(|r| r[0].to_text().text().into_owned()))
    }

    fn unknown(env: &Env, uri: &Uri) -> Thrown {
        env.throw_argument(&format!("Unknown URI {uri}"))
    }

    /// Adds the file with a path, or finds its row.
    fn row_for(&self, env: &Env, path: &str, owner: Option<&str>) -> Result<Option<i64>, Thrown> {
        let rows = self.sql(env, "SELECT _id FROM files WHERE _data = ?", &[Value::from(path)])?;
        if let Some(row) = rows.first() {
            return Ok(Some(row[0].to_int()));
        }
        let Ok(stat) = env.vm().os().stat(path) else { return Ok(None) };
        let file = Found { path: path.to_owned(), size: stat.size, changed: stat.mtime.sec };
        self.add(env, &file, owner).map(Some)
    }

    /// Sets the columns that an app may change.
    fn set(&self, env: &Env, id: i64, values: &[(String, Value)]) -> Result<(), Thrown> {
        for (name, value) in values.iter().filter(|(n, _)| schema::WRITABLE.contains(&n.as_str())) {
            self.sql(
                env,
                &format!("UPDATE files SET {name} = ? WHERE _id = ?"),
                &[value.clone(), Value::Int(id)],
            )?;
        }
        if values.iter().any(|(n, _)| n == "album" || n == "artist") {
            self.number_names(env, id)
        } else {
            Ok(())
        }
    }

    /// Gives the album and the artist of a sound their numbers, which come from the names.
    fn number_names(&self, env: &Env, id: i64) -> Result<(), Thrown> {
        let id = Value::Int(id);
        for row in
            self.sql(env, "SELECT album, artist FROM files WHERE _id = ?", std::slice::from_ref(&id))?
        {
            let number = |v: &Value| Value::Int(java_hash(&v.to_text().text()).unsigned_abs() as i64 + 1);
            let values = [number(&row[0]), number(&row[1]), id.clone()];
            self.sql(env, "UPDATE files SET album_id = ?, artist_id = ? WHERE _id = ?", &values)?;
        }
        Ok(())
    }
}

/// `String.hashCode`, from which the number of a folder is made.
fn java_hash(text: &str) -> i64 {
    i64::from(text.encode_utf16().fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add(i32::from(c))))
}

/// A cursor with the rows of a statement.
fn cursor(env: &Env, names: &[String], rows: Vec<Vec<Value>>) -> Result<Ref, Thrown> {
    let array = env.new_string_array(names)?;
    let types = "([Ljava/lang/String;I)V";
    let cursor = env.new_object("android/database/MatrixCursor", types, (array, rows.len() as i32))?;
    for row in rows {
        let cells = java::array(env, "java/lang/Object", row, |value| match value {
            Value::Null => Ok(Ref::NULL),
            Value::Int(n) => env.call_static("java/lang/Long", "valueOf", "(J)Ljava/lang/Long;", (n,)),
            Value::Real(n) => env.call_static("java/lang/Double", "valueOf", "(D)Ljava/lang/Double;", (n,)),
            other => env.new_string(&other.to_text().text()),
        })?;
        env.call::<()>(cursor, "addRow", "([Ljava/lang/Object;)V", (cells,))?;
    }
    Ok(cursor)
}

impl Provider for Media {
    fn query(&self, env: &Env, uri: &Uri, query: &Query) -> Result<Ref, Thrown> {
        if uri.path.last().is_some_and(|p| p == "version") {
            return cursor(env, &["version".into()], vec![vec![Value::from(schema::VERSION)]]);
        }
        let (table, id) = target(uri).ok_or_else(|| Self::unknown(env, uri))?;
        self.compare(env, false)?;
        let columns = match &query.columns {
            Some(columns) if !columns.is_empty() => columns.join(", "),
            _ => "*".into(),
        };
        let (condition, values) = self.condition(table, id, query);
        let mut sql = format!("SELECT {columns} FROM {table}{condition}");
        if let Some(order) = query.order.as_deref().filter(|o| !o.trim().is_empty()) {
            sql += &format!(" ORDER BY {order}");
        }
        let limit = uri.parameters.iter().find(|(k, _)| k == "limit").and_then(|(_, v)| v.parse().ok());
        if let Some(limit) = query.limit.or(limit) {
            sql += &format!(" LIMIT {limit} OFFSET {}", query.offset.unwrap_or(0));
        }
        let result = {
            let mut base = self.base.lock();
            base.prepare(&sql).and_then(|mut statement| {
                let rows = base.rows(&mut statement, &values)?;
                Ok((statement.columns().iter().map(|c| c.name.clone()).collect::<Vec<_>>(), rows))
            })
        };
        let (names, rows) = result.map_err(|e| failed(env, e))?;
        cursor(env, &names, rows)
    }

    fn mime(&self, env: &Env, uri: &Uri) -> Result<Option<String>, Thrown> {
        let Some((table, id)) = target(uri) else { return Ok(None) };
        let Some(id) = id else {
            let kind = match table {
                "images" => "image",
                "video" => "video",
                "audio" => "audio",
                _ => return Ok(None),
            };
            return Ok(Some(format!("vnd.android.cursor.dir/{kind}")));
        };
        let rows = self.sql(env, "SELECT mime_type FROM files WHERE _id = ?", &[Value::Int(id)])?;
        Ok(rows.first().map(|r| r[0].to_text().text().into_owned()))
    }

    fn insert(&self, env: &Env, uri: &Uri, values: Ref) -> Result<Ref, Thrown> {
        let (table, None) = target(uri).ok_or_else(|| Self::unknown(env, uri))? else {
            return Err(Self::unknown(env, uri));
        };
        let values = values_of(env, values)?;
        let owner = Some(self.session.app.package());
        let path = match text_value(&values, "_data") {
            Some(path) => path.replacen("/sdcard/", &format!("{STORAGE}/"), 1),
            None => {
                let folder = text_value(&values, "relative_path");
                let folder = folder.as_deref().unwrap_or(default_folder(table)).trim_matches('/').to_owned();
                if folder.split('/').any(|p| p == "..") {
                    return Err(env.throw_argument(&format!("the path {folder} leaves the storage")));
                }
                let mut full = STORAGE.to_owned();
                for part in folder.split('/').filter(|p| !p.is_empty()) {
                    full = format!("{full}/{part}");
                    // A folder that exists is fine, and the file cannot be made if there is another reason.
                    let _ = env.vm().os().mkdirat(AT_FDCWD, &full, 0o770);
                }
                let mime = text_value(&values, "mime_type").unwrap_or_default().into_owned();
                let now = std::time::UNIX_EPOCH.elapsed().map_or(0, |t| t.as_millis());
                let name = text_value(&values, "_display_name").or_else(|| text_value(&values, "title"));
                create(env, &full, &mime, &name.map_or_else(|| now.to_string(), |n| n.into_owned()))?
            }
        };
        let Some(id) = self.row_for(env, &path, owner)? else { return Ok(Ref::NULL) };
        self.set(env, id, &values)?;
        let new = Self::uri_of(env, uri, table, id)?;
        crate::services::content::changed(env, new)?;
        Ok(new)
    }

    fn update(&self, env: &Env, uri: &Uri, values: Ref, query: &Query) -> Result<i32, Thrown> {
        let (table, id) = target(uri).ok_or_else(|| Self::unknown(env, uri))?;
        let values = values_of(env, values)?;
        let (condition, arguments) = self.condition(table, id, query);
        let rows = self.sql(env, &format!("SELECT _id, _data FROM {table}{condition}"), &arguments)?;
        for row in &rows {
            let (id, path) = (row[0].to_int(), row[1].to_text().text().into_owned());
            let (folder, name) = path.rsplit_once('/').unwrap_or_default();
            let folder = text_value(&values, "relative_path")
                .map_or_else(|| folder.to_owned(), |f| format!("{STORAGE}/{}", f.trim_matches('/')));
            let name =
                text_value(&values, "_display_name").map_or_else(|| name.to_owned(), |n| n.into_owned());
            let to = format!("{folder}/{}", name.replace('/', "_"));
            if to != path && !to.split('/').any(|p| p == "..") && env.vm().os().rename(&path, &to).is_ok() {
                self.sql(env, "DELETE FROM files WHERE _data = ?", &[Value::from(to.as_str())])?;
                let sql = "UPDATE files SET _data = ?, _display_name = ?, relative_path = ? WHERE _id = ?";
                let relative = format!("{}/", folder[STORAGE.len()..].trim_matches('/'));
                let new =
                    [Value::from(to.as_str()), Value::from(name.as_str()), Value::from(relative.as_str())];
                self.sql(env, sql, &[&new[..], &[Value::Int(id)]].concat())?;
            }
            self.set(env, id, &values)?;
        }
        if !rows.is_empty() {
            crate::services::content::changed(env, Uri::object(env, &uri.text)?)?;
        }
        Ok(rows.len() as i32)
    }

    fn delete(&self, env: &Env, uri: &Uri, query: &Query) -> Result<i32, Thrown> {
        let (table, id) = target(uri).ok_or_else(|| Self::unknown(env, uri))?;
        let (condition, arguments) = self.condition(table, id, query);
        let rows = self.sql(env, &format!("SELECT _id, _data FROM {table}{condition}"), &arguments)?;
        for row in &rows {
            // The row of a file that is gone already goes too.
            let _ = env.vm().os().unlinkat(AT_FDCWD, row[1].to_text().text().as_bytes(), 0);
            self.sql(env, "DELETE FROM files WHERE _id = ?", &[row[0].clone()])?;
        }
        if !rows.is_empty() {
            crate::services::content::changed(env, Uri::object(env, &uri.text)?)?;
        }
        Ok(rows.len() as i32)
    }

    fn open(&self, env: &Env, uri: &Uri, mode: &str) -> Result<Fd, Thrown> {
        let missing = || env.throw("java/io/FileNotFoundException", &format!("No item at {uri}"));
        let path = self.path_of(env, uri)?.ok_or_else(missing)?;
        *self.compared.lock() = None;
        env.vm().os().open(&path, open_flags(mode), 0o660).map_err(|_| missing())
    }

    fn call(&self, env: &Env, method: &str, argument: Option<String>, _extras: Ref) -> Result<Ref, Thrown> {
        let out = env.new_object("android/os/Bundle", "()V", ())?;
        let put_text = |key: &str, value: &str| {
            let (key, value) = (env.new_string(key)?, env.new_string(value)?);
            env.call::<()>(out, "putString", "(Ljava/lang/String;Ljava/lang/String;)V", (key, value))
        };
        match method {
            "get_version" => put_text("android.intent.extra.TEXT", schema::VERSION)?,
            "get_generation" => {
                let rows = self.sql(env, "SELECT coalesce(max(_id), 0) FROM files", &[])?;
                let key = env.new_string("android.intent.extra.INDEX")?;
                env.call::<()>(out, "putLong", "(Ljava/lang/String;J)V", (key, rows[0][0].to_int()))?;
            }
            "scan_volume" => self.compare(env, true)?,
            "scan_file" => {
                let path = argument.unwrap_or_default().replacen("/sdcard/", &format!("{STORAGE}/"), 1);
                if let Some(id) = self.row_for(env, &path, None)? {
                    let uri = Uri::object(env, &format!("content://media/external_primary/file/{id}"))?;
                    let key = env.new_string("android.intent.extra.STREAM")?;
                    let types = "(Ljava/lang/String;Landroid/os/Parcelable;)V";
                    env.call::<()>(out, "putParcelable", types, (key, uri))?;
                }
            }
            _ => env.vm().note_missing(&format!("media provider, method {method}")),
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_tables() {
        let of = |text: &str| target(&Uri::parse(text));
        assert_eq!(of("content://media/external/images/media"), Some(("images", None)));
        assert_eq!(of("content://media/external_primary/audio/media/12"), Some(("audio", Some(12))));
        assert_eq!(of("content://media/external/file/x"), None);
        assert_eq!(of("content://media"), None);
    }

    #[test]
    fn numbers_folders_as_java_does() {
        assert_eq!(java_hash("/storage/emulated/0/dcim/camera"), -1_739_773_001);
        assert_eq!(java_hash(""), 0);
    }

    #[test]
    fn tables_answer() {
        let mut base = Connection::open(":memory:").unwrap();
        base.execute(schema::TABLES).unwrap();
        base.execute(schema::TABLES).unwrap();
        base.execute(
            "INSERT INTO files (_data, media_type, title, album_id, artist_id, is_music) VALUES
             ('/a.mp3', 2, 'a', 5, 6, 1), ('/b.mp3', 2, 'b', 5, 6, 1), ('/c.png', 1, 'c', 7, NULL, 0)",
        )
        .unwrap();
        let count = |base: &mut Connection, table: &str| {
            base.query(&format!("SELECT count(*) FROM {table}"), &[]).unwrap()[0][0].to_int()
        };
        assert_eq!(
            ["files", "images", "audio", "video", "albums", "artists"].map(|t| count(&mut base, t)),
            [3, 1, 2, 0, 1, 1]
        );
        for column in schema::WRITABLE {
            base.query(&format!("SELECT {column} FROM files"), &[]).unwrap();
        }
    }
}
