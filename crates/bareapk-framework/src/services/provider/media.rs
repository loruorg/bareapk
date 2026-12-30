//! `MediaStore`: the pictures, videos, sounds and other files of the shared storage as tables.
//!
//! The rows are kept in a database in the profile, so a file has the same number each time. Before a question is answered,
//! the database is compared with the files.

mod facts;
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
use super::rows::{answer, cursor, failed, text_of, values_of};
use super::{Provider, Query, Uri};
use crate::files;
use crate::launch::COMPUTER;
use crate::session::Session;
use facts::Facts;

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
    /// Who compares the rows with the files. Others wait for the result.
    comparing: Mutex<()>,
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
        ["audio", "albums" | "albumart"] => ("albums", None),
        ["audio", "albums" | "albumart", id] => ("albums", Some(number(id)?)),
        ["audio", "artists"] => ("artists", None),
        ["audio", "artists", id] => ("artists", Some(number(id)?)),
        ["audio", "genres"] => ("genres", None),
        ["audio", "genres", id] => ("genres", Some(number(id)?)),
        // Rows that belong to another one, see `owner_of`.
        ["audio", "media", id, "genres"] => number(id).map(|_| ("genres", None))?,
        ["audio", "genres", id, "members"] => number(id).map(|_| ("audio", None))?,
        ["audio", "artists", id, "albums"] => number(id).map(|_| ("albums", None))?,
        ["audio", "playlists", ..] => ("lists", None),
        ["file" | "object"] => ("files", None),
        ["file" | "object", id] => ("files", Some(number(id)?)),
        ["downloads"] => ("downloads", None),
        ["downloads", id] => ("downloads", Some(number(id)?)),
        _ => return None,
    })
}

/// What an address says about the rows beyond its table: those that belong to another one.
fn owner_of(uri: &Uri) -> Option<String> {
    let parts = uri.parts();
    let number = |text: &str| text.parse::<i64>().ok();
    Some(match parts.get(1..)? {
        ["audio", "genres", id, "members"] => format!("genre_id = {}", number(id)?),
        ["audio", "media", id, "genres"] => {
            format!("_id = (SELECT genre_id FROM files WHERE files._id = {})", number(id)?)
        }
        ["audio", "artists", id, "albums"] => {
            format!("_id IN (SELECT album_id FROM files WHERE files.artist_id = {})", number(id)?)
        }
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

impl Media {
    pub fn new(env: &Env, session: &Arc<Session>) -> Result<Self, Thrown> {
        let file = session.options.profile.join("media.db");
        let open = |path: &str| -> bareapk_sql::Result<Connection> {
            let mut base = Connection::open(path)?;
            let mut number =
                |sql: &str| -> bareapk_sql::Result<i64> { Ok(base.query(sql, &[])?[0][0].to_int()) };
            if number("PRAGMA user_version")? < schema::LAYOUT {
                if number("SELECT count(*) FROM sqlite_master WHERE name = 'files'")? > 0 {
                    base.execute(schema::UPGRADE)?;
                }
                base.execute(&format!("PRAGMA user_version = {}", schema::LAYOUT))?;
            }
            base.execute(schema::TABLES)?;
            Ok(base)
        };
        // A damaged file loses only the numbers of the rows.
        let base =
            open(&file.to_string_lossy()).or_else(|_| open(":memory:")).map_err(|e| failed(env, &e))?;
        Ok(Self {
            session: session.clone(),
            base: Mutex::new(base),
            compared: Mutex::default(),
            comparing: Mutex::default(),
        })
    }

    fn sql(&self, env: &Env, sql: &str, values: &[Value]) -> Result<Vec<Vec<Value>>, Thrown> {
        let result = self.base.lock().query(sql, values);
        result.map_err(|e| failed(env, &e))
    }

    /// Brings the rows in line with the files.
    fn compare(&self, env: &Env, always: bool) -> Result<(), Thrown> {
        let is_fresh = || self.compared.lock().is_some_and(|at| at.elapsed() < FRESH);
        if !always && is_fresh() {
            return Ok(());
        }
        let _turn = env.blocking(|| self.comparing.lock());
        if !always && is_fresh() {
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
        let mut news = Vec::new();
        for file in &found {
            let id = match known.remove(&file.path) {
                Some((_, size, changed)) if size == file.size && changed == file.changed => continue,
                other => other.map(|(id, ..)| id),
            };
            news.push((file, id, mime_of(env, &file.path)?));
        }
        let kinds: Vec<_> =
            news.iter().map(|(file, _, mime)| (file.path.as_str(), schema::media_type(mime))).collect();
        let facts = env.blocking(|| facts::read_all(&os, &kinds));
        // One write to the disk for all of them.
        let many = news.len() > 1;
        if many {
            self.sql(env, "BEGIN", &[])?;
        }
        let done = news.into_iter().zip(facts).try_for_each(|((file, id, mime), facts)| match id {
            Some(id) => self.refresh(env, id, file, facts),
            None => {
                let owner = self.owner_by_place(&file.path);
                self.add(env, file, &mime, facts, owner).map(|_| ())
            }
        });
        if many {
            self.sql(env, "COMMIT", &[])?;
        }
        done?;
        for (id, ..) in known.into_values() {
            self.sql(env, "DELETE FROM files WHERE _id = ?", &[Value::Int(id)])?;
        }
        *self.compared.lock() = Some(Instant::now());
        Ok(())
    }

    /// Who has made a file that nobody told about. The user has put files into the folder of the computer. All others are from
    /// the app, which sees them without a permission.
    fn owner_by_place(&self, path: &str) -> Option<&str> {
        (!path.starts_with(COMPUTER)).then(|| self.session.app.package())
    }

    fn refresh(&self, env: &Env, id: i64, file: &Found, facts: Facts) -> Result<(), Thrown> {
        let (width, height) = self.size_of(env, &file.path);
        let sql = "UPDATE files SET _size = ?, date_modified = ?, width = ?, height = ? WHERE _id = ?";
        let values = [Value::Int(file.size), Value::Int(file.changed), width, height, Value::Int(id)];
        self.sql(env, sql, &values)?;
        self.describe(env, id, facts)
    }

    /// Writes what a sound or a film says about itself.
    fn describe(&self, env: &Env, id: i64, facts: Facts) -> Result<(), Thrown> {
        if facts.is_empty() {
            return Ok(());
        }
        let columns: Vec<_> = facts.iter().map(|(name, _)| format!("{name} = ?")).collect();
        let sql = format!("UPDATE files SET {} WHERE _id = ?", columns.join(", "));
        let values: Vec<_> = facts.into_iter().map(|(_, value)| value).chain([Value::Int(id)]).collect();
        self.sql(env, &sql, &values)?;
        self.number_names(env, id)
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
    fn add(
        &self,
        env: &Env,
        file: &Found,
        mime: &str,
        facts: Facts,
        owner: Option<&str>,
    ) -> Result<i64, Thrown> {
        let kind = schema::media_type(mime);
        let (width, height) =
            if kind == schema::IMAGE { self.size_of(env, &file.path) } else { (Value::Null, Value::Null) };
        let (folder, name) = file.path.rsplit_once('/').unwrap_or_default();
        let relative = folder.strip_prefix(STORAGE).unwrap_or(folder).trim_start_matches('/');
        let bucket = folder.rsplit('/').next().unwrap_or_default();
        let is_download = relative == "Download" || relative.starts_with("Download/");
        let sql = "INSERT INTO files (_data, _display_name, title, mime_type, media_type, _size, date_added, \
                   date_modified, datetaken, width, height, bucket_id, bucket_display_name, relative_path, \
                   is_download, owner_package_name) \
                   VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?7 * 1000, ?8, ?9, ?10, ?11, ?12, ?13, ?14)";
        let values = [
            Value::from(file.path.as_str()),
            Value::from(name),
            Value::from(name.rsplit_once('.').map_or(name, |(stem, _)| stem)),
            Value::from(mime),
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
        ];
        let mut base = self.base.lock();
        let result = base.query(sql, &values);
        let id = base.last_insert_rowid();
        drop(base);
        result.map_err(|e| failed(env, &e))?;
        self.describe(env, id, facts)?;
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
    fn condition(&self, uri: &Uri, table: &str, id: Option<i64>, query: &Query) -> (String, Vec<Value>) {
        let mut out = String::from(" WHERE (");
        out += query.selection.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or("1");
        out += ")";
        if let Some(id) = id {
            out += &format!(" AND _id = {id}");
        }
        if let Some(owner) = owner_of(uri) {
            out += &format!(" AND {owner}");
        }
        if uri.path.first().is_some_and(|volume| volume == "internal") {
            // A phone has its own sounds there. This one has none.
            out += " AND 0";
        }
        if !["albums", "artists", "genres", "lists", "thumbnails"].contains(&table) {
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
        let mime = mime_of(env, path)?;
        let kind = [(path, schema::media_type(&mime))];
        let facts = env.blocking(|| facts::read_all(env.vm().os(), &kind)).pop().unwrap_or_default();
        self.add(env, &file, &mime, facts, owner).map(Some)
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
        if values.iter().any(|(n, _)| ["album", "artist", "relative_path"].contains(&n.as_str())) {
            self.number_names(env, id)
        } else {
            Ok(())
        }
    }

    /// Gives the album, the artist and the genre of a sound their numbers, which come from the names. Albums with the same name
    /// are the same one only when they have the same artist, or lie in the same folder.
    fn number_names(&self, env: &Env, id: i64) -> Result<(), Thrown> {
        let id = Value::Int(id);
        let sql = "SELECT album || char(10) || coalesce(album_artist, relative_path, ''), artist, genre \
                   FROM files WHERE _id = ?";
        for row in self.sql(env, sql, std::slice::from_ref(&id))? {
            let number = |v: &Value| match v {
                Value::Null => Value::Null,
                v => Value::Int(java_hash(&v.to_text().text()).unsigned_abs() as i64 + 1),
            };
            let values = [number(&row[0]), number(&row[1]), number(&row[2]), id.clone()];
            let sql = "UPDATE files SET album_id = ?, artist_id = ?, genre_id = ? WHERE _id = ?";
            self.sql(env, sql, &values)?;
        }
        Ok(())
    }

    /// The cover of an album, which is that of the first song that has one.
    fn album_cover(&self, env: &Env, album: i64) -> Result<Option<Vec<u8>>, Thrown> {
        const MOST: &str = "SELECT _data FROM audio WHERE album_id = ? ORDER BY track, _id LIMIT 10";
        let songs = self.sql(env, MOST, &[Value::Int(album)])?;
        let os = env.vm().os().clone();
        Ok(env.blocking(|| songs.iter().find_map(|song| facts::cover(&os, &song[0].to_text().text()))))
    }
}

/// `String.hashCode`, from which the number of a folder is made.
fn java_hash(text: &str) -> i64 {
    i64::from(text.encode_utf16().fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add(i32::from(c))))
}

impl Provider for Media {
    fn query(&self, env: &Env, uri: &Uri, query: &Query) -> Result<Ref, Thrown> {
        if uri.path.last().is_some_and(|p| p == "version") {
            return cursor(env, &["version".into()], vec![vec![Value::from(schema::VERSION)]]);
        }
        let (table, id) = target(uri).ok_or_else(|| Self::unknown(env, uri))?;
        self.compare(env, false)?;
        let (condition, values) = self.condition(uri, table, id, query);
        let limit = uri.parameters.iter().find(|(k, _)| k == "limit").and_then(|(_, v)| v.parse().ok());
        let query = Query { limit: query.limit.or(limit), ..query.clone() };
        answer(env, &self.base, table, &condition, &values, &query)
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
        if uri.path.iter().any(|part| part == "albumart") {
            return Ok(Some("image/jpeg".into()));
        }
        let rows = self.sql(env, "SELECT mime_type FROM files WHERE _id = ?", &[Value::Int(id)])?;
        Ok(rows.first().map(|r| r[0].to_text().text().into_owned()))
    }

    fn insert(&self, env: &Env, uri: &Uri, values: Ref) -> Result<Ref, Thrown> {
        let (table, None) = target(uri).ok_or_else(|| Self::unknown(env, uri))? else {
            return Err(Self::unknown(env, uri));
        };
        let values = values_of(env, values)?;
        let owner = Some(self.session.app.package());
        let path = match text_of(&values, "_data") {
            Some(path) => path.replacen("/sdcard/", &format!("{STORAGE}/"), 1),
            None => {
                let folder = text_of(&values, "relative_path");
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
                let mime = text_of(&values, "mime_type").unwrap_or_default();
                let now = std::time::UNIX_EPOCH.elapsed().map_or(0, |t| t.as_millis());
                let name = text_of(&values, "_display_name").or_else(|| text_of(&values, "title"));
                create(env, &full, &mime, &name.unwrap_or_else(|| now.to_string()))?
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
        let (condition, arguments) = self.condition(uri, table, id, query);
        let rows = self.sql(env, &format!("SELECT _id, _data FROM {table}{condition}"), &arguments)?;
        for row in &rows {
            let (id, path) = (row[0].to_int(), row[1].to_text().text().into_owned());
            let (folder, name) = path.rsplit_once('/').unwrap_or_default();
            let folder = text_of(&values, "relative_path")
                .map_or_else(|| folder.to_owned(), |f| format!("{STORAGE}/{}", f.trim_matches('/')));
            let name = text_of(&values, "_display_name").unwrap_or_else(|| name.to_owned());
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
        let (condition, arguments) = self.condition(uri, table, id, query);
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
        // `content://media/external/audio/albumart/12`, which older apps make themselves.
        if let ["audio", "albumart", id] = uri.parts().get(1..).unwrap_or_default() {
            let album: i64 = id.parse().map_err(|_| missing())?;
            let cover = self.album_cover(env, album)?.ok_or_else(missing)?;
            return files::unnamed(env.vm().os(), &cover).map_err(|_| missing());
        }
        let path = self.path_of(env, uri)?.ok_or_else(missing)?;
        *self.compared.lock() = None;
        env.vm().os().open(&path, open_flags(mode), 0o660).map_err(|_| missing())
    }

    /// Pictures for sounds, albums and films.
    fn open_as(&self, env: &Env, uri: &Uri, mime: &str) -> Result<Option<Fd>, Thrown> {
        if !mime.starts_with("image/") {
            return Ok(None);
        }
        let picture = match target(uri) {
            Some(("albums", Some(id))) => self.album_cover(env, id)?,
            Some(("audio" | "video" | "files" | "downloads", Some(_))) => {
                let Some(path) = self.path_of(env, uri)? else { return Ok(None) };
                let os = env.vm().os().clone();
                match schema::media_type(&mime_of(env, &path)?) {
                    schema::AUDIO => env.blocking(|| facts::cover(&os, &path)),
                    schema::VIDEO => env.blocking(|| facts::still(&os, &path)),
                    _ => return Ok(None),
                }
            }
            _ => return Ok(None),
        };
        let missing = || env.throw("java/io/FileNotFoundException", &format!("No picture for {uri}"));
        files::unnamed(env.vm().os(), &picture.ok_or_else(missing)?).map(Some).map_err(|_| missing())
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
                if let Some(id) = self.row_for(env, &path, self.owner_by_place(&path))? {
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
        assert_eq!(of("content://media/external/audio/albumart/3"), Some(("albums", Some(3))));
        assert_eq!(of("content://media"), None);
        assert_eq!(of("content://media/external/audio/genres/7/members"), Some(("audio", None)));
        let owner = |text: &str| owner_of(&Uri::parse(text));
        assert_eq!(owner("content://media/external/audio/genres/7/members").as_deref(), Some("genre_id = 7"));
        assert_eq!(owner("content://media/external/audio/genres/7"), None);
        assert_eq!(of("content://media/external/audio/artists/1 OR 1/albums"), None);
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
