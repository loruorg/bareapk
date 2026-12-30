//! Content providers of the system. The first one is `settings`.

use std::collections::BTreeMap;
use std::sync::Arc;

use bareapk_vm::{Env, Global, Ref, Service, Thrown};
use parking_lot::Mutex;

use crate::java;
use crate::session::Session;

const INTERFACE: &str = "android/content/IContentProvider";

/// `ContentProviderHolder` for an authority, or null when no provider has it.
pub(crate) fn holder(env: &Env, session: &Arc<Session>, authority: &str) -> Result<Ref, Thrown> {
    let providers = &session.app.manifest.providers;
    let (info, provider) =
        if let Some(own) = providers.iter().find(|p| p.authorities.iter().any(|a| a == authority)) {
            // The app makes its own provider when it gets no object here.
            (super::package::info::component(env, session, own, 0)?, Ref::NULL)
        } else if authority == "settings" {
            let info = env.new_object("android/content/pm/ProviderInfo", "()V", ())?;
            java::set_text(env, info, "authority", Some(authority))?;
            java::set_text(env, info, "name", Some("com.android.providers.settings.SettingsProvider"))?;
            java::set_text(env, info, "packageName", Some("com.android.providers.settings"))?;
            env.set_field(info, "exported", true)?;
            let app = env.new_object("android/content/pm/ApplicationInfo", "()V", ())?;
            java::set_text(env, app, "packageName", Some("com.android.providers.settings"))?;
            env.set_field(app, "uid", 1000)?;
            env.set_field(info, "applicationInfo", app)?;
            (info, settings(env, session)?)
        } else {
            env.vm().note_missing(&format!("content provider {authority}"));
            return Ok(Ref::NULL);
        };
    let text = "(Landroid/content/pm/ProviderInfo;)V";
    let holder = env.new_object("android/app/ContentProviderHolder", text, (info,))?;
    env.set_field(holder, "provider", provider)?;
    env.set_field(holder, "noReleaseNeeded", true)?;
    Ok(holder)
}

type Table = BTreeMap<String, String>;

/// The three tables of settings. Values that nobody set are missing, and the reader has its own default.
pub(crate) struct Settings {
    tables: [Mutex<Table>; 3],
}

#[derive(Default)]
struct Slot(Mutex<Option<Arc<Global>>>);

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

fn settings(env: &Env, session: &Arc<Session>) -> Result<Ref, Thrown> {
    let slot = env.vm().extension::<Slot>();
    let known = slot.0.lock().clone();
    if let Some(known) = known {
        return Ok(known.get(env));
    }
    let class = "com/bareapk/service/settings_provider";
    let service = Service::new(class, "android/os/Binder", &[INTERFACE], Settings::new(session))
        .method("call", Settings::call)
        .build(env)?;
    let service = super::publish(env, service, INTERFACE)?;
    *slot.0.lock() = Some(Arc::new(env.global(service)));
    Ok(service)
}
