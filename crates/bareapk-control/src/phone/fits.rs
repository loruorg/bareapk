//! Values that are right alone and do not fit together.

use std::collections::BTreeSet;

use super::{Phone, Properties};
use crate::{Failure, FailureKind};

/// System properties without a partition in their name, and the field that makes each of them.
pub const PROPERTIES: &[(&str, &str)] = &[
    ("ro.product.brand", "identity.brand"),
    ("ro.product.manufacturer", "identity.manufacturer"),
    ("ro.product.model", "identity.model"),
    ("ro.product.device", "identity.device"),
    ("ro.build.product", "identity.device"),
    ("ro.product.name", "identity.product"),
    ("ro.build.flavor", "identity.product"),
    ("ro.product.board", "identity.board"),
    ("ro.hardware", "identity.hardware"),
    ("ro.boot.hardware", "identity.hardware"),
    ("ro.board.platform", "identity.platform"),
    ("ro.soc.manufacturer", "identity.soc_manufacturer"),
    ("ro.soc.model", "identity.soc_model"),
    ("ro.bootloader", "identity.bootloader"),
    ("ro.boot.bootloader", "identity.bootloader"),
    ("gsm.version.baseband", "identity.radio"),
    ("ro.serialno", "identity.serial"),
    ("ro.boot.serialno", "identity.serial"),
    ("ro.build.id", "build.id"),
    ("ro.build.display.id", "build.display"),
    ("ro.build.version.incremental", "build.incremental"),
    ("ro.build.version.security_patch", "build.security_patch"),
    ("ro.build.date", "build.time"),
    ("ro.build.date.utc", "build.time"),
    ("ro.build.type", "build.type"),
    ("ro.build.tags", "build.tags"),
    ("ro.build.user", "build.user"),
    ("ro.build.host", "build.host"),
    ("ro.build.version.base_os", "build.base_os"),
    ("ro.build.fingerprint", "build.fingerprint"),
    ("ro.build.description", "build.fingerprint"),
    ("ro.product.first_api_level", "build.first_api_level"),
    ("ro.product.cpu.abi", "processor.abis"),
    ("ro.product.cpu.abilist", "processor.abis"),
    ("ro.product.cpu.abilist32", "processor.abis"),
    ("ro.product.cpu.abilist64", "processor.abis"),
    ("ro.config.low_ram", "memory.is_low_ram"),
    ("dalvik.vm.heapgrowthlimit", "memory.heap_growth_limit_mb"),
    ("dalvik.vm.heapsize", "memory.heap_size_mb"),
    ("ro.opengles.version", "graphics.version"),
    ("ro.sf.lcd_density", "screen.density"),
    ("ro.runtime.firstboot", "clock.started_at"),
    ("persist.sys.locale", "region.locale"),
    ("persist.sys.timezone", "region.time_zone"),
    ("gsm.sim.state", "sim.state"),
    ("gsm.sim.operator.numeric", "sim.operator"),
    ("gsm.sim.operator.alpha", "sim.operator_name"),
    ("gsm.sim.operator.iso-country", "sim.country"),
    ("gsm.operator.alpha", "sim.operator_name"),
    ("gsm.operator.iso-country", "sim.country"),
    ("gsm.operator.numeric", "network.mobile.cell"),
    ("gsm.operator.isroaming", "network.mobile.is_roaming"),
    ("gsm.network.type", "network.mobile.type"),
    ("gsm.current.phone-type", "sim.slots"),
    ("persist.radio.multisim.config", "sim.slots"),
];

/// What `Settings` has of other fields: the table, the name there, and the field.
pub const SETTINGS: &[(&str, &str, &str)] = &[
    ("global", "device_name", "identity.name"),
    ("secure", "bluetooth_name", "identity.name"),
    ("secure", "android_id", "identity.android_id"),
    ("system", "screen_brightness", "screen.brightness"),
    ("system", "screen_off_timeout", "screen.is_on_timeout_ms"),
    ("secure", "navigation_mode", "screen.navigation_bar_height"),
    ("system", "font_scale", "region.font_scale"),
    ("system", "time_12_24", "region.is_24_hour"),
    ("global", "low_power", "battery.is_power_save"),
    ("global", "airplane_mode_on", "network.is_airplane"),
    ("secure", "location_mode", "place.is_on"),
    ("global", "bluetooth_on", "bluetooth.is_on"),
    ("secure", "bluetooth_address", "bluetooth.address"),
    ("system", "volume_music_speaker", "audio.volumes.music"),
    ("system", "volume_ring_speaker", "audio.volumes.ring"),
    ("system", "volume_alarm_speaker", "audio.volumes.alarm"),
    ("system", "volume_notification_speaker", "audio.volumes.notification"),
    ("system", "volume_system_speaker", "audio.volumes.system"),
    ("system", "volume_voice_earpiece", "audio.volumes.voice_call"),
];

/// The version that each phone has.
const RELEASE: &str = "14";
/// The properties of that version. Makers have names of their own beside these, such as `ro.build.version.oneui`.
const OF_RELEASE: [&str; 10] = [
    "ro.build.version.release",
    "ro.build.version.release_or_codename",
    "ro.build.version.release_or_preview_display",
    "ro.build.version.sdk",
    "ro.build.version.preview_sdk",
    "ro.build.version.preview_sdk_fingerprint",
    "ro.build.version.codename",
    "ro.build.version.all_codenames",
    "ro.build.version.known_codenames",
    "ro.build.version.min_supported_target_sdk",
];

/// What the boot loader and the kernel of a phone say after they have checked its system. Nothing here has made such a check.
const OF_VERIFIED_START: [&str; 33] = [
    "partition.odm.verified",
    "partition.odm.verified.hash_alg",
    "partition.odm.verified.root_digest",
    "partition.product.verified",
    "partition.product.verified.hash_alg",
    "partition.product.verified.root_digest",
    "partition.system.verified",
    "partition.system.verified.hash_alg",
    "partition.system.verified.root_digest",
    "partition.system_ext.verified",
    "partition.system_ext.verified.hash_alg",
    "partition.system_ext.verified.root_digest",
    "partition.vendor.verified",
    "partition.vendor.verified.hash_alg",
    "partition.vendor.verified.root_digest",
    "ro.boot.avb_version",
    "ro.boot.flash.locked",
    "ro.boot.secureboot",
    "ro.boot.vbmeta.avb_version",
    "ro.boot.vbmeta.device_state",
    "ro.boot.vbmeta.digest",
    "ro.boot.vbmeta.hash_alg",
    "ro.boot.vbmeta.invalidate_on_error",
    "ro.boot.vbmeta.size",
    "ro.boot.verifiedbootstate",
    "ro.boot.veritymode",
    "ro.boot.veritymode.managed",
    "ro.boot.warranty_bit",
    "ro.secureboot.devicelock",
    "ro.secureboot.lockstate",
    "ro.warranty_bit",
    "vendor.boot.vbmeta.device_state",
    "vendor.boot.verifiedbootstate",
];

pub(super) fn refuse<T>(text: String) -> Result<T, Failure> {
    Err(Failure::new(FailureKind::InvalidRequest, text))
}

pub(super) fn check(phone: &Phone) -> Result<(), Failure> {
    fingerprint(phone)?;
    properties(phone)?;
    settings(phone)?;
    hardware(phone)?;
    super::addresses::check(phone)?;
    super::place::check(phone)?;
    phone.screen.check()?;
    for (at, camera) in phone.cameras.iter().flatten().enumerate() {
        camera.check(at)?;
    }
    calendar(phone)?;
    codecs(phone)?;
    imei(phone)
}

/// An app finds a codec by its name. An alias can be the name of another codec, as on many phones.
fn codecs(phone: &Phone) -> Result<(), Failure> {
    let mut known = BTreeSet::new();
    for codec in phone.codecs.iter().flatten() {
        if codec.name.is_empty() {
            return refuse("device.codecs has a name without letters.".into());
        }
        if !known.insert(&codec.name) {
            return refuse(format!("device.codecs has the name {:?} twice.", codec.name));
        }
        if let Some(mime) = codec.types.iter().find(|mime| !mime.contains('/')) {
            let path = format!("device.codecs[{:?}].types", codec.name);
            return refuse(format!("{path} has {mime:?}. It must be a type such as \"video/avc\"."));
        }
    }
    Ok(())
}

/// `brand/product/device:release/id/incremental:type/tags`.
fn fingerprint(phone: &Phone) -> Result<(), Failure> {
    let (who, build) = (&phone.identity, &phone.build);
    let Some(text) = &build.fingerprint else { return Ok(()) };
    let parts: Vec<&str> = text.split('/').collect();
    let pair = |at: usize| parts.get(at).and_then(|part| part.split_once(':'));
    let (6, Some((device, release)), Some((incremental, kind))) = (parts.len(), pair(2), pair(4)) else {
        return refuse(format!(
            "device.build.fingerprint is {text:?}. It must have the form brand/product/device:{RELEASE}/id/incremental:type/tags."
        ));
    };
    if release != RELEASE {
        return refuse(format!(
            "device.build.fingerprint is for Android {release}. It must be for {RELEASE}."
        ));
    }
    let product = who.product.as_ref().or(who.device.as_ref());
    for (said, field, value, without) in [
        (parts[0], "identity.brand", who.brand.as_ref(), None),
        (parts[1], "identity.product", product, None),
        (device, "identity.device", who.device.as_ref(), None),
        (parts[3], "build.id", build.id.as_ref(), None),
        (incremental, "build.incremental", build.incremental.as_ref(), None),
        (kind, "build.type", build.kind.as_ref(), Some("user")),
        (parts[5], "build.tags", build.tags.as_ref(), Some("release-keys")),
    ] {
        match value.map(String::as_str).or(without) {
            Some(value) if value == said => {}
            Some(value) => {
                return refuse(format!(
                    "device.build.fingerprint says {said:?}, and device.{field} says {value:?}. They must be the same."
                ));
            }
            None => {
                return refuse(format!(
                    "device.build.fingerprint says {said:?}, and device.{field} is missing."
                ));
            }
        }
    }
    Ok(())
}

fn properties(phone: &Phone) -> Result<(), Failure> {
    let Properties { system, system_ext, product, vendor, odm, bootimage } = &phone.build.properties;
    let all = [
        ("system", system),
        ("system_ext", system_ext),
        ("product", product),
        ("vendor", vendor),
        ("odm", odm),
        ("bootimage", bootimage),
    ];
    for (partition, name) in
        all.into_iter().flat_map(|(partition, own)| own.keys().map(move |name| (partition, name)))
    {
        let at = format!("device.build.properties.{partition}[{name:?}]");
        if let Some((_, field)) = PROPERTIES.iter().find(|(known, _)| known == name) {
            return refuse(format!("{at} comes from device.{field}. Give it there."));
        }
        if OF_RELEASE.contains(&name.as_str()) {
            return refuse(format!("{at} comes with Android {RELEASE} and stays as it is."));
        }
        if OF_VERIFIED_START.contains(&name.as_str()) {
            return refuse(format!(
                "{at} is refused. BareAPK does not say that the phone's start was verified."
            ));
        }
        if name.is_empty() || name.contains(['=', '\n']) {
            return refuse(format!("{at} is no name of a property."));
        }
    }
    Ok(())
}

fn settings(phone: &Phone) -> Result<(), Failure> {
    let tables = &phone.settings;
    for (table, name, field) in SETTINGS {
        let own = match *table {
            "global" => &tables.global,
            "secure" => &tables.secure,
            _ => &tables.system,
        };
        if own.contains_key(*name) {
            return refuse(format!(
                "device.settings.{table}[{name:?}] comes from device.{field}. Give it there."
            ));
        }
    }
    Ok(())
}

fn hardware(phone: &Phone) -> Result<(), Failure> {
    let (memory, processor) = (&phone.memory, &phone.processor);
    for ((small, lower), (large, higher)) in [
        (("memory.available_bytes", memory.available_bytes), ("memory.total_bytes", memory.total_bytes)),
        (
            ("memory.storage_free_bytes", memory.storage_free_bytes),
            ("memory.storage_total_bytes", memory.storage_total_bytes),
        ),
        (
            ("memory.heap_growth_limit_mb", memory.heap_growth_limit_mb),
            ("memory.heap_size_mb", memory.heap_size_mb),
        ),
    ] {
        if let (Some(lower), Some(higher)) = (lower, higher)
            && lower > higher
        {
            return refuse(format!(
                "device.{small} is {lower}. It must not be over device.{large}, which is {higher}."
            ));
        }
    }
    for (at, core) in processor.cores.iter().flatten().enumerate() {
        if let (Some(least), Some(most)) = (core.min_khz, core.max_khz)
            && least > most
        {
            let text = format!(
                "device.processor.cores[{at}].min_khz is {least}. It must not be over max_khz, which is {most}."
            );
            return refuse(text);
        }
    }
    let abis = processor.abis.as_deref().unwrap_or_default();
    if abis.iter().enumerate().any(|(at, abi)| abis[..at].contains(abi)) {
        return refuse("device.processor.abis has a type twice.".into());
    }
    Ok(())
}

fn calendar(phone: &Phone) -> Result<(), Failure> {
    let all = phone.calendar.as_deref().unwrap_or_default();
    match all.iter().position(|event| event.ends_at < event.starts_at) {
        Some(at) => refuse(format!("device.calendar[{at}].ends_at is before starts_at.")),
        None => Ok(()),
    }
}

/// The last digit that belongs to these, by the rule of Luhn.
fn check_digit(digits: &str) -> u32 {
    let sum: u32 = digits
        .bytes()
        .rev()
        .map(|digit| u32::from(digit.wrapping_sub(b'0')))
        .enumerate()
        .map(|(at, digit)| if at % 2 == 1 { digit } else { digit * 2 / 10 + digit * 2 % 10 })
        .sum();
    (10 - sum % 10) % 10
}

fn imei(phone: &Phone) -> Result<(), Failure> {
    let all = phone.sim.imei.as_deref().unwrap_or_default();
    for (at, number) in all.iter().enumerate() {
        let (digits, last) = number.split_at(number.len().saturating_sub(1));
        let right = check_digit(digits).to_string();
        if last != right {
            return refuse(format!(
                "device.sim.imei[{at}] ends with {last}. Its check digit must be {right}."
            ));
        }
    }
    match phone.sim.slots {
        Some(slots) if all.len() > usize::from(slots) => {
            refuse(format!("device.sim.imei has {} entries, and device.sim.slots is {slots}.", all.len()))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn refusal(json: Value) -> String {
        Phone::read(&json).unwrap_err().message
    }

    #[test]
    fn a_fingerprint_says_what_the_fields_say() {
        let phone = |fingerprint: &str, brand: Option<&str>| {
            json!({
                "identity": { "brand": brand, "device": "one" },
                "build": { "id": "AB1C.240101.001", "incremental": "7", "fingerprint": fingerprint }
            })
        };
        const RIGHT: &str = "example/one/one:14/AB1C.240101.001/7:user/release-keys";
        assert!(Phone::read(&phone(RIGHT, Some("example"))).is_ok());
        for (fingerprint, brand, message) in [
            (
                RIGHT,
                Some("other"),
                "device.build.fingerprint says \"example\", and device.identity.brand says \"other\". They must be the same.",
            ),
            (RIGHT, None, "device.build.fingerprint says \"example\", and device.identity.brand is missing."),
            (
                "example/one/one:13/A/7:user/release-keys",
                None,
                "device.build.fingerprint is for Android 13. It must be for 14.",
            ),
            (
                "example/two/one:14/AB1C.240101.001/7:user/release-keys",
                Some("example"),
                "device.build.fingerprint says \"two\", and device.identity.product says \"one\". They must be the same.",
            ),
            (
                "one",
                None,
                "device.build.fingerprint is \"one\". It must have the form brand/product/device:14/id/incremental:type/tags.",
            ),
        ] {
            assert_eq!(refusal(phone(fingerprint, brand)), message);
        }
    }

    #[test]
    fn nobody_says_that_the_start_was_verified() {
        for name in OF_VERIFIED_START {
            let phone = json!({ "build": { "properties": { "vendor": { name: "green" } } } });
            assert_eq!(
                refusal(phone),
                format!(
                    "device.build.properties.vendor[{name:?}] is refused. BareAPK does not say that the phone's start was verified."
                )
            );
        }
        let built = json!({ "build": { "properties": { "system": { "ro.oem_unlock_supported": "1" } } } });
        assert!(Phone::read(&built).is_ok());
    }

    #[test]
    fn a_fact_has_one_place() {
        let property = |name: &str| json!({ "build": { "properties": { "vendor": { name: "x" } } } });
        for of_maker in
            ["ro.product.vendor.model", "ro.build.version.oneui", "ro.vendor.build.version.release"]
        {
            assert!(Phone::read(&property(of_maker)).is_ok(), "{of_maker}");
        }
        assert_eq!(
            refusal(property("ro.product.model")),
            "device.build.properties.vendor[\"ro.product.model\"] comes from device.identity.model. Give it there."
        );
        assert!(refusal(property("ro.build.version.sdk")).contains("comes with Android 14"));
        let setting = json!({ "settings": { "global": { "device_name": "x" } } });
        assert_eq!(
            refusal(setting),
            "device.settings.global[\"device_name\"] comes from device.identity.name. Give it there."
        );
        // Each field of the lists is there.
        let fields =
            PROPERTIES.iter().map(|(_, field)| field).chain(SETTINGS.iter().map(|(_, _, field)| field));
        for path in fields {
            let field = path.split('.').fold(Phone::schema(), |schema, name| &schema["properties"][name]);
            assert!(field.is_object(), "{path}");
        }
    }

    #[test]
    fn numbers_fit_each_other() {
        assert_eq!(
            refusal(json!({ "memory": { "total_bytes": 1_000_000_000, "available_bytes": 1_000_000_001 } })),
            "device.memory.available_bytes is 1000000001. It must not be over device.memory.total_bytes, which is 1000000000."
        );
        assert!(refusal(json!({ "processor": { "abis": ["x86", "x86"] } })).contains("twice"));
        let event = json!({ "calendar": [{ "title": "Lunch", "starts_at": 5, "ends_at": 4 }] });
        assert_eq!(refusal(event), "device.calendar[0].ends_at is before starts_at.");
        assert!(
            refusal(json!({ "processor": { "cores": [{}, { "min_khz": 2, "max_khz": 1 }] } }))
                .contains("cores[1].min_khz")
        );
        // An example of the standard, which belongs to no phone.
        let imei = |number: &str| json!({ "sim": { "imei": [number], "slots": 1 } });
        assert!(Phone::read(&imei("490154203237518")).is_ok());
        assert_eq!(
            refusal(imei("490154203237517")),
            "device.sim.imei[0] ends with 7. Its check digit must be 8."
        );
        assert!(
            refusal(json!({ "sim": { "imei": ["490154203237518"], "slots": 0 } }))
                .contains("device.sim.slots is 0")
        );
        let codec = |name: &str, kind: &str| json!({ "name": name, "types": [kind], "aliases": ["b"] });
        let codecs = |all: [Value; 2]| json!({ "codecs": all });
        assert!(Phone::read(&codecs([codec("a", "video/avc"), codec("b", "video/avc")])).is_ok());
        assert_eq!(
            refusal(codecs([codec("a", "video/avc"), codec("a", "video/hevc")])),
            "device.codecs has the name \"a\" twice."
        );
        assert!(
            refusal(codecs([codec("a", "video/avc"), codec("b", "avc")])).contains("codecs[\"b\"].types")
        );
        assert_eq!(
            refusal(json!({ "place": { "route": { "speed": 2 } } })),
            "device.place.route has no points. It must have two or more."
        );
    }
}
