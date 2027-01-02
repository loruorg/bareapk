//! The provider `settings`, which has three tables of names and values, and one for `DeviceConfig`.

mod usual;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use bareapk_sql::{Connection, Value};
use bareapk_vm::{Env, Ref, Thrown, Vm};
use parking_lot::Mutex;

use super::media::{is_sound, usual_sounds};
use super::rows::{Condition, answer, failed, text_of, values_of};
use super::{INTERFACE, Query, Uri};
use crate::phone::packages::keyboard;
use crate::processes::News;
use crate::services::input_method::id_of;
use crate::services::{accessibility, effects, input_method, switched};
use crate::session::Session;
use crate::{java, kept, phone};

type Table = BTreeMap<String, String>;

/// The tables of settings. Values that nobody set are missing, and the reader has its own default.
pub(crate) struct Settings {
    tables: [Mutex<Table>; 4],
    /// What differs from the values of a new device, for the next session.
    changes: Mutex<Changes>,
    file: PathBuf,
    config_version: AtomicU32,
    /// The rows that the phone says, with what would be there without it.
    covered: Mutex<BTreeMap<(&'static str, String), Option<String>>>,
}

/// Values by `table/name`. None stands for one that was removed.
type Changes = BTreeMap<String, Option<String>>;

/// File in the profile with the changes.
const FILE: &str = "settings.json";
/// The keyboard of a device that has no other one. A phone with other apps has one of those.
pub(crate) fn no_keyboard(session: &Session) -> String {
    let of_phone = keyboard(&session.device.phone()).map(|(package, class)| id_of(package, class));
    of_phone.unwrap_or_else(|| "com.bareapk.keyboard/.Service".to_owned())
}

const NAMES: [&str; 4] = ["system", "secure", "global", CONFIG];
/// The table of `DeviceConfig`. Its names are `namespace/name`.
const CONFIG: &str = "config";

impl Settings {
    /// `changes` are those of the file. Without it, the device has the settings of a new one.
    fn new(session: &Session, file: PathBuf, changes: Changes) -> Self {
        let table = |list: &[(&str, &str)]| {
            Mutex::new(list.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect())
        };
        let (id, keyboard) = (android_id(session), no_keyboard(session));
        let out = Self {
            file,
            config_version: AtomicU32::new(1),
            changes: Mutex::default(),
            covered: Mutex::default(),
            tables: [
                table(&[
                    ("accelerometer_rotation", "1"),
                    ("font_scale", "1.0"),
                    ("haptic_feedback_enabled", "1"),
                    ("screen_brightness", "128"),
                    ("screen_brightness_mode", "0"),
                    ("screen_off_timeout", "2147483647"),
                    ("show_password", "1"),
                    ("sound_effects_enabled", "1"),
                    ("vibrate_when_ringing", "0"),
                ]),
                table(&[
                    ("accessibility_enabled", "0"),
                    ("android_id", &id),
                    ("default_input_method", &keyboard),
                    ("enabled_input_methods", &keyboard),
                    ("location_mode", "3"),
                    ("long_press_timeout", "400"),
                    ("multi_press_timeout", "300"),
                    ("show_ime_with_hard_keyboard", "0"),
                    ("ui_night_mode", "1"),
                    ("user_setup_complete", "1"),
                ]),
                table(&[
                    ("adb_enabled", "0"),
                    ("airplane_mode_on", "0"),
                    ("animator_duration_scale", "1.0"),
                    ("auto_time", "1"),
                    ("auto_time_zone", "1"),
                    ("development_settings_enabled", "0"),
                    ("device_name", "BareAPK"),
                    ("device_provisioned", "1"),
                    ("mode_ringer", "2"),
                    ("transition_animation_scale", "1.0"),
                    ("wifi_on", "1"),
                    ("window_animation_scale", "1.0"),
                    ("zen_mode", "0"),
                ]),
                table(&[]),
            ],
        };
        for (table, rows) in usual::TABLES {
            for (name, value) in rows {
                out.put(table, name, Some(value));
            }
        }
        for (name, address) in usual_sounds(&session.os) {
            out.put("system", name, Some(&address));
            out.put("system", &format!("{name}_set"), Some("1"));
        }
        for (name, value) in &changes {
            if let Some((table, name)) = name.split_once('/') {
                out.put(table, name, value.as_deref());
            }
        }
        *out.changes.lock() = changes;
        out.take_phone(&phone::rows(session, &session.device.phone()));
        out
    }

    /// Takes what the phone says in the tables, and gives the rows that are different now. What it said before and not any more goes
    /// back to what was there without it. Nothing of this is kept: the phone says it again at the next start.
    pub fn take_phone(&self, rows: &[phone::Row]) -> Vec<(&'static str, String)> {
        let mut covered = self.covered.lock();
        let mut all = Vec::new();
        let is_said =
            |(table, name): &(&str, String)| rows.iter().any(|(of, known, _)| of == table && known == name);
        let gone: Vec<_> = covered.keys().filter(|place| !is_said(place)).cloned().collect();
        for place in gone {
            let (table, name) = &place;
            let before = covered.remove(&place).flatten();
            self.put(table, name, before.as_deref());
            all.push(place);
        }
        for (table, name, value) in rows {
            let now = self.get(table, name);
            covered.entry((*table, name.clone())).or_insert_with(|| now.clone());
            if now.as_ref() != Some(value) {
                self.put(table, name, Some(value));
                all.push((*table, name.clone()));
            }
        }
        all
    }

    fn put(&self, table: &str, name: &str, value: Option<&str>) {
        let Some(table) = NAMES.iter().position(|n| *n == table).map(|n| &self.tables[n]) else { return };
        match value {
            Some(value) => table.lock().insert(name.to_owned(), value.to_owned()),
            None => table.lock().remove(name),
        };
    }

    /// The values of a table: `system`, `secure` or `global`.
    pub fn all(&self, table: &str) -> Vec<(String, String)> {
        let table = NAMES.iter().position(|n| *n == table).map(|n| &self.tables[n]);
        table.map(|t| t.lock().iter().map(|(n, v)| (n.clone(), v.clone())).collect()).unwrap_or_default()
    }

    pub fn get(&self, table: &str, name: &str) -> Option<String> {
        let table = NAMES.iter().position(|n| *n == table).map(|n| &self.tables[n])?;
        table.lock().get(name).cloned()
    }

    /// Counts the changes of `DeviceConfig`.
    pub fn config_version(&self) -> u32 {
        self.config_version.load(Ordering::Relaxed)
    }

    pub fn set(&self, table: &str, name: &str, value: Option<&str>) {
        self.put(table, name, value);
        if table == CONFIG {
            self.config_version.fetch_add(1, Ordering::Relaxed);
        }
        let mut changes = self.changes.lock();
        changes.insert(format!("{table}/{name}"), value.map(str::to_owned));
        kept::write(&self.file, &*changes);
    }

    /// `GET_secure`, `PUT_system`, `DELETE_global`, `LIST_global` and others.
    fn call(
        &self,
        env: &Env,
        _source: Ref,
        _authority: Ref,
        method: String,
        name: Option<String>,
        extras: Ref,
    ) -> Result<Ref, Thrown> {
        let out = env.new_object("android/os/Bundle", "()V", ())?;
        let (action, place) = method.rsplit_once('_').unwrap_or((&method, ""));
        let Some(table) = NAMES.iter().position(|n| *n == place).map(|n| &self.tables[n]) else {
            env.vm().note_missing(&format!("settings provider, method {method}"));
            return Ok(out);
        };
        let name = name.unwrap_or_default();
        if ["PUT", "DELETE", "SET_ALL", "RESET"].contains(&action) {
            check_write(env, place)?;
        }
        let extra = |name: &str| -> Result<Option<String>, Thrown> {
            if extras.is_null() {
                return Ok(None);
            }
            let types = "(Ljava/lang/String;)Ljava/lang/String;";
            java::string(env, env.call(extras, "getString", types, (env.new_string(name)?,))?)
        };
        match action {
            "GET" => {
                let mut value = table.lock().get(&name).cloned();
                if (place, name.as_str()) == ("secure", accessibility::SETTING)
                    && let Some(services) = accessibility::of(env.vm())
                {
                    value = services.with_reader(value);
                }
                put_text(env, out, "value", value.as_deref())?;
            }
            "PUT" => {
                self.set(place, &name, extra("value")?.as_deref());
                changed(env, place, &name)?;
            }
            "DELETE" => {
                let was_there = table.lock().contains_key(&name);
                self.set(place, &name, None);
                changed(env, place, &name)?;
                put_int(env, out, "result_rows_deleted", was_there.into())?;
            }
            "LIST" => {
                let prefix = extra("_prefix")?.unwrap_or_default();
                let mut all = table.lock().clone();
                all.retain(|name, _| name.starts_with(&prefix));
                put_map(env, out, &all)?;
            }
            "SET_ALL" => {
                let prefix = extra("_prefix")?.unwrap_or_default();
                let flags: Ref = env.call(
                    extras,
                    "getSerializable",
                    "(Ljava/lang/String;)Ljava/io/Serializable;",
                    (env.new_string("_flags")?,),
                )?;
                self.set_group(env, place, &prefix, read_map(env, flags)?)?;
                // `Settings.SET_ALL_RESULT_SUCCESS`.
                put_int(env, out, "config_set_all_return", 1)?;
            }
            // Only the values that somebody has set are here, and `DeviceConfig` marks none of them as its default.
            "RESET" => {}
            _ => env.vm().note_missing(&format!("settings provider, method {method}")),
        }
        Ok(out)
    }
}

impl Settings {
    /// Gives a table exactly these values among those whose names begin with `prefix`.
    fn set_group(&self, env: &Env, table: &str, prefix: &str, new: Table) -> Result<(), Thrown> {
        let old = self.all(table).into_iter().filter(|(name, _)| name.starts_with(prefix));
        for (name, _) in old.filter(|(name, _)| !new.contains_key(name)) {
            self.set(table, &name, None);
            changed(env, table, &name)?;
        }
        for (name, value) in new {
            self.set(table, &name, Some(&value));
            changed(env, table, &name)?;
        }
        Ok(())
    }

    /// The table that an address names, and perhaps the name of a value.
    fn target<'a>(env: &Env, uri: &'a Uri) -> Result<(&'static str, Option<&'a str>), Thrown> {
        let mut parts = uri.path.iter().map(String::as_str);
        let table = parts.next().unwrap_or_default();
        let known = NAMES.iter().find(|n| **n == table);
        let known = known.ok_or_else(|| env.throw_argument(&format!("Bad root path: {table}")))?;
        Ok((*known, parts.next()))
    }

    /// Answers a question to a table with a `Cursor`.
    fn query(&self, env: &Env, _: Ref, uri: Ref, columns: Ref, bundle: Ref) -> Result<Ref, Thrown> {
        let (uri, query) = (Uri::read(env, uri)?, Query::read(env, columns, bundle)?);
        let (table, name) = Self::target(env, &uri)?;
        let base = Mutex::new(self.as_database(table).map_err(|e| failed(env, &e))?);
        let (condition, values) = named(name).with(&query);
        answer(env, &base, "settings", &condition, &values, &query)
    }

    /// The values of a table as rows, for conditions in SQL.
    fn as_database(&self, table: &str) -> bareapk_sql::Result<Connection> {
        let mut base = Connection::open(":memory:")?;
        base.execute("CREATE TABLE settings (_id INTEGER PRIMARY KEY, name TEXT, value TEXT)")?;
        for (name, value) in self.all(table) {
            let row = [Value::from(name.as_str()), Value::from(value.as_str())];
            base.query("INSERT INTO settings (name, value) VALUES (?, ?)", &row)?;
        }
        Ok(base)
    }

    /// Gives the values that an address and a condition name another content, or takes them away. Gives their number.
    fn replace(&self, env: &Env, uri: Ref, bundle: Ref, value: Option<&str>) -> Result<i32, Thrown> {
        let (uri, query) = (Uri::read(env, uri)?, Query::read(env, Ref::NULL, bundle)?);
        let (table, name) = Self::target(env, &uri)?;
        check_write(env, table)?;
        let (condition, values) = named(name).with(&query);
        let find =
            || self.as_database(table)?.query(&format!("SELECT name FROM settings{condition}"), &values);
        let rows = find().map_err(|e| failed(env, &e))?;
        for row in &rows {
            let name = row[0].to_text().text().into_owned();
            self.set(table, &name, value);
            changed(env, table, &name)?;
        }
        Ok(rows.len() as i32)
    }

    /// Opens the sound for calls, messages or alarms. The setting has its address, and `ringtone_cache` is the same as
    /// `ringtone`.
    fn sound(&self, env: &Env, session: &Arc<Session>, source: Ref, uri: Ref) -> Result<Ref, Thrown> {
        let uri = Uri::read(env, uri)?;
        let (table, name) = Self::target(env, &uri)?;
        let name = name.unwrap_or_default();
        let name = name.strip_suffix("_cache").unwrap_or(name);
        let is_sound = table == "system" && is_sound(name);
        let address = is_sound.then(|| self.get(table, name)).flatten();
        // A person can also choose silence, and then there is no address.
        let Some(address) = address.filter(|a| a.starts_with("content://media/")) else {
            let text = format!("no sound is chosen for {uri}");
            return Err(env.throw("java/io/FileNotFoundException", &text));
        };
        let media = super::system(env, session, "media")?.unwrap_or(Ref::NULL);
        let types = "(Landroid/content/AttributionSource;Landroid/net/Uri;Ljava/lang/String;\
                     Landroid/os/ICancellationSignal;)Landroid/os/ParcelFileDescriptor;";
        let (at, mode) = (Uri::object(env, &address)?, env.new_string("r")?);
        env.call(media, "openFile", types, (source, at, mode, Ref::NULL))
    }

    /// Sets the value that `ContentValues` have, and gives its address.
    fn insert(&self, env: &Env, _: Ref, uri: Ref, values: Ref) -> Result<Ref, Thrown> {
        let uri = Uri::read(env, uri)?;
        let (table, _) = Self::target(env, &uri)?;
        check_write(env, table)?;
        let values = values_of(env, values)?;
        let Some(name) = text_of(&values, "name").filter(|n| !n.is_empty()) else { return Ok(Ref::NULL) };
        self.set(table, &name, text_of(&values, "value").as_deref());
        changed(env, table, &name)?;
        Uri::object(env, &format!("content://settings/{table}/{name}"))
    }
}

/// The condition for the value that an address names.
fn named(name: Option<&str>) -> Condition {
    name.map_or_else(Condition::default, |name| Condition::new("name = ?", vec![Value::from(name)]))
}

fn mime(env: &Env, uri: Ref) -> Result<String, Thrown> {
    let uri = Uri::read(env, uri)?;
    let (table, name) = Settings::target(env, &uri)?;
    let kind = if name.is_some() { "item" } else { "dir" };
    Ok(format!("vnd.android.cursor.{kind}/{table}"))
}

/// Each app may read all settings, and hears why it may not change one.
fn check_write(env: &Env, table: &str) -> Result<(), Thrown> {
    const SECURE: &str = "android.permission.WRITE_SECURE_SETTINGS";
    const SYSTEM: &str = "android.permission.WRITE_SETTINGS";
    const OF_CONFIG: &str = "android.permission.WRITE_DEVICE_CONFIG";
    let session = crate::session::session(env);
    let may = match table {
        CONFIG => session.may(OF_CONFIG),
        "system" => session.may(SECURE) || session.may(SYSTEM),
        _ => session.may(SECURE),
    };
    if may {
        return Ok(());
    }
    let text = if table == CONFIG {
        format!("Permission denial to mutate flag, must have {OF_CONFIG}")
    } else if table == "system" {
        format!("{} was not granted  this permission: {SYSTEM}.", session.app.package())
    } else {
        format!("Permission denial: writing to settings requires:{SECURE}")
    };
    Err(env.throw("java/lang/SecurityException", &text))
}

/// Tells those who watch a value that it is another one.
pub(crate) fn changed(env: &Env, table: &str, name: &str) -> Result<(), Thrown> {
    let session = crate::session::session(env);
    let news = News::Setting { table: table.to_owned(), name: name.to_owned() };
    session.processes.tell(&session, &news);
    if table == "secure" {
        switched::follow(env, name);
    }
    changed_elsewhere(env, table, name);
    let uri = env.new_string(&format!("content://settings/{table}/{name}"))?;
    let types = "(Ljava/lang/String;)Landroid/net/Uri;";
    crate::services::content::changed(env, env.call_static("android/net/Uri", "parse", types, (uri,))?)
}

/// What each process does after a change. The one that has made it does the rest for all.
pub(crate) fn changed_elsewhere(env: &Env, table: &str, name: &str) {
    effects::follow(env, table, name);
    if (table, name) == ("secure", input_method::CHOSEN) {
        // The text field that has the focus is in one of the processes, and that one asks for the keyboard.
        env.ignore(input_method::keyboards(env).changed(env));
    }
}

fn put_int(env: &Env, bundle: Ref, key: &str, value: i32) -> Result<(), Thrown> {
    env.call(bundle, "putInt", "(Ljava/lang/String;I)V", (env.new_string(key)?, value))
}

/// The names and values of a `Map` of texts.
fn read_map(env: &Env, map: Ref) -> Result<Table, Thrown> {
    let mut out = Table::new();
    if map.is_null() {
        return Ok(out);
    }
    let entries: Ref = env.call(map, "entrySet", "()Ljava/util/Set;", ())?;
    let entries: Ref = env.call(entries, "toArray", "()[Ljava/lang/Object;", ())?;
    for entry in env.elements::<Ref>(entries)?.iter() {
        let part = |name: &str| java::string(env, env.call(entry, name, "()Ljava/lang/Object;", ())?);
        if let (Some(name), Some(value)) = (part("getKey")?, part("getValue")?) {
            out.insert(name, value);
        }
    }
    Ok(out)
}

fn put_text(env: &Env, bundle: Ref, key: &str, value: Option<&str>) -> Result<(), Thrown> {
    let (key, value) = (env.new_string(key)?, java::text(env, value)?);
    env.call(bundle, "putString", "(Ljava/lang/String;Ljava/lang/String;)V", (key, value))
}

/// Puts all values of a table into a `HashMap` below the key that the platform reads.
fn put_map(env: &Env, bundle: Ref, values: &BTreeMap<String, String>) -> Result<(), Thrown> {
    let map = env.new_object("java/util/HashMap", "()V", ())?;
    for (name, value) in values {
        let (name, value) = (env.new_string(name)?, env.new_string(value)?);
        let text = "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;";
        env.call::<Ref>(map, "put", text, (name, value))?;
    }
    let key = env.new_string("value")?;
    env.call(bundle, "putSerializable", "(Ljava/lang/String;Ljava/io/Serializable;)V", (key, map))
}

/// A number for the app on this device. It is made from the folder of the profile, so another profile has another one.
fn android_id(session: &Session) -> String {
    let seed = format!("{}\n{}", session.options.profile.display(), session.app.package());
    let hash =
        |start: u64| seed.bytes().fold(start, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    format!("{:016x}", hash(0xcbf2_9ce4_8422_2325))
}

/// One for all processes of the app.
#[derive(Default)]
struct Slot(std::sync::OnceLock<Arc<Settings>>);

fn of_session(session: &Session) -> Arc<Settings> {
    let make = |file, changes| Arc::new(Settings::new(session, file, changes));
    kept::slot(&session.state::<Slot>().0, || session.options.profile.join(FILE), make).clone()
}

/// The settings of a session.
pub(crate) fn of(vm: &Arc<Vm>) -> Option<Arc<Settings>> {
    crate::session::of(vm).map(|session| of_session(&session))
}

pub(super) fn make(env: &Env, session: &Arc<Session>) -> Result<Ref, Thrown> {
    let class = "com/android/internal/service/settings_provider";
    let settings = of_session(session);
    let call = |s: &Arc<Settings>, env: &Env, source: Ref, authority: Ref, method, name, extras: Ref| {
        s.call(env, source, authority, method, name, extras)
    };
    let own = session.clone();
    let sound = move |s: &Arc<Settings>, env: &Env, source: Ref, uri: Ref| s.sound(env, &own, source, uri);
    let own = sound.clone();
    let part = move |s: &Arc<Settings>, env: &Env, source: Ref, uri: Ref| {
        super::whole(env, own(s, env, source, uri)?)
    };
    let service = crate::services::object(env, class, INTERFACE, settings)
        .method("call", call)
        .method("query", |s: &Arc<Settings>, env: &Env, source: Ref, uri: Ref, columns: Ref, bundle: Ref| {
            s.query(env, source, uri, columns, bundle)
        })
        .method("insert", |s: &Arc<Settings>, env: &Env, source: Ref, uri: Ref, values: Ref| {
            s.insert(env, source, uri, values)
        })
        .method("update", |s: &Arc<Settings>, env: &Env, _: Ref, uri: Ref, values: Ref, bundle: Ref| {
            let value = text_of(&values_of(env, values)?, "value");
            s.replace(env, uri, bundle, value.as_deref())
        })
        .method("delete", |s: &Arc<Settings>, env: &Env, _: Ref, uri: Ref, bundle: Ref| {
            s.replace(env, uri, bundle, None)
        })
        .method("getType", |_: &Arc<Settings>, env: &Env, _: Ref, uri: Ref| mime(env, uri))
        .method("openFile", sound)
        .method("openAssetFile", part.clone())
        .method("openTypedAssetFile", part)
        .build(env)?;
    crate::services::publish(env, service, INTERFACE)
}
