//! The database behind `MediaStore`, and how it follows the files.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bareapk_os::Os;
use bareapk_sql::{Connection, Value};
use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::Mutex;

use super::super::Uri;
use super::super::documents::{STORAGE, mime_of};
use super::super::rows::failed;
use super::{facts, place, schema};
use crate::files;
use crate::session::Session;

/// A second question within this time gets the same rows.
const FRESH: Duration = Duration::from_millis(1500);
/// A shared folder of the host can have any size.
const MOST_FILES: usize = 50_000;
/// How long a question waits for what new files say about themselves. The rest is read afterwards.
const PATIENCE: Duration = Duration::from_millis(400);
/// `MediaStore.VOLUME_EXTERNAL` and `VOLUME_EXTERNAL_PRIMARY`: two names for the only storage.
const VOLUMES: [&str; 2] = ["external", "external_primary"];

pub(super) struct Base {
    pub session: Arc<Session>,
    pub rows: Mutex<Connection>,
    compared: Mutex<Option<Instant>>,
}

/// A file that was found.
struct Found {
    path: String,
    size: i64,
    changed: i64,
}

/// A file whose facts are not in its row yet.
struct Unread {
    id: i64,
    path: String,
    media_type: i64,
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

fn open(path: &str) -> bareapk_sql::Result<Connection> {
    let mut base = Connection::open(path)?;
    base.execute(schema::TABLES)?;
    let [column, add] = schema::NEW_COLUMN;
    if base.query(&format!("SELECT {column} FROM files LIMIT 0"), &[]).is_err() {
        base.execute(add)?;
    }
    base.execute(schema::VIEWS)?;
    Ok(base)
}

/// The next number of a change. Apps ask for all that is newer than the last one that they know.
const NEXT: &str = "(SELECT coalesce(max(generation_modified), 0) + 1 FROM files)";

impl Base {
    pub fn new(env: &Env, session: &Arc<Session>) -> Result<Arc<Self>, Thrown> {
        let file = session.options.profile.join("media.db");
        // A damaged file loses only the numbers of the rows.
        let rows =
            open(&file.to_string_lossy()).or_else(|_| open(":memory:")).map_err(|e| failed(env, &e))?;
        Ok(Arc::new(Self { session: session.clone(), rows: Mutex::new(rows), compared: Mutex::default() }))
    }

    pub fn sql(&self, env: &Env, sql: &str, values: &[Value]) -> Result<Vec<Vec<Value>>, Thrown> {
        let result = self.rows.lock().query(sql, values);
        result.map_err(|e| failed(env, &e))
    }

    /// The next question looks at the files again.
    pub fn forget(&self) {
        *self.compared.lock() = None;
    }

    /// Brings the rows in line with the files.
    pub fn compare(self: &Arc<Self>, env: &Env, always: bool) -> Result<(), Thrown> {
        let fresh = |at: &Instant| at.elapsed() < FRESH;
        if !always && self.compared.lock().as_ref().is_some_and(fresh) {
            return Ok(());
        }
        let os = env.vm().os().clone();
        let mut found = Vec::new();
        env.blocking(|| walk(&os, STORAGE, &mut found));
        let mut known: HashMap<String, (i64, i64, i64, i64)> = HashMap::new();
        for row in self.sql(env, "SELECT _data, _id, _size, date_modified, media_type FROM files", &[])? {
            let path = row[0].to_text().text().into_owned();
            known.insert(path, (row[1].to_int(), row[2].to_int(), row[3].to_int(), row[4].to_int()));
        }
        let mut unread = Vec::new();
        for file in found {
            match known.remove(&file.path) {
                Some((_, size, changed, _)) if size == file.size && changed == file.changed => {}
                Some((id, _, _, media_type)) => {
                    self.note_size(env, id, &file)?;
                    unread.push(Unread { id, path: file.path, media_type });
                }
                None => unread.push(self.add(env, file, None, None)?),
            }
        }
        for (id, ..) in known.into_values() {
            self.sql(env, "DELETE FROM files WHERE _id = ?", &[Value::Int(id)])?;
        }
        *self.compared.lock() = Some(Instant::now());
        self.read(env, unread);
        Ok(())
    }

    fn note_size(&self, env: &Env, id: i64, file: &Found) -> Result<(), Thrown> {
        let sql = format!(
            "UPDATE files SET _size = ?, date_modified = ?, generation_modified = {NEXT} WHERE _id = ?"
        );
        let values = [Value::Int(file.size), Value::Int(file.changed), Value::Int(id)];
        self.sql(env, &sql, &values).map(drop)
    }

    /// Puts what files say into their rows. A folder with thousands of songs takes a while, so a thread goes on after some
    /// time and tells the app when it is done.
    fn read(self: &Arc<Self>, env: &Env, unread: Vec<Unread>) {
        let begin = Instant::now();
        let os = env.vm().os().clone();
        let mut left = unread.into_iter();
        env.blocking(|| {
            while begin.elapsed() < PATIENCE
                && let Some(one) = left.next()
            {
                self.read_one(&os, &one);
            }
        });
        let rest: Vec<Unread> = left.collect();
        if rest.is_empty() {
            return;
        }
        let (own, vm) = (self.clone(), env.vm().clone());
        let work = move || {
            for one in &rest {
                if vm.is_over() {
                    return;
                }
                own.read_one(&os, one);
            }
            if let Ok(env) = vm.attach_java("media", true) {
                let kinds: Vec<_> = rest.iter().map(|r| (None, r.media_type, false)).collect();
                env.ignore(own.tell(&env, &kinds));
            }
        };
        if let Err(e) = std::thread::Builder::new().name("media".into()).spawn(work) {
            self.session.log_error("MediaProvider", &format!("some files stay without facts: {e}"));
        }
    }

    fn read_one(&self, os: &Arc<Os>, file: &Unread) {
        let facts = facts::of(os, &file.path, file.media_type);
        if let Err(e) = self.note(file.id, &facts) {
            self.session.log_error("MediaProvider", &format!("row {} keeps no facts: {}", file.id, e.message));
        }
    }

    /// Reads the facts of the file of a row now, for a file that the app has just written.
    pub fn read_again(self: &Arc<Self>, env: &Env, id: i64) -> Result<(), Thrown> {
        let sql = "SELECT _data, media_type FROM files WHERE _id = ?";
        let rows = self.sql(env, sql, &[Value::Int(id)])?;
        let Some(row) = rows.first() else { return Ok(()) };
        let path = row[0].to_text().text().into_owned();
        if let Ok(stat) = env.vm().os().stat(&path) {
            let file = Found { path: path.clone(), size: stat.size, changed: stat.mtime.sec };
            self.note_size(env, id, &file)?;
        }
        self.read(env, vec![Unread { id, path, media_type: row[1].to_int() }]);
        Ok(())
    }

    /// Sets columns of a row. The names are those of this program.
    fn note(&self, id: i64, values: &[(&'static str, Value)]) -> bareapk_sql::Result<()> {
        if values.is_empty() {
            return Ok(());
        }
        let names: Vec<String> = values.iter().map(|(name, _)| format!("{name} = ?")).collect();
        let sql = format!("UPDATE files SET {} WHERE _id = {id}", names.join(", "));
        let mut all: Vec<Value> = values.iter().map(|(_, value)| value.clone()).collect();
        self.rows.lock().query(&sql, &all)?;
        if !values.iter().any(|(name, _)| ["album", "artist", "genre"].contains(name)) {
            return Ok(());
        }
        // The numbers of albums, artists and genres come from their names.
        let sql = format!("SELECT album, artist, genre FROM files WHERE _id = {id}");
        let rows = self.rows.lock().query(&sql, &[])?;
        let Some(row) = rows.first() else { return Ok(()) };
        let number = |v: &Value| match v {
            Value::Null => Value::Null,
            v => Value::Int(place::java_hash(&v.to_text().text()).unsigned_abs() as i64 + 1),
        };
        all = row.iter().map(number).collect();
        let sql = format!("UPDATE files SET album_id = ?, artist_id = ?, genre_id = ? WHERE _id = {id}");
        self.rows.lock().query(&sql, &all).map(drop)
    }

    /// Adds a row for a file, without what the file says about itself.
    fn add(
        &self,
        env: &Env,
        file: Found,
        owner: Option<&str>,
        mime: Option<&str>,
    ) -> Result<Unread, Thrown> {
        let mime = match mime {
            Some(mime) => mime.to_owned(),
            None => mime_of(env, &file.path)?,
        };
        let media_type = schema::media_type(&mime);
        let sql = format!(
            "INSERT INTO files (_data, mime_type, media_type, _size, date_added, date_modified, datetaken, \
             owner_package_name, generation_added, generation_modified) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?5 * 1000, ?6, {NEXT}, {NEXT})"
        );
        let values = [
            Value::from(file.path.as_str()),
            Value::from(mime.as_str()),
            Value::Int(media_type),
            Value::Int(file.size),
            Value::Int(file.changed),
            owner.map_or(Value::Null, Value::from),
        ];
        let id = {
            let mut rows = self.rows.lock();
            rows.query(&sql, &values).map(|_| rows.last_insert_rowid())
        };
        let id = id.map_err(|e| failed(env, &e))?;
        let mut columns = place::columns(&file.path);
        let name = file.path.rsplit('/').next().unwrap_or_default();
        columns.push(("title", Value::from(name.rsplit_once('.').map_or(name, |(stem, _)| stem))));
        if media_type == schema::AUDIO {
            let folder = file.path.rsplit('/').nth(1).unwrap_or_default();
            let use_of = |names: &[&str]| Value::Int(names.contains(&folder).into());
            columns.push(("album", Value::from(folder)));
            columns.push(("is_ringtone", use_of(&["Ringtones"])));
            columns.push(("is_alarm", use_of(&["Alarms"])));
            columns.push(("is_notification", use_of(&["Notifications"])));
            columns.push(("is_podcast", use_of(&["Podcasts"])));
            columns.push(("is_audiobook", use_of(&["Audiobooks"])));
            columns.push(("is_recording", use_of(&["Recordings"])));
            let others =
                ["Ringtones", "Alarms", "Notifications", "Podcasts", "Audiobooks", "Recordings"];
            columns.push(("is_music", Value::Int((!others.contains(&folder)).into())));
        }
        self.note(id, &columns).map_err(|e| failed(env, &e))?;
        Ok(Unread { id, path: file.path, media_type })
    }

    /// Adds the file with a path, or finds its row.
    pub fn row_for(
        self: &Arc<Self>,
        env: &Env,
        path: &str,
        owner: Option<&str>,
        mime: Option<&str>,
    ) -> Result<Option<i64>, Thrown> {
        let rows = self.sql(env, "SELECT _id FROM files WHERE _data = ?", &[Value::from(path)])?;
        if let Some(row) = rows.first() {
            return Ok(Some(row[0].to_int()));
        }
        let Ok(stat) = env.vm().os().stat(path) else { return Ok(None) };
        let file = Found { path: path.to_owned(), size: stat.size, changed: stat.mtime.sec };
        let new = self.add(env, file, owner, mime)?;
        let id = new.id;
        self.read(env, vec![new]);
        Ok(Some(id))
    }

    /// Sets the columns that an app may change.
    pub fn set(&self, env: &Env, id: i64, values: &[(String, Value)]) -> Result<(), Thrown> {
        let mut own: Vec<(&'static str, Value)> = Vec::new();
        for (name, value) in values {
            if let Some(name) = schema::WRITABLE.iter().find(|w| *w == name) {
                own.push((name, value.clone()));
            }
        }
        self.note(id, &own).map_err(|e| failed(env, &e))?;
        let sql = format!("UPDATE files SET generation_modified = {NEXT} WHERE _id = {id}");
        self.sql(env, &sql, &[]).map(drop)
    }

    /// A file has another path now.
    pub fn moved(&self, env: &Env, id: i64, to: &str) -> Result<(), Thrown> {
        self.sql(env, "DELETE FROM files WHERE _data = ?", &[Value::from(to)])?;
        self.note(id, &place::columns(to)).map_err(|e| failed(env, &e))
    }

    /// Tells the app about changed rows, each with its number if it has one, its type and if it is a download. A file has an
    /// address in the table of all files, one in the table for its type, and each of them for two names of the storage.
    pub fn tell(&self, env: &Env, rows: &[(Option<i64>, i64, bool)]) -> Result<(), Thrown> {
        let mut all: Vec<String> = Vec::new();
        for (id, media_type, is_download) in rows {
            let kind = match *media_type {
                schema::IMAGE => Some("images/media"),
                schema::AUDIO => Some("audio/media"),
                schema::VIDEO => Some("video/media"),
                _ => None,
            };
            let tables = [Some("file"), kind, is_download.then_some("downloads")];
            for (volume, table) in VOLUMES.iter().flat_map(|v| tables.iter().flatten().map(move |t| (v, t))) {
                let end = id.map_or_else(String::new, |id| format!("/{id}"));
                let uri = format!("content://media/{volume}/{table}{end}");
                if !all.contains(&uri) {
                    all.push(uri);
                }
            }
        }
        for uri in all {
            let uri: Ref = Uri::object(env, &uri)?;
            crate::services::content::changed(env, uri)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count(base: &mut Connection, table: &str) -> i64 {
        base.query(&format!("SELECT count(*) FROM {table}"), &[]).unwrap()[0][0].to_int()
    }

    #[test]
    fn tables_answer() {
        let mut base = open(":memory:").unwrap();
        base.execute(
            "INSERT INTO files (_data, media_type, title, album_id, artist_id, genre_id, genre, is_music) VALUES
             ('/a.mp3', 2, 'a', 5, 6, 8, 'Jazz', 1), ('/b.mp3', 2, 'b', 5, 6, 8, 'Jazz', 1),
             ('/c.png', 1, 'c', 7, NULL, NULL, NULL, 0)",
        )
        .unwrap();
        let tables = ["files", "images", "audio", "video", "albums", "artists", "genres"];
        assert_eq!(tables.map(|t| count(&mut base, t)), [3, 1, 2, 0, 1, 1, 1]);
        for column in schema::WRITABLE {
            base.query(&format!("SELECT {column} FROM files"), &[]).unwrap();
        }
        assert_eq!(base.query(&format!("SELECT {NEXT}"), &[]).unwrap()[0][0], Value::Int(2));
    }

    #[test]
    fn older_databases_get_the_new_column() {
        let file = std::env::temp_dir().join(format!("bareapk-media-{}.db", std::process::id()));
        let path = file.to_string_lossy().into_owned();
        let mut old = Connection::open(&path).unwrap();
        old.execute(&schema::TABLES.replace(" genre_id INTEGER,\n    title_key", "\n    title_key")).unwrap();
        old.execute("INSERT INTO files (_data) VALUES ('/a.mp3')").unwrap();
        assert!(old.query("SELECT genre_id FROM files", &[]).is_err());
        drop(old);
        let mut new = open(&path).unwrap();
        assert_eq!((count(&mut new, "files"), count(&mut new, "genres")), (1, 0));
        drop(new);
        std::fs::remove_file(file).unwrap();
    }
}
