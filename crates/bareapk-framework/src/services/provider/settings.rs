//! The provider `settings`, which has three tables of names and values.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use bareapk_vm::{Env, Ref, Service, Thrown, Vm};
use parking_lot::Mutex;

use super::INTERFACE;
use crate::java;
use crate::session::Session;

type Table = BTreeMap<String, String>;

/// The three tables of settings. Values that nobody set are missing, and the reader has its own default.
pub(crate) struct Settings {
    tables: [Mutex<Table>; 3],
    /// What differs from the values of a new device, for the next session.
    changes: Mutex<Changes>,
    file: PathBuf,
}

/// Values by `table/name`. None stands for one that was removed.
type Changes = BTreeMap<String, Option<String>>;

/// File in the profile with the changes.
const FILE: &str = "settings.json";
/// The keyboard of a device that has no other one.
pub(crate) const NO_KEYBOARD: &str = "com.bareapk.keyboard/.Service";

const NAMES: [&str; 3] = ["system", "secure", "global"];

impl Settings {
    fn new(session: &Session) -> Self {
        let table = |list: &[(&str, &str)]| {
            Mutex::new(list.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect())
        };
        let id = android_id(session);
        let file = session.options.profile.join(FILE);
        // Without the file, the device has the settings of a new one.
        let changes: Changes =
            std::fs::read(&file).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default();
        let out = Self {
            file,
            changes: Mutex::default(),
            tables: [
                table(&[
                    ("accelerometer_rotation", "1"),
                    ("font_scale", "1.0"),
                    ("haptic_feedback_enabled", "1"),
                    ("screen_brightness", "128"),
                    ("screen_brightness_mode", "0"),
                    ("screen_off_timeout", "2147483647"),
                    ("sound_effects_enabled", "1"),
                    ("vibrate_when_ringing", "0"),
                ]),
                table(&[
                    ("accessibility_enabled", "0"),
                    ("android_id", &id),
                    ("default_input_method", NO_KEYBOARD),
                    ("enabled_input_methods", NO_KEYBOARD),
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
            ],
        };
        for (name, value) in &changes {
            if let Some((table, name)) = name.split_once('/') {
                out.put(table, name, value.as_deref());
            }
        }
        *out.changes.lock() = changes;
        out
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

    pub fn set(&self, table: &str, name: &str, value: Option<&str>) {
        self.put(table, name, value);
        let mut changes = self.changes.lock();
        changes.insert(format!("{table}/{name}"), value.map(str::to_owned));
        // A profile that cannot be written loses this only at its next start.
        if let Ok(text) = serde_json::to_vec(&*changes) {
            let _ = std::fs::write(&self.file, text);
        }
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
        let (action, place) = method.split_once('_').unwrap_or((&method, ""));
        let Some(table) = NAMES.iter().position(|n| *n == place).map(|n| &self.tables[n]) else {
            // Device configuration has no values, and a list says so with an empty map.
            if action == "LIST" {
                put_map(env, out, &BTreeMap::new())?;
            }
            return Ok(out);
        };
        let name = name.unwrap_or_default();
        match action {
            "GET" => {
                let value = table.lock().get(&name).cloned();
                put_text(env, out, "value", value.as_deref())?;
            }
            "PUT" => {
                let key = env.new_string("value")?;
                let value = if extras.is_null() {
                    Ref::NULL
                } else {
                    env.call(extras, "getString", "(Ljava/lang/String;)Ljava/lang/String;", (key,))?
                };
                let value = value.non_null().map(|v| env.string(v)).transpose()?;
                self.set(place, &name, value.as_deref());
                changed(env, place, &name)?;
            }
            "DELETE" => {
                self.set(place, &name, None);
                changed(env, place, &name)?;
            }
            "LIST" => put_map(env, out, &table.lock().clone())?,
            _ => env.vm().note_missing(&format!("settings provider, method {method}")),
        }
        Ok(out)
    }
}

/// Tells those who watch a value that it is another one.
pub(crate) fn changed(env: &Env, table: &str, name: &str) -> Result<(), Thrown> {
    let uri = env.new_string(&format!("content://settings/{table}/{name}"))?;
    let types = "(Ljava/lang/String;)Landroid/net/Uri;";
    crate::services::content::changed(env, env.call_static("android/net/Uri", "parse", types, (uri,))?)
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

/// The place of the settings in the extensions of a runtime.
#[derive(Default)]
struct Slot(std::sync::OnceLock<Arc<Settings>>);

/// The settings of a session.
pub(crate) fn of(vm: &Arc<Vm>) -> Option<Arc<Settings>> {
    let session = crate::session::of(vm)?;
    Some(vm.extension::<Slot>().0.get_or_init(|| Arc::new(Settings::new(&session))).clone())
}

pub(super) fn make(env: &Env, session: &Arc<Session>) -> Result<Ref, Thrown> {
    let class = "com/bareapk/service/settings_provider";
    let settings = of(env.vm()).unwrap_or_else(|| Arc::new(Settings::new(session)));
    let call = |s: &Arc<Settings>, env: &Env, source: Ref, authority: Ref, method, name, extras: Ref| {
        s.call(env, source, authority, method, name, extras)
    };
    // The tables have the names of sounds and pictures. There are no files behind them.
    let no_file = |_: &Arc<Settings>, env: &Env| -> Result<Ref, Thrown> {
        Err(env.throw("java/io/FileNotFoundException", "the device has no such sound"))
    };
    let service = Service::new(class, "android/os/Binder", &[INTERFACE], settings)
        .method("call", call)
        .method("openFile", no_file)
        .method("openAssetFile", no_file)
        .method("openTypedAssetFile", no_file)
        .build(env)?;
    crate::services::publish(env, service, INTERFACE)
}
