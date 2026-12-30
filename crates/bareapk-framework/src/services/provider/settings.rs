//! The provider `settings`, which has three tables of names and values.

use std::collections::BTreeMap;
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
}

const NAMES: [&str; 3] = ["system", "secure", "global"];

impl Settings {
    fn new(session: &Session) -> Self {
        let table = |list: &[(&str, &str)]| {
            Mutex::new(list.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect())
        };
        let id = android_id(session);
        Self {
            tables: [
                table(&[
                    ("accelerometer_rotation", "1"),
                    ("font_scale", "1.0"),
                    ("haptic_feedback_enabled", "1"),
                    ("screen_brightness", "128"),
                    ("screen_brightness_mode", "0"),
                    ("screen_off_timeout", "2147483647"),
                    ("sound_effects_enabled", "1"),
                ]),
                table(&[
                    ("accessibility_enabled", "0"),
                    ("android_id", &id),
                    ("default_input_method", "com.bareapk.keyboard/.Service"),
                    ("enabled_input_methods", "com.bareapk.keyboard/.Service"),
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
        }
    }

    /// The values of a table: `system`, `secure` or `global`.
    pub fn all(&self, table: &str) -> Vec<(String, String)> {
        let table = NAMES.iter().position(|n| *n == table).map(|n| &self.tables[n]);
        table.map(|t| t.lock().iter().map(|(n, v)| (n.clone(), v.clone())).collect()).unwrap_or_default()
    }

    pub fn set(&self, table: &str, name: &str, value: Option<&str>) {
        let Some(table) = NAMES.iter().position(|n| *n == table).map(|n| &self.tables[n]) else { return };
        match value {
            Some(value) => table.lock().insert(name.to_owned(), value.to_owned()),
            None => table.lock().remove(name),
        };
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
        let (action, table) = method.split_once('_').unwrap_or((&method, ""));
        let Some(table) = NAMES.iter().position(|n| *n == table).map(|n| &self.tables[n]) else {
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
                let mut table = table.lock();
                match value {
                    Some(value) => table.insert(name, value),
                    None => table.remove(&name),
                };
            }
            "DELETE" => {
                table.lock().remove(&name);
            }
            "LIST" => put_map(env, out, &table.lock().clone())?,
            _ => env.vm().note_missing(&format!("settings provider, method {method}")),
        }
        Ok(out)
    }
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
    let service =
        Service::new(class, "android/os/Binder", &[INTERFACE], settings).method("call", call).build(env)?;
    crate::services::publish(env, service, INTERFACE)
}
