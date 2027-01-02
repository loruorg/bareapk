//! `DownloadManager`: files that the system fetches for an app. The app writes a row, a thread fills the file, and the row
//! and a broadcast tell how it went.

mod place;
mod rules;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use bareapk_os::Fd;
use bareapk_os::abi::{AT_FDCWD, O_CLOEXEC, O_CREAT, O_TRUNC, O_WRONLY};
use bareapk_sql::{Connection, Value};
use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::Mutex;

use super::documents::{STORAGE, open_flags};
use super::rows::{answer, ask, failed, make_tables, open_base, text_of, values_of};
use super::{Provider, Query, Uri};
use crate::java;
use crate::natives::os::binder;
use crate::session::Session;

/// `Downloads.Impl.STATUS_*`.
const PENDING: i64 = 190;
const RUNNING: i64 = 192;
const SUCCESS: i64 = 200;
const EXISTS: i64 = 488;
const CANCELED: i64 = 490;
const FILE_ERROR: i64 = 492;
const HTTP_ERROR: i64 = 495;
/// `Downloads.Impl.DESTINATION_FILE_URI`.
const TO_FILE: i64 = 4;
/// Time between two changes of the row while a file grows.
const STEP: Duration = Duration::from_millis(400);
/// How long the server may be silent, in milliseconds.
const SILENCE: i32 = 30_000;

/// The names behind `AS` are those of `DownloadManager`.
const TABLES: &str = "
CREATE TABLE IF NOT EXISTS rows (
    _id INTEGER PRIMARY KEY AUTOINCREMENT, uri TEXT, method INTEGER, entity TEXT, no_integrity INTEGER, hint TEXT, _data TEXT,
    mimetype TEXT, destination INTEGER, visibility INTEGER, control INTEGER, status INTEGER, numfailed INTEGER DEFAULT 0,
    lastmod INTEGER, notificationpackage TEXT, notificationclass TEXT, notificationextras TEXT, cookiedata TEXT,
    useragent TEXT, referer TEXT, total_bytes INTEGER DEFAULT -1, current_bytes INTEGER DEFAULT 0, etag TEXT, uid INTEGER,
    otheruid INTEGER, title TEXT DEFAULT '', description TEXT DEFAULT '', is_public_api INTEGER,
    allow_roaming INTEGER, allowed_network_types INTEGER, allow_metered INTEGER, is_visible_in_downloads_ui INTEGER DEFAULT 1,
    bypass_recommended_size_limit INTEGER DEFAULT 0, mediaprovider_uri TEXT, mediastore_uri TEXT, scanned INTEGER,
    deleted INTEGER DEFAULT 0, errorMsg TEXT, lastUpdateSrc INTEGER, allow_write INTEGER DEFAULT 0, flags INTEGER DEFAULT 0
);
CREATE TABLE IF NOT EXISTS request_headers (id INTEGER PRIMARY KEY, download_id INTEGER, header TEXT, value TEXT);
CREATE VIEW IF NOT EXISTS downloads AS SELECT *, _data AS local_filename, mimetype AS media_type, total_bytes AS total_size,
    lastmod AS last_modified_timestamp, current_bytes AS bytes_so_far, 'placeholder' AS local_uri, 'placeholder' AS reason
    FROM rows;
";

/// `Downloads.Impl.DESTINATION_NON_DOWNLOADMANAGER_DOWNLOAD`: the app has fetched the file itself.
const OF_APP: i64 = 6;

/// Columns that a request may set.
const WANTED: [&str; 17] = [
    "uri",
    "hint",
    "destination",
    "mimetype",
    "visibility",
    "notificationpackage",
    "title",
    "description",
    "is_public_api",
    "allowed_network_types",
    "allow_roaming",
    "allow_metered",
    "is_visible_in_downloads_ui",
    "scanned",
    "flags",
    "useragent",
    "allow_write",
];

struct State {
    session: Arc<Session>,
    base: Mutex<Connection>,
    /// Downloads that run, with the sign that ends them.
    running: Mutex<HashMap<i64, Arc<AtomicBool>>>,
}

pub(super) struct Downloads(Arc<State>);

fn now(env: &Env) -> i64 {
    env.vm().os().wall_millis()
}

/// The number in `content://downloads/my_downloads/5`.
fn number(uri: &Uri) -> Option<i64> {
    uri.path.get(1)?.parse().ok()
}

impl State {
    fn sql(&self, env: &Env, sql: &str, values: &[Value]) -> Result<Vec<Vec<Value>>, Thrown> {
        ask(env, &self.base, |base| base.query(sql, values)).map_err(|e| failed(env, &e))
    }

    fn set(&self, env: &Env, id: i64, status: i64, done: i64) -> Result<(), Thrown> {
        let values = [Value::Int(status), Value::Int(done), Value::Int(now(env)), Value::Int(id)];
        self.sql(env, "UPDATE rows SET status = ?, current_bytes = ?, lastmod = ? WHERE _id = ?", &values)?;
        self.tell(env, id)
    }

    /// Tells those who watch the row.
    fn tell(&self, env: &Env, id: i64) -> Result<(), Thrown> {
        for list in ["my_downloads", "all_downloads"] {
            let uri = Uri::object(env, &format!("content://downloads/{list}/{id}"))?;
            crate::services::content::changed(env, uri)?;
        }
        Ok(())
    }

    /// The file for a download, with all folders above it.
    fn place(&self, env: &Env, id: i64, hint: &str, to_file: bool) -> String {
        let path = match hint.strip_prefix("file://").filter(|_| to_file) {
            Some(path) => super::decode(path).replacen("/sdcard/", &format!("{STORAGE}/"), 1),
            None => format!("{}/cache/downloads/{id}", self.session.app.data_dir()),
        };
        for (at, _) in path.match_indices('/').skip(1) {
            // Folders that exist are fine. If one is missing after this, the file cannot be made, which is reported.
            let _ = env.disk(|os| os.mkdirat(AT_FDCWD, &path[..at], 0o770));
        }
        path
    }

    /// Fetches a file and keeps the row up to date. Gives the last status.
    fn fetch(&self, env: &Env, id: i64, stop: &AtomicBool) -> Result<i64, Thrown> {
        let sql = "SELECT uri, hint, destination, useragent FROM rows WHERE _id = ?";
        let rows = self.sql(env, sql, &[Value::Int(id)])?;
        let Some(row) = rows.first() else { return Ok(CANCELED) };
        let text = |i: usize| row[i].to_text().text().into_owned();
        let path = self.place(env, id, &text(1), row[2].to_int() == TO_FILE);
        if row[2].to_int() == TO_FILE && env.disk(|os| os.stat(&path)).is_ok() {
            return Ok(EXISTS);
        }
        rules::follow(env, self.session.app.package())?;
        let url = env.new_object("java/net/URL", "(Ljava/lang/String;)V", (env.new_string(&text(0))?,))?;
        let connection: Ref = env.call(url, "openConnection", "()Ljava/net/URLConnection;", ())?;
        for name in ["setConnectTimeout", "setReadTimeout"] {
            env.call::<()>(connection, name, "(I)V", (SILENCE,))?;
        }
        let headers = "SELECT header, value FROM request_headers WHERE download_id = ?";
        for header in self.sql(env, headers, &[Value::Int(id)])? {
            let pair =
                (env.new_string(&header[0].to_text().text())?, env.new_string(&header[1].to_text().text())?);
            let types = "(Ljava/lang/String;Ljava/lang/String;)V";
            env.call::<()>(connection, "addRequestProperty", types, pair)?;
        }
        let code: i32 = env.call(connection, "getResponseCode", "()I", ())?;
        if !(200..300).contains(&code) {
            return Ok(code.into());
        }
        let total: i64 = env.call(connection, "getContentLengthLong", "()J", ())?;
        let mime = java::string(env, env.call(connection, "getContentType", "()Ljava/lang/String;", ())?)?;
        let mime = mime.map(|m| m.split(';').next().unwrap_or_default().trim().to_owned());
        let sql =
            "UPDATE rows SET _data = ?, total_bytes = ?, mimetype = coalesce(mimetype, ?) WHERE _id = ?";
        let mime = mime.map_or(Value::Null, |m| Value::from(m.as_str()));
        self.sql(env, sql, &[Value::from(path.as_str()), Value::Int(total), mime, Value::Int(id)])?;
        self.set(env, id, RUNNING, 0)?;
        let flags = O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC;
        let Ok(fd) = env.disk(|os| os.open(&path, flags, 0o660)) else { return Ok(FILE_ERROR) };
        let done = self.copy(env, id, connection, fd, stop);
        // Errors of writing were seen when it was written.
        let _ = env.vm().os().close(fd);
        let (status, length) = done?;
        self.set(env, id, RUNNING, length)?;
        if status == SUCCESS && total < 0 {
            let values = [Value::Int(length), Value::Int(id)];
            self.sql(env, "UPDATE rows SET total_bytes = ? WHERE _id = ?", &values)?;
        }
        Ok(status)
    }

    fn copy(
        &self,
        env: &Env,
        id: i64,
        connection: Ref,
        fd: Fd,
        stop: &AtomicBool,
    ) -> Result<(i64, i64), Thrown> {
        let input: Ref = env.call(connection, "getInputStream", "()Ljava/io/InputStream;", ())?;
        let buffer = env.new_array::<i8>(64 << 10)?;
        let (mut length, mut told) = (0, Instant::now());
        loop {
            if stop.load(Ordering::Relaxed) {
                return Ok((CANCELED, length));
            }
            let count: i32 = env.call(input, "read", "([B)I", (buffer,))?;
            if count < 0 {
                env.call::<()>(input, "close", "()V", ())?;
                return Ok((SUCCESS, length));
            }
            let mut bytes = vec![0i8; count as usize];
            env.elements::<i8>(buffer)?.read(0, &mut bytes);
            let bytes: Vec<u8> = bytes.into_iter().map(|b| b as u8).collect();
            let mut rest = &bytes[..];
            while !rest.is_empty() {
                match env.disk(|os| os.write(fd, rest)) {
                    Ok(written) => rest = &rest[written.min(rest.len())..],
                    Err(_) => return Ok((FILE_ERROR, length)),
                }
            }
            length += i64::from(count);
            if told.elapsed() > STEP {
                self.set(env, id, RUNNING, length)?;
                told = Instant::now();
            }
        }
    }

    /// Puts a complete file of a shared folder in the media list, where galleries and players look, and keeps its address.
    fn list_file(&self, env: &Env, id: i64) -> Result<(), Thrown> {
        let rows = self.sql(env, "SELECT _data FROM rows WHERE _id = ?", &[Value::Int(id)])?;
        let path = rows.first().map(|row| row[0].to_text().text().into_owned()).unwrap_or_default();
        let resolver = super::batch::resolver(env)?;
        if resolver.is_null() || !place::is_listed(&path) {
            return Ok(());
        }
        let file = env.new_object("java/io/File", "(Ljava/lang/String;)V", (env.new_string(&path)?,))?;
        let types = "(Landroid/content/ContentResolver;Ljava/io/File;)Landroid/net/Uri;";
        let address: Ref =
            env.call_static("android/provider/MediaStore", "scanFile", types, (resolver, file))?;
        let Some(address) = java::string(env, address)? else { return Ok(()) };
        let sql = "UPDATE rows SET mediaprovider_uri = ?1, mediastore_uri = ?1, scanned = 1 WHERE _id = ?2";
        self.sql(env, sql, &[Value::from(address.as_str()), Value::Int(id)]).map(drop)
    }

    /// Runs a download to its end and tells the app.
    fn run(&self, env: &Env, id: i64, stop: &AtomicBool) -> Result<(), Thrown> {
        let status = self.fetch(env, id, stop).unwrap_or_else(|thrown| {
            let text = env.describe(env.catch(thrown));
            self.session.log_error("DownloadManager", &text);
            HTTP_ERROR
        });
        self.running.lock().remove(&id);
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        // The file is there, so the app hears of a success also when the list does not take it.
        if status == SUCCESS
            && let Err(thrown) = self.list_file(env, id)
        {
            let text = env.describe(env.catch(thrown));
            self.session.log_error("DownloadManager", &text);
        }
        let values = [Value::Int(status), Value::Int(now(env)), Value::Int(id)];
        self.sql(env, "UPDATE rows SET status = ?, lastmod = ? WHERE _id = ?", &values)?;
        self.tell(env, id)?;
        let broadcasts = crate::services::activity::broadcasts::broadcasts(env);
        broadcasts.send_system(env, "android.intent.action.DOWNLOAD_COMPLETE", |intent| {
            let types = "(Ljava/lang/String;J)Landroid/content/Intent;";
            env.call::<Ref>(intent, "putExtra", types, (env.new_string("extra_download_id")?, id))?;
            let types = "(Ljava/lang/String;)Landroid/content/Intent;";
            let package = env.new_string(self.session.app.package())?;
            env.call::<Ref>(intent, "setPackage", types, (package,)).map(|_| ())
        })
    }

    /// Starts the thread for a download.
    fn start(self: &Arc<Self>, env: &Env, id: i64) {
        let stop = Arc::new(AtomicBool::new(false));
        self.running.lock().insert(id, stop.clone());
        let (own, vm) = (self.clone(), env.vm().clone());
        let work = move || {
            if let Ok(env) = binder::attach(&vm)
                && let Err(thrown) = own.run(&env, id, &stop)
            {
                let text = env.describe(env.catch(thrown));
                own.session.log_error("DownloadManager", &text);
            }
        };
        if let Err(e) = std::thread::Builder::new().name("download".into()).spawn(work) {
            self.session.log_error("DownloadManager", &format!("no thread for a download: {e}"));
        }
    }
}

impl Downloads {
    pub fn new(env: &Env, session: &Arc<Session>) -> Result<Self, Thrown> {
        let file = session.options.profile.join("downloads.db");
        let open = |path: &str| -> bareapk_sql::Result<Connection> {
            let mut base = open_base(env.vm().os(), path)?;
            make_tables(&mut base, TABLES)?;
            Ok(base)
        };
        // A damaged file loses only the list.
        let base = env
            .blocking(|| open(&file.to_string_lossy()).or_else(|_| open(":memory:")))
            .map_err(|e| failed(env, &e))?;
        let state =
            Arc::new(State { session: session.clone(), base: Mutex::new(base), running: Mutex::default() });
        // Those that the end of the last session cut off begin again.
        let open = "SELECT _id FROM rows WHERE status < 200 AND deleted = 0";
        for row in state.sql(env, open, &[])? {
            state.start(env, row[0].to_int());
        }
        Ok(Downloads(state))
    }

    fn condition(uri: &Uri, query: &Query) -> (String, Vec<Value>) {
        let selection = query.selection.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or("1");
        let own = number(uri).map(|id| format!(" AND _id = {id}")).unwrap_or_default();
        let values = query.arguments.iter().map(|a| Value::from(a.as_str())).collect();
        (format!(" WHERE ({selection}){own}"), values)
    }
}

impl Downloads {
    /// Refuses an app without the network, and a file that the app may not name.
    fn check_place(&self, env: &Env, values: &[(String, Value)]) -> Result<(), Thrown> {
        if !self.0.session.may("android.permission.INTERNET") {
            let text = "INTERNET permission is required to use the download manager";
            return Err(env.throw("java/lang/SecurityException", text));
        }
        let kind = values.iter().find(|(name, _)| name == "destination").map(|(_, value)| value.to_int());
        let path = match kind {
            Some(TO_FILE) => {
                let hint = text_of(values, "hint").unwrap_or_default();
                let Some(path) = hint.strip_prefix("file://") else {
                    return Err(env.throw_argument(&format!("Not a file URI: {hint}")));
                };
                super::decode(path)
            }
            Some(OF_APP) => text_of(values, "_data").unwrap_or_default(),
            _ => return Ok(()),
        };
        if place::may_use(&self.0.session.app, &path) {
            return Ok(());
        }
        Err(env.throw("java/lang/SecurityException", &format!("Unsupported path {path}")))
    }
}

impl Provider for Downloads {
    fn query(&self, env: &Env, uri: &Uri, query: &Query) -> Result<Ref, Thrown> {
        let (condition, values) = Self::condition(uri, query);
        answer(env, &self.0.base, "downloads", &condition, &values, query)
    }

    fn mime(&self, env: &Env, uri: &Uri) -> Result<Option<String>, Thrown> {
        let Some(id) = number(uri) else { return Ok(Some("vnd.android.cursor.dir/download".into())) };
        let rows = self.0.sql(env, "SELECT mimetype FROM rows WHERE _id = ?", &[Value::Int(id)])?;
        Ok(rows.first().filter(|r| r[0] != Value::Null).map(|r| r[0].to_text().text().into_owned()))
    }

    fn insert(&self, env: &Env, _uri: &Uri, values: Ref) -> Result<Ref, Thrown> {
        let values = values_of(env, values)?;
        self.check_place(env, &values)?;
        let known: Vec<&(String, Value)> =
            values.iter().filter(|(n, _)| WANTED.contains(&n.as_str())).collect();
        let mut names: Vec<&str> = known.iter().map(|(n, _)| n.as_str()).collect();
        names.extend(["status", "lastmod", "_data", "total_bytes"]);
        // A file that is there already comes with its status and place.
        let is_done = values.iter().any(|(n, v)| n == "status" && v.to_int() == SUCCESS);
        let status = if is_done { SUCCESS } else { PENDING };
        let data = text_of(&values, "_data").map_or(Value::Null, |d| Value::from(d.as_str()));
        let total =
            values.iter().find(|(n, _)| n == "total_bytes").map_or(Value::Int(-1), |(_, v)| v.clone());
        let sql =
            format!("INSERT INTO rows ({}) VALUES ({})", names.join(", "), vec!["?"; names.len()].join(", "));
        let mut all: Vec<Value> = known.iter().map(|(_, v)| v.clone()).collect();
        all.extend([Value::Int(status), Value::Int(now(env)), data, total]);
        let result = ask(env, &self.0.base, |base| base.query(&sql, &all).map(|_| base.last_insert_rowid()));
        let id = result.map_err(|e| failed(env, &e))?;
        for (_, value) in values.iter().filter(|(n, _)| n.starts_with("http_header_")) {
            let line = value.to_text().text().into_owned();
            if let Some((name, value)) = line.split_once(':') {
                let sql = "INSERT INTO request_headers (download_id, header, value) VALUES (?, ?, ?)";
                self.0.sql(
                    env,
                    sql,
                    &[Value::Int(id), Value::from(name.trim()), Value::from(value.trim())],
                )?;
            }
        }
        if is_done {
            self.0.list_file(env, id)?;
        } else {
            self.0.start(env, id);
        }
        Uri::object(env, &format!("content://downloads/my_downloads/{id}"))
    }

    fn update(&self, env: &Env, uri: &Uri, values: Ref, query: &Query) -> Result<i32, Thrown> {
        let values = values_of(env, values)?;
        let (condition, arguments) = Self::condition(uri, query);
        let rows = self.0.sql(env, &format!("SELECT _id FROM downloads{condition}"), &arguments)?;
        let changes =
            ["title", "description", "visibility", "mimetype", "mediaprovider_uri", "mediastore_uri"];
        for row in &rows {
            let id = row[0].to_int();
            for (name, value) in values.iter().filter(|(n, _)| changes.contains(&n.as_str())) {
                let sql = format!("UPDATE rows SET {name} = ? WHERE _id = ?");
                self.0.sql(env, &sql, &[value.clone(), Value::Int(id)])?;
            }
            // `restartDownload` puts the row back to its start.
            if values.iter().any(|(n, v)| n == "status" && v.to_int() == PENDING) {
                self.0.set(env, id, PENDING, 0)?;
                self.0.start(env, id);
            }
        }
        Ok(rows.len() as i32)
    }

    fn delete(&self, env: &Env, uri: &Uri, query: &Query) -> Result<i32, Thrown> {
        let (condition, arguments) = Self::condition(uri, query);
        let rows = self.0.sql(env, &format!("SELECT _id, _data FROM downloads{condition}"), &arguments)?;
        for row in &rows {
            let id = row[0].to_int();
            if let Some(stop) = self.0.running.lock().remove(&id) {
                stop.store(true, Ordering::Relaxed);
            }
            if row[1] != Value::Null {
                // The row of a file that is gone already goes too.
                let path = row[1].to_text().text().into_owned();
                let _ = env.disk(|os| os.unlinkat(AT_FDCWD, path.as_bytes(), 0));
            }
            self.0.sql(env, "DELETE FROM rows WHERE _id = ?", &[Value::Int(id)])?;
            self.0.sql(env, "DELETE FROM request_headers WHERE download_id = ?", &[Value::Int(id)])?;
            self.0.tell(env, id)?;
        }
        Ok(rows.len() as i32)
    }

    fn open(&self, env: &Env, uri: &Uri, mode: &str) -> Result<Fd, Thrown> {
        let missing = || env.throw("java/io/FileNotFoundException", &format!("No such download: {uri}"));
        let id = number(uri).ok_or_else(missing)?;
        let rows = self.0.sql(env, "SELECT _data FROM rows WHERE _id = ?", &[Value::Int(id)])?;
        let path = rows.first().map(|r| r[0].to_text().text().into_owned()).ok_or_else(missing)?;
        env.disk(|os| os.open(&path, open_flags(mode) & !O_CREAT, 0)).map_err(|_| missing())
    }

    fn call(&self, env: &Env, method: &str, argument: Option<String>, extras: Ref) -> Result<Ref, Thrown> {
        match method {
            // `DownloadManager` asks for a public folder before it writes there.
            "create_external_public_dir" => {
                let folder = if extras.is_null() {
                    argument
                } else {
                    let types = "(Ljava/lang/String;)Ljava/lang/String;";
                    let key = env.new_string("dir_type")?;
                    java::string(env, env.call(extras, "getString", types, (key,))?)?.or(argument)
                };
                let folder = folder.unwrap_or_default();
                if !place::PUBLIC.contains(&folder.as_str()) {
                    return Err(env.throw_state(&format!("Not one of standard directories: {folder}")));
                }
                // A folder that exists is fine.
                let _ = env.disk(|os| os.mkdirat(AT_FDCWD, format!("{STORAGE}/{folder}"), 0o770));
            }
            "mediastore_downloads_deleted" | "revoke_mediastore_uri_perms" => {}
            _ => env.vm().note_missing(&format!("downloads provider, method {method}")),
        }
        Ok(Ref::NULL)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_have_the_names_of_the_manager() {
        let mut base = Connection::open(":memory:").unwrap();
        base.execute(TABLES).unwrap();
        base.execute("INSERT INTO rows (uri, status, total_bytes) VALUES ('http://a', 200, 5)").unwrap();
        let sql = "SELECT local_filename, media_type, total_size, last_modified_timestamp, bytes_so_far, local_uri, reason,
                   mediaprovider_uri, destination, title, description, uri, status, hint, allow_write FROM downloads
                   WHERE deleted != '1' AND status = '200'";
        assert_eq!(base.query(sql, &[]).unwrap()[0][2], Value::Int(5));
        for name in WANTED {
            base.query(&format!("SELECT {name} FROM rows"), &[]).unwrap();
        }
        assert_eq!(number(&Uri::parse("content://downloads/all_downloads/7")), Some(7));
        assert_eq!(number(&Uri::parse("content://downloads/my_downloads")), None);
    }
}
