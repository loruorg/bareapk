//! What `PackageManager` says that the phone can do. There is one list: the usual features of a device, what its other parts bring,
//! and what the option `device.features` adds or takes away.

use std::collections::BTreeMap;
use std::sync::Arc;

use bareapk_control::phone::Feature;
use bareapk_control::{Failure, FailureKind, Phone};
use bareapk_vm::Vm;

use super::Part;
use crate::camera::of_phone::Lens;
use crate::services::telephony::has_modem_in as has_modem;
use crate::session::{self, Session};
use crate::{camera, sensors};

pub(super) const FEATURES: Part = Part { works: &["features"], fill, only_shown, ..Part::new("features") };

/// Names with their version. Most have none, which is 0.
pub(crate) type Features = BTreeMap<String, i32>;

/// What each device can do, as `PackageManager.FEATURE_*`.
const USUAL: [&str; 23] = [
    "android.hardware.audio.output",
    "android.hardware.faketouch",
    "android.hardware.location",
    "android.hardware.location.gps",
    "android.hardware.location.network",
    "android.hardware.screen.landscape",
    "android.hardware.screen.portrait",
    "android.hardware.touchscreen",
    "android.hardware.touchscreen.multitouch",
    "android.hardware.touchscreen.multitouch.distinct",
    "android.hardware.touchscreen.multitouch.jazzhand",
    "android.hardware.wifi",
    "android.software.activities_on_secondary_displays",
    "android.software.app_compat_overrides",
    "android.software.app_widgets",
    "android.software.cant_save_state",
    "android.software.connectionservice",
    "android.software.file_based_encryption",
    "android.software.input_methods",
    "android.software.print",
    "android.software.telecom",
    "android.software.verified_boot",
    WEB_VIEW,
];
const WEB_VIEW: &str = "android.software.webview";
/// A plain Android has it, and no phone of a maker.
const NOT_ON_PHONES: &str = "android.software.app_compat_overrides";

const TELEPHONY: &str = "android.hardware.telephony";
/// Younger names for what a phone that calls could always do.
const CALLS: [&str; 2] = ["android.software.connectionservice", "android.software.telecom"];

/// What a phone with a modem has beside them.
const MODEM: [&str; 8] = [
    TELEPHONY,
    "android.hardware.telephony.calling",
    "android.hardware.telephony.data",
    "android.hardware.telephony.gsm",
    "android.hardware.telephony.ims",
    "android.hardware.telephony.messaging",
    "android.hardware.telephony.radio.access",
    "android.hardware.telephony.subscription",
];

/// What a phone with Bluetooth has beside them.
const BLUETOOTH: [&str; 2] = ["android.hardware.bluetooth", "android.hardware.bluetooth_le"];

const VULKAN: &str = "android.hardware.vulkan.";
const VULKAN_VERSION: &str = "android.hardware.vulkan.version";
/// 1 is a card with all that Android names for large engines, such as pictures of blocks and eight targets.
const VULKAN_LEVEL: &str = "android.hardware.vulkan.level";
const VULKAN_COMPUTE: &str = "android.hardware.vulkan.compute";
/// A game takes another way to draw when it finds these. So no phone can have them that we do not have.
const OF_OPENGL: [&str; 1] = ["android.hardware.opengles.aep"];

/// Features of a phone that work here, beside those that are always there or come from another part, and those that only say
/// something, because no method belongs to them.
const SERVED: [&str; 22] = [
    "android.hardware.microphone",
    "android.hardware.ram.low",
    "android.hardware.ram.normal",
    "android.hardware.security.model.compatible",
    "android.hardware.sensor.hifi_sensors",
    "android.hardware.usb.accessory",
    "android.hardware.usb.host",
    "android.software.adoptable_storage",
    "android.software.app_enumeration",
    "android.software.autofill",
    "android.software.credentials",
    "android.software.companion_device_setup",
    "android.software.cts",
    "android.software.device_admin",
    "android.software.erofs",
    "android.software.home_screen",
    "android.software.incremental_delivery",
    "android.software.midi",
    "android.software.opengles.deqp.level",
    "android.software.secure_lock_screen",
    "android.software.securely_removes_users",
    "android.software.vulkan.deqp.level",
];

/// If a list names what a feature belongs to and not the feature itself. Then the phone does not have it: older ones can call, and do
/// not know the names that Android gave the parts of that later.
fn is_left_out(phone: &Phone, name: &str) -> bool {
    let is_part = || name.match_indices('.').any(|(at, _)| names(phone, &name[..at]));
    let is_call = || CALLS.contains(&name) && names(phone, TELEPHONY);
    !phone.features.contains_key(name) && (is_part() || is_call())
}

/// What the parts of a phone bring, without what somebody has said about features.
fn of_parts(phone: &Phone) -> Features {
    let lenses: Vec<Lens> = camera::of(phone);
    let memory = if phone.memory.is_low_ram == Some(true) { "low" } else { "normal" };
    let usual = USUAL.into_iter().filter(|name| cfg!(feature = "pages") || *name != WEB_VIEW);
    let usual = usual.filter(|name| !phone.is_named() || *name != NOT_ON_PHONES);
    let usual = usual.filter(|name| !is_left_out(phone, name));
    let modem = MODEM.into_iter().filter(|name| has_modem(phone) && !is_left_out(phone, name));
    let bluetooth = BLUETOOTH.into_iter().filter(|_| super::bluetooth::exists_in(phone));
    let plain = usual.chain(modem).chain(bluetooth).chain(camera::features(&lenses));
    let plain = plain.chain(super::media::features(phone)).map(str::to_owned);
    let more = [format!("android.hardware.ram.{memory}")];
    plain.chain(more).chain(sensors::features(&sensors::make(phone))).map(|name| (name, 0)).collect()
}

/// The version that somebody has given a feature, or None for one that the phone does not have.
fn given(feature: Feature) -> Option<i32> {
    match feature {
        Feature::Has(has) => has.then_some(0),
        Feature::Version(version) => Some(version.clamp(0, i64::from(i32::MAX)) as i32),
    }
}

pub(crate) const FINGERPRINT: &str = "android.hardware.fingerprint";
pub(crate) const FACE: &str = "android.hardware.biometrics.face";

/// If somebody has given the phone a feature that no other part brings.
pub(crate) fn names(phone: &Phone, name: &str) -> bool {
    phone.features.get(name).is_some_and(|feature| given(*feature).is_some())
}

fn is_of_card(name: &str) -> bool {
    name.starts_with(VULKAN) || OF_OPENGL.contains(&name)
}

/// All features that do not depend on the graphics card.
pub(crate) fn plain(phone: &Phone) -> Features {
    let mut all = of_parts(phone);
    for (name, feature) in phone.features.iter().filter(|(name, _)| !is_of_card(name)) {
        match given(*feature) {
            Some(version) => all.insert(name.clone(), version),
            None => all.remove(name),
        };
    }
    all
}

/// What a card with this version of Vulkan can do, as far as the phone has it. A device without it has none of the three.
pub(crate) fn of_vulkan(phone: &Phone, version: Option<u32>) -> Features {
    let Some(version) = version else { return Features::new() };
    let own = [(VULKAN_VERSION, version as i32), (VULKAN_LEVEL, 1), (VULKAN_COMPUTE, 0)];
    let of_phone = own.into_iter().filter_map(|(name, most)| {
        let wanted = phone.features.get(name).map_or(Some(most), |feature| given(*feature))?;
        // `true` is no version.
        let is_plain = matches!(phone.features.get(name), Some(Feature::Has(true)));
        Some((name.to_owned(), if is_plain { most } else { wanted.min(most) }))
    });
    of_phone.collect()
}

/// Whether the device has a feature, in this version at least. `card` is asked only for a feature of the graphics card, because
/// that opens its driver.
pub(crate) fn has(phone: &Phone, name: &str, version: i32, card: impl FnOnce() -> Option<u32>) -> bool {
    let all = if name.starts_with(VULKAN) { of_vulkan(phone, card()) } else { plain(phone) };
    all.get(name).is_some_and(|has| *has >= version)
}

/// The whole list for an app. The driver of the card is opened only if the app or the phone names Vulkan.
pub(crate) fn listed(session: &Arc<Session>) -> Features {
    let phone = session.device.phone();
    let asks = session.requires_vulkan() || phone.features.contains_key(VULKAN_VERSION);
    let mut all = plain(&phone);
    all.extend(of_vulkan(&phone, asks.then(|| session.vulkan()).flatten()));
    all
}

fn fill(vm: &Arc<Vm>, _: &Session, phone: &mut Phone) {
    let Some(session) = session::of(vm) else { return };
    // What the card cannot do is not in the list, whatever somebody has said.
    phone.features = listed(&session)
        .into_iter()
        .map(|(name, version)| {
            (name, if version == 0 { Feature::Has(true) } else { Feature::Version(version.into()) })
        })
        .collect();
}

/// Features that the app sees and that nothing stands behind, and those of the graphics card that it does not see.
fn only_shown(vm: &Arc<Vm>, phone: &Phone) -> Vec<String> {
    let has = phone.features.iter().filter(|(_, feature)| given(**feature).is_some());
    let has: Vec<&String> = has.map(|(name, _)| name).collect();
    if has.is_empty() {
        return Vec::new();
    }
    let seen = session::of(vm).map(|session| listed(&session)).unwrap_or_default();
    let works = |name: &str| {
        let is_usual = USUAL.contains(&name) || MODEM.contains(&name) || BLUETOOTH.contains(&name);
        let of_others = name.starts_with(camera::FEATURE) || name.starts_with(super::media::FEATURE);
        let is_served = SERVED.contains(&name) || sensors::feature_names().any(|own| own == name);
        seen.contains_key(name) && (is_usual || of_others || is_served || is_of_card(name))
    };
    has.into_iter().filter(|name| !works(name)).map(|name| format!("features[\"{name}\"]")).collect()
}

/// Two parts of a phone that say the opposite of each other.
pub(super) fn check(phone: &Phone) -> Result<(), Failure> {
    let says = |name: &str| phone.features.get(name).map(|feature| given(*feature).is_some());
    let refuse = |name: &str, other: &str| {
        let has = says(name).unwrap_or_default();
        let text = format!("device.features[\"{name}\"] is {has}, but {other}.");
        Err(Failure::new(FailureKind::InvalidRequest, text))
    };
    let count = phone.cameras.as_ref().map(Vec::len);
    match (says("android.hardware.camera.any"), count) {
        (Some(true), Some(0)) => return refuse("android.hardware.camera.any", "device.cameras is empty"),
        (Some(false), Some(n)) if n > 0 => {
            let what = format!("device.cameras has {n} entries");
            return refuse("android.hardware.camera.any", &what);
        }
        _ => {}
    }
    if let Some(own) = &phone.sensors {
        let all = sensors::make(phone);
        let brought: Vec<String> = sensors::features(&all).collect();
        for name in sensors::feature_names() {
            if says(&name) == Some(false) && brought.contains(&name) {
                return refuse(&name, "device.sensors has such a sensor");
            }
            if says(&name) == Some(true) && !own.is_empty() && !brought.contains(&name) {
                return refuse(&name, "device.sensors has no such sensor");
            }
        }
    }
    let (low, normal) = (says("android.hardware.ram.low"), says("android.hardware.ram.normal"));
    match phone.memory.is_low_ram {
        Some(true) if normal == Some(true) => {
            refuse("android.hardware.ram.normal", "device.memory.is_low_ram is true")
        }
        Some(false) if low == Some(true) => {
            refuse("android.hardware.ram.low", "device.memory.is_low_ram is false")
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn phone(json: serde_json::Value) -> Phone {
        Phone::read(&json).unwrap()
    }

    #[test]
    fn a_feature_comes_from_its_part_or_from_the_list() {
        let none = || None;
        let plain = phone(json!({}));
        assert!(!has(&plain, "android.hardware.telephony", 0, none));
        assert!(has(&plain, "android.software.print", 0, none));
        let own = phone(json!({
            "sim": { "slots": 1 }, "memory": { "is_low_ram": true },
            "features": { "android.software.print": false, "org.example.one": true, "org.example.three": 3 },
        }));
        assert!(
            has(&own, "android.hardware.telephony", 0, none)
                && has(&own, "android.hardware.ram.low", 0, none)
        );
        assert!(!has(&own, "android.software.print", 0, none));
        assert!(has(&own, "org.example.one", 0, none) && !has(&own, "org.example.one", 1, none));
        // A list that has the modem knows its parts.
        let older = phone(json!({
            "sim": { "slots": 1 }, "features": { TELEPHONY: true, "android.hardware.telephony.gsm": true },
        }));
        assert!(has(&older, TELEPHONY, 0, none) && has(&older, "android.hardware.telephony.gsm", 0, none));
        assert!(!has(&older, "android.hardware.telephony.calling", 0, none));
        assert!(!has(&older, "android.software.telecom", 0, none) && has(&older, WEB_VIEW, 0, none));
        assert!(has(&own, "org.example.three", 3, none) && !has(&own, "org.example.three", 4, none));
    }

    #[test]
    fn vulkan_is_what_both_the_phone_and_the_card_can_do() {
        const OLD: u32 = 1 << 22 | 1 << 12;
        const NEW: u32 = 1 << 22 | 3 << 12;
        let card = |version: u32| move || Some(version);
        let plain = phone(json!({}));
        assert!(
            has(&plain, VULKAN_VERSION, NEW as i32, card(NEW)) && !has(&plain, VULKAN_VERSION, 0, || None)
        );
        let own =
            phone(json!({ "features": { VULKAN_VERSION: OLD, VULKAN_LEVEL: 0, VULKAN_COMPUTE: false } }));
        assert!(
            has(&own, VULKAN_VERSION, OLD as i32, card(NEW))
                && !has(&own, VULKAN_VERSION, NEW as i32, card(NEW))
        );
        assert!(has(&own, VULKAN_LEVEL, 0, card(NEW)) && !has(&own, VULKAN_LEVEL, 1, card(NEW)));
        assert!(!has(&own, VULKAN_COMPUTE, 0, card(NEW)));
        // A phone with a newer version than the card has that of the card.
        let newer = phone(json!({ "features": { VULKAN_VERSION: NEW } }));
        assert_eq!(of_vulkan(&newer, Some(OLD)).get(VULKAN_VERSION), Some(&(OLD as i32)));
    }

    #[test]
    fn parts_that_contradict_the_list_are_refused() {
        let error = |json| check(&phone(json)).map_err(|failure| failure.message);
        let low = "android.hardware.ram.low";
        let text =
            error(json!({ "memory": { "is_low_ram": false }, "features": { low: true } })).unwrap_err();
        assert_eq!(
            text,
            "device.features[\"android.hardware.ram.low\"] is true, but device.memory.is_low_ram is false."
        );
        let text = error(json!({ "cameras": [], "features": { "android.hardware.camera.any": true } }));
        assert!(text.unwrap_err().ends_with("but device.cameras is empty."));
        assert_eq!(error(json!({ "features": { low: true } })), Ok(()));
    }
}
