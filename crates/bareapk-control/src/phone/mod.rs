//! The phone that an app sees: the option `device` of a start.
//!
//! The JSON schema comes from these types, and [`Phone::read`] checks values against it. So each name, each limit and each text is in
//! one place.

mod addresses;
mod battery;
mod change;
mod check;
mod fits;
mod graphics;
mod hardware;
mod identity;
mod media;
mod network;
mod place;
mod records;
mod screen;
mod senses;
mod software;

pub use addresses::read_address;
pub use battery::{Battery, BatteryHealth, BatteryStatus, Plugged};
pub use change::Change;
pub use fits::{PROPERTIES, SETTINGS};
pub use graphics::{Graphics, Vulkan};
pub use hardware::{Abi, Core, Memory, Processor};
pub use identity::{Build, Identity, Properties};
pub use media::{Audio, Codec, Volumes};
pub use network::{
    Bluetooth, Cell, Mobile, MobileType, NearbyWifi, Network, NetworkKind, Paired, PairedKind, Sim, SimState,
    Wifi, WifiSecurity, WifiStandard,
};
pub use place::{Place, Provider, Repeat, Route, RoutePoint};
pub use records::{Call, CallKind, Contact, Event, Message};
pub use screen::{Cutout, Hdr, Screen};
pub use senses::{Camera, CameraLevel, Facing, Sensor};
pub use software::{Clock, Feature, File, OtherApp, Region, Settings, Web};

use std::collections::BTreeMap;
use std::sync::LazyLock;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Failure, FailureKind};

/// The name of the option, with which each path in a message begins.
const ROOT: &str = "device";

/// What can change while an app is open: whole parts, and single fields of the others. A list with single fields keeps its
/// entries, and only these fields of them change.
const LIVE: &[&str] = &[
    "battery",
    "place",
    "network",
    "sim",
    "sensors.noise",
    "sensors.values",
    "cameras",
    "bluetooth",
    "apps",
    "settings",
    "region",
    "clock.offset_ms",
    "files",
    "contacts",
    "messages",
    "calls",
    "calendar",
    "identity.name",
    "memory.available_bytes",
    "memory.storage_free_bytes",
    "screen.brightness",
    "screen.refresh_rate",
    "audio.is_headset_plugged",
    "audio.volumes",
];

/// The phone that an app sees. Each field is optional. A field that is absent stays as it is without `device`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Phone {
    /// Who made the phone and which one it is.
    #[serde(skip_serializing_if = "is_absent")]
    pub identity: Identity,
    /// The system of the phone. It is always Android 14.
    #[serde(skip_serializing_if = "is_absent")]
    pub build: Build,
    /// The processor that apps see.
    #[serde(skip_serializing_if = "is_absent")]
    pub processor: Processor,
    /// Working memory and storage.
    #[serde(skip_serializing_if = "is_absent")]
    pub memory: Memory,
    /// What the graphics card says about itself. The same strings are in `EGL`, `dumpsys SurfaceFlinger` and WebGL.
    #[serde(skip_serializing_if = "is_absent")]
    pub graphics: Graphics,
    /// The screen. With `width`, the app keeps this screen in each window, and its picture is scaled. `width`, `height` and
    /// `density` here and beside `device` at the same time are an error.
    #[serde(skip_serializing_if = "is_absent")]
    pub screen: Screen,
    /// The battery.
    #[serde(skip_serializing_if = "is_absent")]
    pub battery: Battery,
    /// Where the phone is.
    #[serde(skip_serializing_if = "is_absent")]
    pub place: Place,
    /// What the phone is connected to. The way to the internet stays with `proxy` and `offline`, and the public address comes
    /// from there.
    #[serde(skip_serializing_if = "is_absent")]
    pub network: Network,
    /// The SIM card. An app sees each value only with the permission that it needs on a phone.
    #[serde(skip_serializing_if = "is_absent")]
    pub sim: Sim,
    /// All sensors, in order. It takes the place of the usual three.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sensors: Option<Vec<Sensor>>,
    /// All cameras, in order.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cameras: Option<Vec<Camera>>,
    /// `MediaCodecList`, in order. BareAPK plays with its own codec behind the name. A name without one behind it stands in
    /// `not_supported`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codecs: Option<Vec<Codec>>,
    /// Sound.
    #[serde(skip_serializing_if = "is_absent")]
    pub audio: Audio,
    /// Bluetooth.
    #[serde(skip_serializing_if = "is_absent")]
    pub bluetooth: Bluetooth,
    /// `PackageManager` features by name. `true` or a version adds one, `false` takes one away. A feature that BareAPK has no
    /// service for is still shown, and its service says that it is switched off.
    #[serde(skip_serializing_if = "is_absent")]
    pub features: BTreeMap<String, Feature>,
    /// Other apps on the phone. An app sees them by the rules for package visibility. They cannot be opened.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apps: Option<Vec<OtherApp>>,
    /// `Settings` by table. A value that another field makes is an error that names that field.
    #[serde(skip_serializing_if = "is_absent")]
    pub settings: Settings,
    /// Language and time. `locale` and `time_zone` here and beside `device` at the same time are an error.
    #[serde(skip_serializing_if = "is_absent")]
    pub region: Region,
    /// The clock of the phone.
    #[serde(skip_serializing_if = "is_absent")]
    pub clock: Clock,
    /// Web pages in apps. Without these fields all of it comes from `identity`, `build`, `screen`, `region`, `processor` and
    /// `graphics`.
    #[serde(skip_serializing_if = "is_absent")]
    pub web: Web,
    /// Files of the phone, added or in place of what is there. Each way to read a path gives the same.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<File>>,
    /// Contacts that the phone has saved. An app reads them with the permission that it needs on a phone. Rows that an app makes
    /// itself stay beside them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contacts: Option<Vec<Contact>>,
    /// Text messages that the phone has saved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub messages: Option<Vec<Message>>,
    /// The call list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub calls: Option<Vec<Call>>,
    /// Events of the calendar.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub calendar: Option<Vec<Event>>,
}

/// An object without a field is like none.
fn is_absent<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

static SCHEMA: LazyLock<Value> = LazyLock::new(|| {
    let settings = schemars::generate::SchemaSettings::draft2020_12().with(|settings| {
        settings.meta_schema = None;
        settings.inline_subschemas = true;
    });
    let mut schema = settings.into_generator().into_root_schema_for::<Phone>().to_value();
    check::tidy(&mut schema);
    schema["title"] = ROOT.into();
    schema["x-live"] = json!(LIVE);
    schema
});

impl Phone {
    /// The JSON schema of the option. `x-live` lists what can change while an app is open.
    pub fn schema() -> &'static Value {
        &SCHEMA
    }

    /// Reads the option. An error names the field with its full path, its value and what it must be.
    pub fn read(json: &Value) -> Result<Self, Failure> {
        Self::default().with(json)
    }

    /// If it is a phone with a name of its own. Then it has the apps and the makers of Android in the places of BareAPK's.
    pub fn is_named(&self) -> bool {
        self.identity.device.is_some()
    }

    /// The fields that it has.
    pub fn to_json(&self) -> Result<Value, Failure> {
        serde_json::to_value(self)
            .map_err(|error| Failure::new(FailureKind::Internal, format!("cannot write {ROOT}: {error}")))
    }

    /// The paths of the fields that it has, such as `battery.percent`. A list is one field.
    pub fn fields(&self) -> Result<Vec<String>, Failure> {
        Ok(change::paths(&Value::Null, &self.to_json()?))
    }

    /// Checks a phone that was made in Rust as if it had come as JSON.
    pub fn check(&self) -> Result<(), Failure> {
        Self::read(&self.to_json()?).map(drop)
    }

    /// Changes the phone of an open app. Objects are merged field by field, lists are replaced as a whole, and `null` takes a field
    /// back to its value without `device`. What cannot change now is an error that names it, and then nothing changes.
    pub fn change(&self, json: &Value) -> Result<Change, Failure> {
        let phone = self.with(json)?;
        let (before, after) = (self.to_json()?, phone.to_json()?);
        let paths = change::paths(&before, &after);
        for path in &paths {
            if LIVE.iter().any(|live| change::is_in(path, live)) {
                continue;
            }
            let fields: Vec<&str> =
                LIVE.iter().filter_map(|live| live.strip_prefix(path.as_str())?.strip_prefix('.')).collect();
            if !fields.is_empty() && change::is_same_without(&before[path], &after[path], &fields) {
                continue;
            }
            let what = match fields.is_empty() {
                true => "cannot change".to_owned(),
                false => format!("can change only in {}", fields.join(" and ")),
            };
            let text = format!(
                "{ROOT}.{path} {what} while the app is open. Start the app again with the new value."
            );
            return Err(Failure::new(FailureKind::NeedsRestart, text));
        }
        Ok(Change { before: self.clone(), phone, paths })
    }

    fn with(&self, json: &Value) -> Result<Self, Failure> {
        if !json.is_object() {
            let text = format!("{ROOT} is {}. It must be an object.", check::shown(json));
            return Err(Failure::new(FailureKind::InvalidRequest, text));
        }
        check::check(Self::schema(), json, ROOT)?;
        let all = change::merge(self.to_json()?, json);
        // The schema says all of this already, with better words.
        let phone: Self = serde_json::from_value(all)
            .map_err(|error| Failure::new(FailureKind::InvalidRequest, format!("{ROOT}: {error}")))?;
        fits::check(&phone)?;
        Ok(phone)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example() -> Value {
        json!({
            "identity": { "brand": "example", "model": "Example 1", "android_id": "0123456789abcdef", "name": "Kitchen" },
            "battery": { "percent": 76, "plugged": "none", "temperature": 27.5 },
            "network": { "kind": "wifi", "wifi": { "ssid": "Home", "bssid": "02:00:5e:10:00:01" }, "dns": ["192.0.2.1"] },
            "features": { "android.hardware.nfc": false, "example.feature": 3 },
            "sensors": [{ "type": "android.sensor.light", "name": "Light" }],
            "files": [{ "path": "/sys/example", "text": "1" }]
        })
    }

    fn refusal(path: &str, value: Value) -> String {
        // `a.b` as an object in an object.
        let json = path.rsplit('.').fold(value, |value, name| json!({ name: value }));
        let failure = Phone::read(&json).unwrap_err();
        assert_eq!(failure.kind, FailureKind::InvalidRequest);
        failure.message
    }

    #[test]
    fn what_goes_in_comes_out() {
        let phone = Phone::read(&example()).unwrap();
        assert_eq!(phone.to_json().unwrap(), example());
        assert_eq!((phone.battery.percent, phone.network.kind), (Some(76), Some(NetworkKind::Wifi)));
        assert_eq!(phone.features["example.feature"], Feature::Version(3));
        assert_eq!(
            Phone::read(&json!({ "battery": { "percent": null }, "sim": {} })).unwrap(),
            Phone::default()
        );
        assert_eq!(Phone::default().to_json().unwrap(), json!({}));
    }

    #[test]
    fn a_wrong_value_is_named_with_its_path() {
        for (path, value, message) in [
            ("battery.percent", json!(140), "device.battery.percent is 140. It must be 0 to 100."),
            ("battery.percent", json!(7.5), "device.battery.percent is 7.5. It must be a whole number."),
            ("battery.capacity_mah", json!(0), "device.battery.capacity_mah is 0. It must be 1 or more."),
            (
                "battery.plugged",
                json!("car"),
                "device.battery.plugged is \"car\". It must be none, ac, usb or wireless.",
            ),
            ("battery", json!(5), "device.battery is 5. It must be an object."),
            (
                "features",
                json!({ "a": "b" }),
                "device.features[\"a\"] is \"b\". It must be true or false or a whole number.",
            ),
            ("processor.abis", json!([]), "device.processor.abis has 0 entries. It must have 1 or more."),
            ("network.dns", json!([null]), "device.network.dns[0] is null. Leave the entry out."),
            ("sensors", json!([{ "type": "x" }]), "device.sensors[0].name is missing."),
            (
                "screen.cutout.up",
                json!(1),
                "device.screen.cutout.up is not known. device.screen.cutout has bottom, left, right and top.",
            ),
            (
                "files",
                json!([{ "path": "/a" }]),
                "device.files[0] must have one of text, file or is_missing, and only one.",
            ),
            (
                "sim.country",
                json!("DE"),
                "device.sim.country is \"DE\". It must fit ^[a-z]{2}$. Two small letters, such as `de`.",
            ),
        ] {
            assert_eq!(refusal(path, value), message);
        }
        assert_eq!(Phone::read(&json!([])).unwrap_err().message, "device is []. It must be an object.");
    }

    #[test]
    fn an_open_app_gets_only_what_can_change() {
        let old = Phone::read(&example()).unwrap();
        let change = old
            .change(&json!({ "battery": { "percent": 75, "plugged": "none" }, "network": { "wifi": null }, "identity": { "model": "Example 1" } }))
            .unwrap();
        assert_eq!(change.paths, ["battery.percent", "network.wifi.bssid", "network.wifi.ssid"]);
        assert_eq!((change.phone.battery.percent, change.phone.network.wifi), (Some(75), Wifi::default()));
        for (json, path) in [
            (json!({ "identity": { "model": "Example 2" } }), "identity.model"),
            (json!({ "identity": null }), "identity.android_id"),
            (json!({ "screen": { "width": 720 } }), "screen.width"),
        ] {
            let failure = old.change(&json).unwrap_err();
            assert_eq!(failure.kind, FailureKind::NeedsRestart);
            assert!(
                failure.message.starts_with(&format!("device.{path} cannot change")),
                "{}",
                failure.message
            );
        }
        // An app keeps the list of sensors that it has asked for once.
        let sensors = |name: &str, values: Value| json!({ "sensors": [{ "type": "android.sensor.light", "name": name, "values": values }] });
        assert_eq!(old.change(&sensors("Light", json!([3.0]))).unwrap().paths, ["sensors"]);
        for json in [sensors("Lamp", json!([3.0])), json!({ "sensors": null }), json!({ "sensors": [] })] {
            let failure = old.change(&json).unwrap_err();
            assert_eq!(failure.kind, FailureKind::NeedsRestart);
            let text = "device.sensors can change only in noise and values while the app is open. Start the app again with the new value.";
            assert_eq!(failure.message, text);
        }
        assert_eq!(
            old.change(&json!({ "battery": { "percent": 101 } })).unwrap_err().kind,
            FailureKind::InvalidRequest
        );
    }

    #[test]
    fn the_schema_has_what_can_change() {
        let schema = Phone::schema();
        for path in LIVE {
            let inside = |schema: &'static Value, name: &str| match &schema["items"]["properties"] {
                Value::Null => &schema["properties"][name],
                entry => &entry[name],
            };
            let field = path.split('.').fold(schema, inside);
            assert!(field["type"].is_string(), "{path}");
        }
        let level = &schema["properties"]["cameras"]["items"]["properties"]["level"]["enum"];
        assert_eq!(*level, json!(["limited", "full", "level_3", "external"]));
        let text = schema.to_string();
        for name in ["\"null\"", "\"format\"", "\"default\"", "$ref", "anyOf"] {
            assert!(!text.contains(name), "{name}");
        }
        assert_eq!(
            schema["properties"]["battery"]["properties"]["percent"],
            json!({ "type": "integer", "minimum": 0, "maximum": 100 })
        );
    }
}
