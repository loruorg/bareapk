//! `MediaStore`: the pictures, videos, sounds and other files of the shared storage as tables.
//!
//! The rows are kept in a database in the profile, so a file has the same number each time. Before a question is answered,
//! the database is compared with the files.

mod base;
mod facts;
mod place;
mod schema;

use std::sync::Arc;

use bareapk_os::Fd;
use bareapk_os::abi::AT_FDCWD;
use bareapk_sql::Value;
use bareapk_vm::{Env, Ref, Thrown};

use super::documents::{STORAGE, create, free_name, full_name, mime_of, open_flags};
use super::rows::{Row, answer, cursor, text_of, values_of};
use super::{Provider, Query, Uri};
use crate::session::Session;
use base::Base;
use place::Rules;

/// From this version on, an app cannot put a file where its type does not belong.
const STRICT_FROM: i32 = 29;

pub(super) struct Media(Arc<Base>);

/// What an address names.
#[derive(Debug, Default, PartialEq)]
struct Target {
    table: &'static str,
    id: Option<i64>,
    /// A condition for its rows that is in the address.
    only: Option<String>,
}

fn target(uri: &Uri) -> Option<Target> {
    let parts = uri.parts();
    let number = |text: &str| text.parse::<i64>().ok();
    let all = |table| Target { table, ..Target::default() };
    let one = |table, id: &str| Some(Target { table, id: Some(number(id)?), only: None });
    let some = |table, only: String| Target { table, id: None, only: Some(only) };
    Some(match parts.get(1..)? {
        ["images", "media"] => all("images"),
        ["images", "media", id] => one("images", id)?,
        ["images" | "video", "thumbnails", ..] => all("thumbnails"),
        ["video", "media"] => all("video"),
        ["video", "media", id] => one("video", id)?,
        ["audio", "media"] => all("audio"),
        ["audio", "media", id] => one("audio", id)?,
        ["audio", "media", id, "genres"] => {
            some("genres", format!("_id IN (SELECT genre_id FROM files WHERE _id = {})", number(id)?))
        }
        ["audio", "albums"] => all("albums"),
        ["audio", "albums", id] => one("albums", id)?,
        ["audio", "artists"] => all("artists"),
        ["audio", "artists", id] => one("artists", id)?,
        ["audio", "artists", id, "albums"] => some("albums", format!("artist_id = {}", number(id)?)),
        ["audio", "genres"] => all("genres"),
        ["audio", "genres", "all", "members"] => some("audio", "genre_id IS NOT NULL".into()),
        ["audio", "genres", id] => one("genres", id)?,
        ["audio", "genres", id, "members"] => some("audio", format!("genre_id = {}", number(id)?)),
        ["audio", "playlists", ..] => all("lists"),
        ["file" | "object"] => all("files"),
        ["file" | "object", id] => one("files", id)?,
        ["downloads"] => all("downloads"),
        ["downloads", id] => one("downloads", id)?,
        _ => return None,
    })
}

/// Playlists and thumbnails, which are always empty here.
fn is_empty(table: &str) -> bool {
    ["lists", "thumbnails"].contains(&table)
}

/// If the rows of a table are files.
fn has_files(table: &str) -> bool {
    ["files", "images", "video", "audio", "downloads"].contains(&table)
}

/// The condition for a number of `MediaStore.MATCH_*`.
fn fits(column: &str, how: i64, usual: i64) -> String {
    match if how == 0 { usual } else { how } {
        2 => format!(" AND coalesce({column}, 0) = 0"),
        3 => format!(" AND {column} = 1"),
        _ => String::new(),
    }
}

/// A row that an app changes or deletes.
struct Changed {
    id: i64,
    path: String,
    media_type: i64,
    is_download: bool,
    mime: String,
}

impl Media {
    pub fn new(env: &Env, session: &Arc<Session>) -> Result<Self, Thrown> {
        Base::new(env, session).map(Self)
    }

    fn session(&self) -> &Session {
        &self.0.session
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
        let may = NAMES.iter().any(|n| self.session().may(&format!("android.permission.{n}")));
        if may { "1" } else { "owner_package_name IS NOT NULL" }
    }

    /// The part of a statement from `WHERE` on, with its values.
    fn condition(&self, uri: &Uri, target: &Target, query: &Query) -> (String, Vec<Value>) {
        const INCLUDE: i64 = 1;
        const EXCLUDE: i64 = 2;
        let mut out = String::from(" WHERE ");
        if has_files(target.table) {
            out += self.visible();
            // Whoever knows the number of a file finds it also before it is complete, and in the trash.
            let usual = if target.id.is_some() { INCLUDE } else { EXCLUDE };
            let asked = uri.parameters.iter().any(|(name, value)| name == "includePending" && value == "1");
            let [pending, trashed, favorite] = query.matches;
            out += &fits("is_pending", if asked { INCLUDE } else { pending }, usual);
            out += &fits("is_trashed", trashed, usual);
            out += &fits("is_favorite", favorite, INCLUDE);
        } else {
            out += "1";
        }
        if let Some(id) = target.id {
            out += &format!(" AND _id = {id}");
        }
        if let Some(only) = &target.only {
            out += &format!(" AND ({only})");
        }
        // It comes last, because old apps close the bracket of the selection to add a `GROUP BY`.
        let selection = query.selection.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or("1");
        out += &format!(" AND ({selection})");
        (out, query.arguments.iter().map(|a| Value::from(a.as_str())).collect())
    }

    /// The files that an address and a selection name.
    fn chosen(&self, env: &Env, uri: &Uri, query: &Query) -> Result<Vec<Changed>, Thrown> {
        let target = target(uri).ok_or_else(|| Self::unknown(env, uri))?;
        if is_empty(target.table) {
            return Ok(Vec::new());
        }
        if !has_files(target.table) {
            return Err(Self::fixed(env, uri));
        }
        let (condition, arguments) = self.condition(uri, &target, query);
        let columns = "_id, _data, media_type, is_download, mime_type";
        let rows = self.0.sql(env, &format!("SELECT {columns} FROM {}{condition}", target.table), &arguments)?;
        let text = |v: &Value| v.to_text().text().into_owned();
        let one = |row: &Vec<Value>| Changed {
            id: row[0].to_int(),
            path: text(&row[1]),
            media_type: row[2].to_int(),
            is_download: row[3].to_int() != 0,
            mime: text(&row[4]),
        };
        Ok(rows.iter().map(one).collect())
    }

    fn tell(&self, env: &Env, rows: &[Changed]) -> Result<(), Thrown> {
        let rows: Vec<_> = rows.iter().map(|r| (Some(r.id), r.media_type, r.is_download)).collect();
        self.0.tell(env, &rows)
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

    fn unknown(env: &Env, uri: &Uri) -> Thrown {
        env.throw_argument(&format!("Unknown URI {uri}"))
    }

    /// Albums, artists and genres come from the files, so nobody can write them.
    fn fixed(env: &Env, uri: &Uri) -> Thrown {
        let text = format!("Unknown or unsupported URL: {uri}");
        env.throw("java/lang/UnsupportedOperationException", &text)
    }

    fn is_strict(&self) -> bool {
        self.session().app.manifest.target_sdk >= STRICT_FROM
    }

    /// The folder on the device for a path in the storage. Makes it when it is not there.
    fn folder(&self, env: &Env, uri: &Uri, table: &str, wish: &str, mime: &str) -> Result<String, Thrown> {
        let wish = wish.trim_matches('/');
        if wish.split('/').any(|p| p == "..") {
            return Err(env.throw_argument(&format!("the path {wish} leaves the storage")));
        }
        let rules = Rules::of(table);
        if self.is_strict() && !rules.allows(wish, mime) {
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
            let _ = env.vm().os().mkdirat(AT_FDCWD, &full, 0o770);
        }
        Ok(full)
    }

    /// Makes an empty file for a new row and gives its path and type.
    fn new_file(&self, env: &Env, uri: &Uri, table: &str, values: &Row) -> Result<(String, String), Thrown> {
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
        if self.is_strict() && !rules.takes(&mime) {
            let kind = rules.kind;
            let text =
                format!("MIME type {mime} cannot be inserted into {uri}; expected MIME type under {kind}/*");
            return Err(env.throw_argument(&text));
        }
        let wish = text_of(values, "relative_path").unwrap_or_else(|| rules.usual.to_owned());
        let folder = self.folder(env, uri, table, &wish, &mime)?;
        // The ending alone says what an unknown file is.
        let ending = if mime == "application/octet-stream" { "" } else { &mime };
        Ok((create(env, &folder, ending, &name)?, mime))
    }

    /// Gives a file the folder and the name that the app wants.
    fn place(&self, env: &Env, uri: &Uri, row: &Changed, values: &Row) -> Result<(), Thrown> {
        let (wish, name) = (text_of(values, "relative_path"), text_of(values, "_display_name"));
        if wish.is_none() && name.is_none() {
            return Ok(());
        }
        let (old_folder, old_name) = row.path.rsplit_once('/').unwrap_or_default();
        let folder = match wish {
            Some(wish) => {
                let table = target(uri).map_or("files", |t| t.table);
                self.folder(env, uri, table, &wish, &row.mime)?
            }
            None => old_folder.to_owned(),
        };
        let name = match name {
            Some(name) if name != old_name => full_name(env, &row.mime, &name)?,
            _ => old_name.to_owned(),
        };
        if format!("{folder}/{name}") == row.path {
            return Ok(());
        }
        let os = env.vm().os();
        let to = format!("{folder}/{}", free_name(os, &folder, &name));
        os.rename(&row.path, &to).map_err(|e| {
            env.throw_state(&format!("Failed to move {} to {to}: {}", row.path, e.message()))
        })?;
        self.0.moved(env, row.id, &to)
    }
}

impl Provider for Media {
    fn query(&self, env: &Env, uri: &Uri, query: &Query) -> Result<Ref, Thrown> {
        match uri.path.last().map(String::as_str) {
            Some("version") => {
                return cursor(env, &["version".into()], vec![vec![Value::from(schema::VERSION)]]);
            }
            // The storage that is read now. A question waits for that here.
            Some("media_scanner") => return cursor(env, &["volume".into()], Vec::new()),
            _ => {}
        }
        let target = target(uri).ok_or_else(|| Self::unknown(env, uri))?;
        self.0.compare(env, false)?;
        let (condition, values) = self.condition(uri, &target, query);
        let limit = uri.parameters.iter().find(|(k, _)| k == "limit").and_then(|(_, v)| v.parse().ok());
        let query = Query { limit: query.limit.or(limit), ..query.clone() };
        answer(env, &self.0.rows, target.table, &condition, &values, &query)
    }

    fn mime(&self, env: &Env, uri: &Uri) -> Result<Option<String>, Thrown> {
        let Some(target) = target(uri) else { return Ok(None) };
        let (many, one) = match target.table {
            "images" => ("image", None),
            "video" => ("video", None),
            "audio" => ("audio", None),
            "albums" => ("albums", Some("album")),
            "artists" => ("artists", Some("artist")),
            "genres" => ("genre", Some("genre")),
            _ if target.id.is_some() => ("", None),
            _ => return Ok(None),
        };
        let Some(id) = target.id else { return Ok(Some(format!("vnd.android.cursor.dir/{many}"))) };
        if let Some(one) = one {
            return Ok(Some(format!("vnd.android.cursor.item/{one}")));
        }
        let rows = self.0.sql(env, "SELECT mime_type FROM files WHERE _id = ?", &[Value::Int(id)])?;
        Ok(rows.first().map(|r| r[0].to_text().text().into_owned()))
    }

    fn insert(&self, env: &Env, uri: &Uri, values: Ref) -> Result<Ref, Thrown> {
        let Target { table, id: None, only: None } = target(uri).ok_or_else(|| Self::unknown(env, uri))?
        else {
            return Err(Self::unknown(env, uri));
        };
        if is_empty(table) {
            return super::unsupported(env, "insert into playlists or thumbnails", uri);
        }
        if !has_files(table) {
            return Err(Self::fixed(env, uri));
        }
        let values = values_of(env, values)?;
        let owner = Some(self.session().app.package());
        let (path, mime) = match text_of(&values, "_data") {
            Some(path) => {
                (path.replacen("/sdcard/", &format!("{STORAGE}/"), 1), text_of(&values, "mime_type"))
            }
            None => self.new_file(env, uri, table, &values).map(|(path, mime)| (path, Some(mime)))?,
        };
        let Some(id) = self.0.row_for(env, &path, owner, mime.as_deref())? else { return Ok(Ref::NULL) };
        self.0.set(env, id, &values)?;
        let row = Uri::parse(&format!("content://media/external/file/{id}"));
        self.tell(env, &self.chosen(env, &row, &Query::default())?)?;
        Self::uri_of(env, uri, table, id)
    }

    fn update(&self, env: &Env, uri: &Uri, values: Ref, query: &Query) -> Result<i32, Thrown> {
        let rows = self.chosen(env, uri, query)?;
        let values = values_of(env, values)?;
        for row in &rows {
            self.place(env, uri, row, &values)?;
            self.0.set(env, row.id, &values)?;
            self.0.read_again(env, row.id)?;
        }
        self.tell(env, &rows)?;
        Ok(rows.len() as i32)
    }

    fn delete(&self, env: &Env, uri: &Uri, query: &Query) -> Result<i32, Thrown> {
        let rows = self.chosen(env, uri, query)?;
        for row in &rows {
            // The row of a file that is gone already goes too.
            let _ = env.vm().os().unlinkat(AT_FDCWD, row.path.as_bytes(), 0);
            self.0.sql(env, "DELETE FROM files WHERE _id = ?", &[Value::Int(row.id)])?;
        }
        self.tell(env, &rows)?;
        Ok(rows.len() as i32)
    }

    fn open(&self, env: &Env, uri: &Uri, mode: &str) -> Result<Fd, Thrown> {
        let missing = || env.throw("java/io/FileNotFoundException", &format!("No item at {uri}"));
        let id = target(uri).filter(|t| has_files(t.table)).and_then(|t| t.id).ok_or_else(missing)?;
        let rows = self.0.sql(env, "SELECT _data FROM files WHERE _id = ?", &[Value::Int(id)])?;
        let path = rows.first().ok_or_else(missing)?[0].to_text().text().into_owned();
        if mode.contains('w') {
            self.0.forget();
        }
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
                self.0.compare(env, false)?;
                let sql = "SELECT coalesce(max(generation_modified), 0) FROM files";
                let rows = self.0.sql(env, sql, &[])?;
                let key = env.new_string("android.intent.extra.INDEX")?;
                env.call::<()>(out, "putLong", "(Ljava/lang/String;J)V", (key, rows[0][0].to_int()))?;
            }
            "scan_volume" => self.0.compare(env, true)?,
            "scan_file" => {
                let path = argument.unwrap_or_default().replacen("/sdcard/", &format!("{STORAGE}/"), 1);
                if let Some(id) = self.0.row_for(env, &path, None, None)? {
                    self.0.read_again(env, id)?;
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
        let of = |text: &str| target(&Uri::parse(text)).map(|t| (t.table, t.id, t.only));
        assert_eq!(of("content://media/external/images/media"), Some(("images", None, None)));
        assert_eq!(of("content://media/external_primary/audio/media/12"), Some(("audio", Some(12), None)));
        let albums = of("content://media/external/audio/artists/7/albums");
        assert_eq!(albums, Some(("albums", None, Some("artist_id = 7".into()))));
        assert_eq!(of("content://media/external/audio/genres/x/members"), None);
        assert_eq!(of("content://media/external/file/x"), None);
        assert_eq!(of("content://media"), None);
    }

    #[test]
    fn matches_files() {
        assert_eq!(fits("is_pending", 0, 2), " AND coalesce(is_pending, 0) = 0");
        assert_eq!(fits("is_pending", 1, 2), "");
        assert_eq!(fits("is_trashed", 3, 1), " AND is_trashed = 1");
    }
}
