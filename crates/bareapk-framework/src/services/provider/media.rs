//! `MediaStore`: the pictures, videos, sounds and other files of the shared storage as tables.
//!
//! The rows are kept in a database in the profile, so a file has the same number each time. Before a question is answered,
//! the database is compared with the files.

mod address;
pub(crate) mod consent;
mod facts;
mod hidden;
mod lists;
mod place;
mod schema;
mod sounds;
mod thumbs;
mod write;
mod xmp;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use bareapk_os::{Fd, Os};
use bareapk_sql::{Connection, Value};
use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::Mutex;

use super::documents::{STORAGE, mime_of, open_flags};
use super::rows::{answer, ask, cursor, failed, make_tables, open_base, values_of};
use super::{Provider, Query, Uri, encode};
use crate::files;
use crate::launch::COMPUTER;
use crate::session::Session;
use facts::Facts;

/// A second question within this time gets the same rows.
const FRESH: Duration = Duration::from_millis(1500);
/// A shared folder of the host can have any size.
const MOST_FILES: usize = 50_000;
/// The size of a file that an app has announced and not written yet. The table has none for it.
const ABSENT: i64 = -2;

pub(super) struct Media {
    session: Arc<Session>,
    base: Mutex<Connection>,
    /// When the rows were compared with the files, and the number of changes to the storage at that time.
    compared: Mutex<Option<(Instant, u64)>>,
    /// Who compares the rows with the files. Others wait for the result.
    comparing: Mutex<()>,
    /// The number of the change that all parts of a batch share, or 0 outside of one.
    batch: AtomicI64,
    /// The volume `internal` with the sounds of the device, once somebody has asked for it.
    inside: OnceLock<Box<Media>>,
    is_inside: bool,
}

pub(in crate::services) use sounds::make_for_camera as make_camera_sounds;
pub(super) use sounds::{is_setting as is_sound, usual as usual_sounds};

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
        // What apps keep for themselves is not for others.
        let is_private = ["data", "obb"].iter().any(|own| path == format!("{STORAGE}/Android/{own}"));
        if out.len() >= MOST_FILES || is_private {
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
        ["images" | "video", "thumbnails"] => (thumbs::TABLE, None),
        ["images" | "video", "thumbnails", id] => (thumbs::TABLE, Some(number(id)?)),
        ["video", "media"] => ("video", None),
        ["video", "media", id] => ("video", Some(number(id)?)),
        ["audio", "media"] => ("audio", None),
        ["audio", "media", id] | ["audio", "media", id, "albumart"] => ("audio", Some(number(id)?)),
        ["audio", "albums"] => ("albums", None),
        ["audio", "albums", id] => ("albums", Some(number(id)?)),
        ["audio", "albumart"] => ("album_art", None),
        ["audio", "artists"] => ("artists", None),
        ["audio", "artists", id] => ("artists", Some(number(id)?)),
        ["audio", "genres"] => ("genres", None),
        ["audio", "genres", id] => ("genres", Some(number(id)?)),
        // Rows that belong to another one, see `owner_of`.
        ["audio", "albumart", id] => number(id).map(|_| ("album_art", None))?,
        ["audio", "media", id, "genres"] => number(id).map(|_| ("genres", None))?,
        ["audio", "genres", id, "members"] => number(id).map(|_| ("audio", None))?,
        ["audio", "artists", id, "albums"] => number(id).map(|_| ("albums", None))?,
        ["audio", "playlists"] => ("playlists", None),
        ["audio", "playlists", id] => ("playlists", Some(number(id)?)),
        ["audio", "playlists", id, "members"] => number(id).map(|_| (lists::MEMBERS, None))?,
        ["audio", "playlists", id, "members", member] => {
            number(id)?;
            (lists::MEMBERS, Some(number(member)?))
        }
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
        ["images", "thumbnails", ..] => "image_id IS NOT NULL".to_owned(),
        ["video", "thumbnails", ..] => "video_id IS NOT NULL".to_owned(),
        ["audio", "albumart", id] => format!("album_id = {}", number(id)?),
        ["audio", "genres", id, "members"] => format!("genre_id = {}", number(id)?),
        ["audio", "playlists", id, "members", ..] => format!("playlist_id = {}", number(id)?),
        ["audio", "media", id, "genres"] => {
            format!("_id = (SELECT genre_id FROM files WHERE files._id = {})", number(id)?)
        }
        ["audio", "artists", id, "albums"] => {
            format!("_id IN (SELECT album_id FROM files WHERE files.artist_id = {})", number(id)?)
        }
        _ => return None,
    })
}

/// If the rows of a table are files.
fn has_files(table: &str) -> bool {
    ["files", "images", "video", "audio", "downloads", "playlists"].contains(&table)
}

/// The condition for a number of `MediaStore.MATCH_*`.
fn fits(column: &str, how: i64, usual: i64) -> String {
    match if how == 0 { usual } else { how } {
        2 => format!(" AND coalesce({column}, 0) = 0"),
        3 => format!(" AND {column} = 1"),
        _ => String::new(),
    }
}

/// The text in which the parameter `filter` of an address looks for its words.
fn searched(table: &str) -> Option<&'static str> {
    Some(match table {
        "audio" => "coalesce(artist, '') || '|' || coalesce(album, '') || '|' || coalesce(title, '')",
        "albums" => "coalesce(artist, '') || '|' || coalesce(album, '')",
        "artists" => "coalesce(artist, '')",
        _ => return None,
    })
}

/// What the table knows of a file.
struct Known {
    id: i64,
    size: i64,
    changed: i64,
    is_announced: bool,
    is_pending: bool,
}

impl Media {
    pub fn new(env: &Env, session: &Arc<Session>) -> Result<Self, Thrown> {
        let file = session.options.profile.join("media.db");
        let open = |path: &str| -> bareapk_sql::Result<Connection> {
            let mut base = open_base(env.vm().os(), path)?;
            let mut number =
                |sql: &str| -> bareapk_sql::Result<i64> { Ok(base.query(sql, &[])?[0][0].to_int()) };
            let layout = number("PRAGMA user_version")?;
            if layout < schema::LAYOUT {
                if number("SELECT count(*) FROM sqlite_master WHERE name = 'files'")? > 0 {
                    for (_, change) in schema::UPGRADES.iter().filter(|(to, _)| *to > layout) {
                        base.execute(change)?;
                    }
                }
                base.execute(&format!("PRAGMA user_version = {}", schema::LAYOUT))?;
            }
            make_tables(&mut base, schema::TABLES)?;
            Ok(base)
        };
        // A damaged file loses only the numbers of the rows.
        let base = env
            .blocking(|| open(&file.to_string_lossy()).or_else(|_| open(":memory:")))
            .map_err(|e| failed(env, &e))?;
        Ok(Self::with(session.clone(), base, false))
    }

    fn with(session: Arc<Session>, base: Connection, is_inside: bool) -> Self {
        Self {
            session,
            base: Mutex::new(base),
            compared: Mutex::default(),
            comparing: Mutex::default(),
            batch: AtomicI64::default(),
            inside: OnceLock::new(),
            is_inside,
        }
    }

    /// The volume that an address is about, when it is the one of the device. Its files never change.
    fn inside(&self, env: &Env, uri: &Uri) -> Result<Option<&Media>, Thrown> {
        if self.is_inside || uri.path.first().is_none_or(|volume| volume != "internal") {
            return Ok(None);
        }
        if let Some(known) = self.inside.get() {
            return Ok(Some(known));
        }
        let mut base = Connection::open(":memory:").map_err(|e| failed(env, &e))?;
        let layout = schema::TABLES.replacen("'external_primary'", "'internal'", 1);
        base.execute(&layout).map_err(|e| failed(env, &e))?;
        let new = Self::with(self.session.clone(), base, true);
        let os = env.vm().os().clone();
        let files = env.blocking(|| sounds::make(&os)).map_err(|e| env.throw_io(e.message()))?;
        for path in files {
            new.row_for(env, &path, None)?;
        }
        Ok(Some(self.inside.get_or_init(|| Box::new(new))))
    }

    fn sql(&self, env: &Env, sql: &str, values: &[Value]) -> Result<Vec<Vec<Value>>, Thrown> {
        ask(env, &self.base, |base| base.query(sql, values)).map_err(|e| failed(env, &e))
    }

    /// The number for a change, as a part of a statement.
    fn next(&self) -> String {
        match self.batch.load(Ordering::Relaxed) {
            0 => schema::NEXT.to_owned(),
            shared => shared.to_string(),
        }
    }

    /// Brings the rows in line with the files.
    fn compare(&self, env: &Env, always: bool) -> Result<(), Thrown> {
        if self.is_inside {
            return Ok(());
        }
        let os = env.vm().os().clone();
        // The storage counts what the session does. Other programs of the computer are seen after a moment.
        let is_fresh = || {
            self.compared
                .lock()
                .is_some_and(|(at, count)| at.elapsed() < FRESH && count == os.storage_changes())
        };
        if !always && is_fresh() {
            return Ok(());
        }
        let _turn = env.blocking(|| self.comparing.lock());
        if !always && is_fresh() {
            return Ok(());
        }
        let count = os.storage_changes();
        let mut found = Vec::new();
        env.blocking(|| walk(&os, STORAGE, &mut found));
        // Two files of the computer can differ only in the case of their names. A phone has only one of them.
        let mut names = HashSet::new();
        found.retain(|file| names.insert(file.path.to_lowercase()));
        let mut known: HashMap<String, Known> = HashMap::new();
        let sql = "SELECT _data, _id, coalesce(_size, -1), date_modified, _modifier, is_pending FROM files";
        for row in self.sql(env, sql, &[])? {
            let one = Known {
                id: row[1].to_int(),
                size: row[2].to_int(),
                changed: row[3].to_int(),
                is_announced: row[4].to_int() == schema::ANNOUNCED,
                is_pending: row[5].to_int() != 0,
            };
            known.insert(row[0].to_text().text().to_lowercase(), one);
        }
        let mut news = Vec::new();
        for file in &found {
            let old = known.remove(&file.path.to_lowercase());
            let is_same =
                |old: &Known| old.size == file.size && old.changed == file.changed && !old.is_announced;
            if old.as_ref().is_some_and(is_same) {
                continue;
            }
            news.push((file, old, mime_of(env, &file.path)?));
        }
        // A file that is not complete has the facts that its app gives.
        let kind = |old: &Option<Known>, mime: &str| {
            if old.as_ref().is_some_and(|old| old.is_pending) { 0 } else { schema::media_type(mime) }
        };
        let asked: Vec<_> = news
            .iter()
            .map(|(file, old, mime)| (file.path.as_str(), kind(old, mime), file.changed))
            .collect();
        let facts = env.blocking(|| facts::read_all(&os, &asked));
        let lists: Vec<String> =
            asked.iter().filter(|a| a.1 == schema::LIST).map(|(path, ..)| (*path).to_owned()).collect();
        // One write to the disk for all of them.
        let many = news.len() > 1;
        if many {
            self.sql(env, "BEGIN", &[])?;
        }
        let done = news.into_iter().zip(facts).try_for_each(|((file, old, mime), facts)| match old {
            Some(old) => self.refresh(env, old.id, file, facts),
            None => {
                // What the phone has of its own was there before the app.
                let owner = self.owner_by_place(&file.path).filter(|_| !os.is_given(&file.path));
                self.add(env, file, &mime, facts, owner).map(|_| ())
            }
        });
        if many {
            self.sql(env, "COMMIT", &[])?;
        }
        done?;
        for gone in known.into_values().filter(|row| !row.is_announced) {
            self.sql(env, "DELETE FROM files WHERE _id = ?", &[Value::Int(gone.id)])?;
            self.erase_thumbnails_of(env, gone.id)?;
        }
        // All songs have their rows now.
        lists.iter().try_for_each(|path| self.read_list(env, path))?;
        self.sql(env, "DELETE FROM members WHERE playlist_id NOT IN (SELECT _id FROM files)", &[])?;
        *self.compared.lock() = Some((Instant::now(), count));
        Ok(())
    }

    /// Who has made a file that nobody told about. The user has put files into the folder of the computer. All others are from
    /// the app, which sees them without a permission.
    fn owner_by_place(&self, path: &str) -> Option<&str> {
        (!path.starts_with(COMPUTER)).then(|| self.session.app.package())
    }

    fn refresh(&self, env: &Env, id: i64, file: &Found, facts: Facts) -> Result<(), Thrown> {
        let (next, found) = (self.next(), schema::FOUND);
        let sql = format!(
            "UPDATE files SET _size = ?, date_modified = ?, _modifier = {found}, generation_modified = {next} \
             WHERE _id = ?"
        );
        let values = [Value::Int(file.size), Value::Int(file.changed), Value::Int(id)];
        self.sql(env, &sql, &values)?;
        self.describe(env, id, facts)
    }

    /// Reads a file again whose app has made it complete.
    fn read_again(&self, env: &Env, id: i64) -> Result<(), Thrown> {
        let rows = self.sql(env, "SELECT _data, media_type FROM files WHERE _id = ?", &[Value::Int(id)])?;
        let Some(row) = rows.first() else { return Ok(()) };
        let path = row[0].to_text().text().into_owned();
        // The file can come later.
        let Ok(stat) = env.disk(|os| os.stat(&path)) else { return Ok(()) };
        let asked = [(path.as_str(), row[1].to_int(), stat.mtime.sec)];
        let os = env.vm().os().clone();
        let facts = env.blocking(|| facts::read_all(&os, &asked)).pop().unwrap_or_default();
        let file = Found { path: path.clone(), size: stat.size, changed: stat.mtime.sec };
        self.refresh(env, id, &file, facts)
    }

    /// Writes what a file says about itself.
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
        let (folder, name) = file.path.rsplit_once('/').unwrap_or_default();
        let relative = folder.strip_prefix(STORAGE).unwrap_or(folder).trim_start_matches('/');
        let bucket = folder.rsplit('/').next().unwrap_or_default();
        let is_download = relative == "Download" || relative.starts_with("Download/");
        let next = self.next();
        let sql = format!(
            "INSERT INTO files (_data, _display_name, title, mime_type, media_type, _size, date_added, \
             date_modified, datetaken, bucket_id, bucket_display_name, relative_path, \
             is_download, owner_package_name, _modifier, generation_added, generation_modified) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?7 * 1000, ?8, ?9, ?10, ?11, ?12, ?13, {next}, {next})"
        );
        let is_announced = file.size == ABSENT;
        let values = [
            Value::from(file.path.as_str()),
            Value::from(name),
            Value::from(place::stem(name)),
            Value::from(mime),
            Value::Int(kind),
            if is_announced { Value::Null } else { Value::Int(file.size) },
            Value::Int(file.changed),
            Value::Int(java_hash(&folder.to_lowercase())),
            Value::from(bucket),
            Value::from(if relative.is_empty() { "/".to_owned() } else { format!("{relative}/") }.as_str()),
            Value::Int(is_download.into()),
            owner.map_or(Value::Null, Value::from),
            Value::Int(if is_announced { schema::ANNOUNCED } else { schema::FOUND }),
        ];
        let result = ask(env, &self.base, |base| base.query(&sql, &values).map(|_| base.last_insert_rowid()));
        let id = result.map_err(|e| failed(env, &e))?;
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
        let may =
            self.is_inside || NAMES.iter().any(|n| self.session.may(&format!("android.permission.{n}")));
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
        if has_files(table) {
            const INCLUDE: i64 = 1;
            const EXCLUDE: i64 = 2;
            // Whoever knows the number of a file finds it also before it is complete, and in the trash.
            let usual = if id.is_some() { INCLUDE } else { EXCLUDE };
            let asked = uri.parameters.iter().any(|(name, value)| name == "includePending" && value == "1");
            let [pending, trashed, favorite] = query.matches;
            let own = [
                fits("is_pending", if asked { INCLUDE } else { pending }, usual),
                fits("is_trashed", trashed, usual),
                fits("is_favorite", favorite, INCLUDE),
            ];
            // It stands in front, because old apps close the bracket of the selection to add a `GROUP BY`.
            let own = format!(" WHERE {}{} AND (", self.visible(), own.concat());
            out = out.replacen(" WHERE (", &own, 1);
        }
        let mut values: Vec<_> = query.arguments.iter().map(|a| Value::from(a.as_str())).collect();
        let filter = uri.parameters.iter().find(|(name, _)| name == "filter").map(|(_, words)| words);
        if let (Some(words), Some(text)) = (filter, searched(table)) {
            for word in words.split_whitespace() {
                out += &format!(" AND {text} LIKE ? ESCAPE '\\'");
                let word = word.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
                values.push(Value::from(format!("%{word}%").as_str()));
            }
        }
        (out, values)
    }

    fn path_of(&self, env: &Env, uri: &Uri) -> Result<Option<String>, Thrown> {
        let Some((_, Some(id))) = target(uri) else { return Ok(None) };
        let rows = self.sql(env, "SELECT _data FROM files WHERE _id = ?", &[Value::Int(id)])?;
        Ok(rows.first().map(|r| r[0].to_text().text().into_owned()))
    }

    /// If the app may not know where a photo or a film was taken, because it did not make the file and nobody gave it the right
    /// to know. The answer says if the file is a film.
    fn hides_place(&self, env: &Env, uri: &Uri) -> Result<Option<bool>, Thrown> {
        let Some((_, Some(id))) = target(uri) else { return Ok(None) };
        if self.session.may("android.permission.ACCESS_MEDIA_LOCATION") {
            return Ok(None);
        }
        let sql = "SELECT media_type, owner_package_name FROM files WHERE _id = ?";
        let rows = self.sql(env, sql, &[Value::Int(id)])?;
        let Some(row) = rows.first() else { return Ok(None) };
        let kind = row[0].to_int();
        let is_own = *row[1].to_text().text() == *self.session.app.package();
        Ok((!is_own && [schema::IMAGE, schema::VIDEO].contains(&kind)).then_some(kind == schema::VIDEO))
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
        let Ok(stat) = env.disk(|os| os.stat(path)) else { return Ok(None) };
        let file = Found { path: path.to_owned(), size: stat.size, changed: stat.mtime.sec };
        let mime = mime_of(env, path)?;
        let asked = [(path, schema::media_type(&mime), file.changed)];
        let facts = env.blocking(|| facts::read_all(env.vm().os(), &asked)).pop().unwrap_or_default();
        self.add(env, &file, &mime, facts, owner).map(Some)
    }

    /// Sets the columns that an app may change.
    fn set(&self, env: &Env, id: i64, values: &[(String, Value)]) -> Result<(), Thrown> {
        for (name, value) in values.iter().filter(|(n, _)| schema::WRITABLE.contains(&n.as_str())) {
            // Somebody who wants to keep a file has 30 days for one in the trash and 7 for one that is not complete.
            let days = match name.as_str() {
                "is_trashed" => 30,
                "is_pending" => 7,
                _ => 0,
            };
            if days > 0 {
                let ends = if value.to_int() == 0 {
                    "NULL".to_owned()
                } else {
                    (env.vm().os().wall().sec + days * DAY).to_string()
                };
                self.sql(
                    env,
                    &format!("UPDATE files SET date_expires = {ends} WHERE _id = ?"),
                    &[Value::Int(id)],
                )?;
            }
            self.sql(
                env,
                &format!("UPDATE files SET {name} = ? WHERE _id = ?"),
                &[value.clone(), Value::Int(id)],
            )?;
        }
        let sql = format!("UPDATE files SET generation_modified = {} WHERE _id = ?", self.next());
        self.sql(env, &sql, &[Value::Int(id)])?;
        const NUMBERED: [&str; 5] = ["album", "album_artist", "artist", "genre", "relative_path"];
        if values.iter().any(|(n, _)| NUMBERED.contains(&n.as_str())) {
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

const DAY: i64 = 86_400;

/// `String.hashCode`, from which the number of a folder is made.
fn java_hash(text: &str) -> i64 {
    i64::from(text.encode_utf16().fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add(i32::from(c))))
}

/// The column by which a row is found again when its number has changed.
fn lasting_name(table: &str) -> Option<&'static str> {
    match table {
        "audio" => Some("title"),
        "images" | "video" => Some("document_id"),
        _ => None,
    }
}

/// If an address came from [`Provider::lasting`].
fn is_lasting(uri: &Uri) -> bool {
    uri.parameters.iter().any(|(name, value)| name == "canonical" && value == "1")
}

impl Provider for Media {
    fn query(&self, env: &Env, uri: &Uri, query: &Query) -> Result<Ref, Thrown> {
        match uri.path.last().map(String::as_str) {
            Some("version") => {
                return cursor(env, &["version".into()], vec![vec![Value::from(schema::VERSION)]]);
            }
            // The storage that is read now, which is none, because a question waits for that here.
            Some("media_scanner") => return cursor(env, &["volume".into()], vec![vec![Value::Null]]),
            _ => {}
        }
        if let Some(inside) = self.inside(env, uri)? {
            return inside.query(env, uri, query);
        }
        let (table, id) = target(uri).ok_or_else(|| Self::unknown(env, uri))?;
        self.compare(env, false)?;
        let (condition, values) = self.condition(uri, table, id, query);
        let limit = uri.parameters.iter().find(|(k, _)| k == "limit").and_then(|(_, v)| v.parse().ok());
        let query = Query { limit: query.limit.or(limit), ..query.clone() };
        answer(env, &self.base, table, &condition, &values, &query)
    }

    /// A song keeps its title when its number changes, for example with a new file. A picture and a film keep the number of
    /// their document.
    fn lasting(&self, env: &Env, uri: &Uri) -> Result<Option<String>, Thrown> {
        if let Some(inside) = self.inside(env, uri)? {
            return inside.lasting(env, uri);
        }
        let Some((table, Some(id))) = target(uri) else { return Ok(None) };
        let Some(name) = lasting_name(table) else { return Ok(None) };
        if is_lasting(uri) {
            return Ok(Some(uri.text.clone()));
        }
        self.compare(env, false)?;
        let rows = self.sql(env, &format!("SELECT {name} FROM {table} WHERE _id = ?"), &[Value::Int(id)])?;
        let Some(row) = rows.first() else { return Ok(None) };
        let value = row[0].to_text().text().into_owned();
        let known = if value.is_empty() { String::new() } else { format!("{name}={}&", encode(&value)) };
        Ok(Some(format!("{}?{known}canonical=1", uri.text)))
    }

    fn present(&self, env: &Env, uri: &Uri) -> Result<Option<String>, Thrown> {
        if let Some(inside) = self.inside(env, uri)? {
            return inside.present(env, uri);
        }
        let (Some((table, Some(id))), true) = (target(uri), is_lasting(uri)) else {
            return Ok(Some(uri.text.clone()));
        };
        let Some(name) = lasting_name(table) else { return Ok(Some(uri.text.clone())) };
        let value = uri.parameters.iter().find(|(known, _)| known == name).map(|(_, value)| value.as_str());
        let Some(value) = value else {
            return Ok(uri.text.split('?').next().map(str::to_owned));
        };
        self.compare(env, false)?;
        let sql = format!("SELECT _id FROM {table} WHERE {name} = ? ORDER BY _id = ? DESC, _id LIMIT 1");
        let rows = self.sql(env, &sql, &[Value::from(value), Value::Int(id)])?;
        let base =
            uri.text.split('?').next().and_then(|text| text.rsplit_once('/')).map_or("", |(base, _)| base);
        Ok(rows.first().map(|row| format!("{base}/{}", row[0].to_int())))
    }

    fn mime(&self, env: &Env, uri: &Uri) -> Result<Option<String>, Thrown> {
        if let Some(inside) = self.inside(env, uri)? {
            return inside.mime(env, uri);
        }
        if uri.path.iter().any(|part| part == "albumart") {
            return Ok(Some("image/jpeg".into()));
        }
        let Some((table, id)) = target(uri) else { return Ok(None) };
        let Some(id) = id else {
            let kind = match table {
                "images" => "image",
                "video" => "video",
                "audio" => "audio",
                "playlists" => "playlist",
                _ => return Ok(None),
            };
            return Ok(Some(format!("vnd.android.cursor.dir/{kind}")));
        };
        let rows = self.sql(env, "SELECT mime_type FROM files WHERE _id = ?", &[Value::Int(id)])?;
        Ok(rows.first().map(|r| r[0].to_text().text().into_owned()))
    }

    fn insert_with(&self, env: &Env, uri: &Uri, values: Ref, wishes: Ref) -> Result<Ref, Thrown> {
        let values = values_of(env, values)?;
        if let Some(inside) = self.inside(env, uri)? {
            return inside.write_new(env, uri, &values, None);
        }
        let mut near = None;
        if !wishes.is_null() {
            let key = env.new_string("android:query-arg-related-uri")?;
            let types = "(Ljava/lang/String;)Landroid/os/Parcelable;";
            let related: Ref = env.call(wishes, "getParcelable", types, (key,))?;
            if !related.is_null() {
                near = Some(Uri::read(env, related)?);
            }
        }
        self.write_new(env, uri, &values, near.as_ref())
    }

    fn update(&self, env: &Env, uri: &Uri, values: Ref, query: &Query) -> Result<i32, Thrown> {
        let values = values_of(env, values)?;
        self.inside(env, uri)?.unwrap_or(self).change(env, uri, &values, query)
    }

    fn delete(&self, env: &Env, uri: &Uri, query: &Query) -> Result<i32, Thrown> {
        self.inside(env, uri)?.unwrap_or(self).erase(env, uri, query)
    }

    /// All parts of a batch are one change.
    fn together(&self, env: &Env, changes: &mut dyn FnMut() -> Result<Ref, Thrown>) -> Result<Ref, Thrown> {
        let number = self.sql(env, &format!("SELECT {}", schema::NEXT), &[])?[0][0].to_int();
        self.batch.store(number, Ordering::Relaxed);
        let result = changes();
        self.batch.store(0, Ordering::Relaxed);
        result
    }

    fn open(&self, env: &Env, uri: &Uri, mode: &str) -> Result<Fd, Thrown> {
        if let Some(inside) = self.inside(env, uri)? {
            return inside.open(env, uri, mode);
        }
        let missing = || env.throw("java/io/FileNotFoundException", &format!("No item at {uri}"));
        // `content://media/external/audio/albumart/12`, which older apps make themselves.
        if let ["audio", "albumart", id] = uri.parts().get(1..).unwrap_or_default() {
            let album: i64 = id.parse().map_err(|_| missing())?;
            let cover = self.album_cover(env, album)?.ok_or_else(missing)?;
            return env.disk(|os| files::unnamed(os, &cover)).map_err(|_| missing());
        }
        let path = self.path_of(env, uri)?.ok_or_else(missing)?;
        if uri.path.last().is_some_and(|part| part == "albumart") {
            let cover = env.blocking(|| facts::cover(env.vm().os(), &path)).ok_or_else(missing)?;
            return env.disk(|os| files::unnamed(os, &cover)).map_err(|_| missing());
        }
        if !mode.contains('w')
            && let Some(is_film) = self.hides_place(env, uri)?
        {
            if uri.parameters.iter().any(|(name, value)| name == "requireOriginal" && value == "1") {
                let text = "Caller must hold ACCESS_MEDIA_LOCATION permission to access original";
                return Err(env.throw("java/lang/UnsupportedOperationException", text));
            }
            return env.blocking(|| hidden::open(env.vm().os(), &path, is_film)).map_err(|_| missing());
        }
        env.disk(|os| os.open(&path, open_flags(mode), 0o660)).map_err(|_| missing())
    }

    /// Pictures for sounds, albums and films.
    fn open_as(&self, env: &Env, uri: &Uri, mime: &str) -> Result<Option<Fd>, Thrown> {
        if !mime.starts_with("image/") || self.inside(env, uri)?.is_some() {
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
        let picture = picture.ok_or_else(missing)?;
        env.disk(|os| files::unnamed(os, &picture)).map(Some).map_err(|_| missing())
    }

    fn call(&self, env: &Env, method: &str, argument: Option<String>, extras: Ref) -> Result<Ref, Thrown> {
        let out = env.new_object("android/os/Bundle", "()V", ())?;
        let put_text = |key: &str, value: &str| {
            let (key, value) = (env.new_string(key)?, env.new_string(value)?);
            env.call::<()>(out, "putString", "(Ljava/lang/String;Ljava/lang/String;)V", (key, value))
        };
        let put_object = |key: &str, value: Ref| {
            let types = "(Ljava/lang/String;Landroid/os/Parcelable;)V";
            env.call::<()>(out, "putParcelable", types, (env.new_string(key)?, value))
        };
        match method {
            consent::WRITE | consent::TRASH | consent::FAVORITE | consent::DELETE => {
                put_object("result", self.ask_person(env, method, extras)?)?;
            }
            "is_system_gallery" => {
                let ops = crate::services::app_ops::app_ops(env);
                let is_one = ops.allows(env, "android:write_media_images")?
                    && ops.allows(env, "android:write_media_video")?;
                let key = env.new_string("is_system_gallery_response")?;
                env.call::<()>(out, "putBoolean", "(Ljava/lang/String;Z)V", (key, is_one))?;
            }
            "get_version" => put_text("android.intent.extra.TEXT", schema::VERSION)?,
            "get_generation" => {
                self.compare(env, false)?;
                let rows = self.sql(env, "SELECT coalesce(max(generation_modified), 0) FROM files", &[])?;
                let key = env.new_string("android.intent.extra.INDEX")?;
                env.call::<()>(out, "putLong", "(Ljava/lang/String;J)V", (key, rows[0][0].to_int()))?;
            }
            "scan_volume" => self.compare(env, true)?,
            // Nothing goes on behind the calls here.
            "wait_for_idle" => {}
            "get_document_uri" => put_object("uri", self.as_document(env, extras)?)?,
            "get_media_uri" => put_object("uri", self.of_document(env, extras)?)?,
            "scan_file" => {
                let path = argument.and_then(|path| place::path_in(false, &path));
                let address = path.map_or(Ok(Ref::NULL), |path| self.address_of(env, &path))?;
                put_object("android.intent.extra.STREAM", address)?;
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
        assert_eq!(of("content://media/external/audio/albumart/3"), Some(("album_art", None)));
        assert_eq!(of("content://media"), None);
        assert_eq!(of("content://media/external/audio/genres/7/members"), Some(("audio", None)));
        let owner = |text: &str| owner_of(&Uri::parse(text));
        assert_eq!(owner("content://media/external/audio/genres/7/members").as_deref(), Some("genre_id = 7"));
        assert_eq!(owner("content://media/external/audio/genres/7"), None);
        assert_eq!(of("content://media/external/audio/artists/1 OR 1/albums"), None);
        assert_eq!(of("content://media/external/images/thumbnails/4"), Some((thumbs::TABLE, Some(4))));
        assert_eq!(
            owner("content://media/external/video/thumbnails").as_deref(),
            Some("video_id IS NOT NULL")
        );
    }

    #[test]
    fn matches_files() {
        assert_eq!(fits("is_pending", 0, 2), " AND coalesce(is_pending, 0) = 0");
        assert_eq!(fits("is_pending", 1, 2), "");
        assert_eq!(fits("is_trashed", 3, 1), " AND is_trashed = 1");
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
        base.execute(
            "INSERT INTO files (_id, _data, media_type, title) VALUES (9, '/l.m3u', 4, 'l');
             INSERT INTO members (playlist_id, audio_id, play_order) VALUES (9, 2, 1), (9, 1, 2)",
        )
        .unwrap();
        let sql = "SELECT playlists.name, playlist_members.title FROM playlists, playlist_members ORDER BY play_order";
        let text = |row: &[Value]| row.iter().map(|v| v.to_text().text().into_owned()).collect::<Vec<_>>();
        let rows: Vec<_> = base.query(sql, &[]).unwrap().iter().map(|row| text(row)).collect();
        assert_eq!(rows, [["l", "b"], ["l", "a"]]);
        for column in schema::WRITABLE {
            base.query(&format!("SELECT {column} FROM files"), &[]).unwrap();
        }
    }
}
