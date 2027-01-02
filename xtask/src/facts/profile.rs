//! What a phone in the form of `device` says about itself: the answers that the app has to get.

use serde_json::Value;

use super::outside::Shell;
use super::{Answer, REFUSED};

/// The way of these answers.
pub const WAY: &str = "the phone as given";
/// The way of those that `get_device` gives.
pub const SHOWN: &str = "get_device";

/// A value as the app writes it. Lists have commas.
fn plain(value: &Value) -> Option<String> {
    Some(match value {
        Value::Null | Value::Object(_) => return None,
        Value::String(text) => text.clone(),
        Value::Array(all) => all.iter().map(plain).collect::<Option<Vec<_>>>()?.join(","),
        other => other.to_string(),
    })
}

fn words(value: &Value) -> Option<String> {
    let mut all: Vec<&str> = value.as_array()?.iter().filter_map(Value::as_str).collect();
    all.sort_unstable();
    all.dedup();
    Some(if all.is_empty() { "none".to_owned() } else { all.join(" ") })
}

fn tenth(value: &Value) -> Option<String> {
    Some(format!("{:.1}", value.as_f64()?))
}

fn whole(value: &Value) -> Option<String> {
    Some(format!("{}", value.as_f64()?.round() as i64))
}

fn rates(value: &Value) -> Option<String> {
    let mut all: Vec<f64> = value.as_array()?.iter().filter_map(Value::as_f64).collect();
    all.sort_by(f64::total_cmp);
    Some(format!("[{}]", all.iter().map(|rate| format!("{rate:.1}")).collect::<Vec<_>>().join(", ")))
}

/// Bytes in whole pages, as the kernel of a phone counts them.
fn pages(value: &Value) -> Option<String> {
    Some((value.as_u64()? / 4096 * 4096).to_string())
}

fn capital(value: &Value) -> Option<String> {
    Some(value.as_str()?.to_uppercase())
}

type Form = fn(&Value) -> Option<String>;

/// Places in the phone, with their fact and the form of the answer.
const FIELDS: &[(&str, &str, Form)] = &[
    ("/identity/brand", "identity.brand", plain),
    ("/identity/manufacturer", "identity.manufacturer", plain),
    ("/identity/model", "identity.model", plain),
    ("/identity/device", "identity.device", plain),
    ("/identity/product", "identity.product", plain),
    ("/identity/board", "identity.board", plain),
    ("/identity/hardware", "identity.hardware", plain),
    ("/identity/platform", "identity.platform", plain),
    ("/identity/soc_manufacturer", "identity.soc_manufacturer", plain),
    ("/identity/soc_model", "identity.soc_model", plain),
    ("/identity/bootloader", "identity.bootloader", plain),
    ("/identity/radio", "identity.radio", plain),
    ("/identity/name", "identity.name", plain),
    ("/build/id", "build.id", plain),
    ("/build/display", "build.display", plain),
    ("/build/incremental", "build.incremental", plain),
    ("/build/security_patch", "build.security_patch", plain),
    ("/build/type", "build.type", plain),
    ("/build/tags", "build.tags", plain),
    ("/build/user", "build.user", plain),
    ("/build/host", "build.host", plain),
    ("/build/base_os", "build.base_os", plain),
    ("/build/fingerprint", "build.fingerprint", plain),
    ("/build/first_api_level", "build.first_api_level", plain),
    ("/build/kernel_release", "build.kernel_release", plain),
    ("/build/kernel_version", "build.kernel_version", plain),
    ("/processor/abis", "processor.abis", plain),
    ("/processor/hardware", "processor.hardware", plain),
    ("/memory/total_bytes", "memory.total_bytes", pages),
    ("/memory/is_low_ram", "memory.is_low_ram", plain),
    ("/memory/heap_growth_limit_mb", "memory.heap_growth_limit_mb", plain),
    ("/memory/heap_size_mb", "memory.heap_size_mb", plain),
    ("/memory/storage_total_bytes", "memory.storage_total_bytes", plain),
    ("/graphics/vendor", "graphics.vendor", plain),
    ("/graphics/renderer", "graphics.renderer", plain),
    ("/graphics/version", "graphics.version", plain),
    ("/graphics/egl_vendor", "graphics.egl_vendor", plain),
    ("/graphics/egl_version", "graphics.egl_version", plain),
    ("/graphics/extensions", "graphics.extensions", words),
    ("/graphics/egl_extensions", "graphics.egl_extensions", words),
    ("/graphics/vulkan/name", "graphics.vulkan.name", plain),
    ("/graphics/vulkan/vendor_id", "graphics.vulkan.vendor", plain),
    ("/graphics/vulkan/device_id", "graphics.vulkan.device", plain),
    ("/graphics/vulkan/driver_version", "graphics.vulkan.driver", plain),
    ("/graphics/vulkan/api_version", "graphics.vulkan.api", plain),
    ("/screen/density", "screen.density", plain),
    ("/screen/x_dpi", "screen.x_dpi", tenth),
    ("/screen/y_dpi", "screen.y_dpi", tenth),
    ("/screen/refresh_rate", "screen.refresh_rate", tenth),
    ("/screen/refresh_rates", "screen.refresh_rates", rates),
    ("/screen/status_bar_height", "screen.status_bar_height", plain),
    ("/screen/navigation_bar_height", "screen.navigation_bar_height", plain),
    ("/screen/corner_radius", "screen.corner_radius", plain),
    ("/screen/is_wide_color", "screen.is_wide_color", plain),
    ("/screen/brightness", "screen.brightness", plain),
    ("/screen/is_on_timeout_ms", "screen.is_on_timeout_ms", plain),
    ("/battery/percent", "battery.percent", plain),
    ("/battery/temperature", "battery.temperature", tenth),
    ("/battery/voltage_mv", "battery.voltage_mv", plain),
    ("/battery/current_ma", "battery.current_ma", plain),
    ("/battery/capacity_mah", "battery.capacity_mah", plain),
    ("/battery/cycles", "battery.cycles", plain),
    ("/battery/technology", "battery.technology", plain),
    ("/battery/is_power_save", "battery.is_power_save", plain),
    ("/place/accuracy", "place.accuracy", whole),
    ("/place/altitude", "place.altitude", whole),
    ("/place/is_on", "place.is_on", plain),
    ("/network/kind", "network.kind", plain),
    ("/network/is_vpn", "network.is_vpn", plain),
    ("/network/is_metered", "network.is_metered", plain),
    ("/network/is_airplane", "network.is_airplane", plain),
    ("/network/gateway", "network.gateway", plain),
    ("/network/addresses", "network.addresses", words),
    ("/network/dns", "network.dns", words),
    ("/network/wifi/bssid", "network.wifi.bssid", plain),
    ("/network/wifi/frequency_mhz", "network.wifi.frequency_mhz", plain),
    ("/network/wifi/rssi_dbm", "network.wifi.rssi_dbm", plain),
    ("/network/wifi/link_mbps", "network.wifi.link_mbps", plain),
    ("/sim/state", "sim.state", capital),
    ("/sim/operator", "sim.operator", plain),
    ("/sim/operator_name", "sim.operator_name", plain),
    ("/sim/country", "sim.country", plain),
    ("/sim/slots", "sim.slots", plain),
    ("/bluetooth/is_on", "bluetooth.is_on", plain),
    ("/region/locale", "region.locale", plain),
    ("/region/time_zone", "region.time_zone", plain),
    ("/region/is_24_hour", "region.is_24_hour", plain),
    ("/region/font_scale", "region.font_scale", plain),
    ("/web/user_agent", "web.user_agent", plain),
    ("/web/browser_version", "web.browser_version", plain),
];

/// One field of each core, with spaces between them. None when a core does not say it.
fn of_cores(device: &Value, field: &str) -> Option<String> {
    let all = device.pointer("/processor/cores")?.as_array()?;
    Some(all.iter().map(|core| plain(&core[field])).collect::<Option<Vec<_>>>()?.join(" "))
}

/// The answers that follow from the fields of a phone. `way` says who gave it.
pub fn expected(device: &Value, way: &str) -> Vec<Answer> {
    let mut out = Vec::new();
    let mut say = |fact: &str, answer: Option<String>| out.extend(answer.map(|a| Answer::new(fact, way, a)));
    for (place, fact, form) in FIELDS {
        say(fact, device.pointer(place).and_then(form));
    }
    let number = |place: &str| device.pointer(place).and_then(Value::as_f64);
    if let (Some(width), Some(height)) = (number("/screen/width"), number("/screen/height")) {
        say("screen.size", Some(format!("{}x{}", width.min(height), width.max(height))));
    }
    if let (Some(north), Some(east)) = (number("/place/latitude"), number("/place/longitude")) {
        say("place.at", Some(format!("{north:.4} {east:.4}")));
    }
    if let Some(name) = device.pointer("/network/wifi/ssid").and_then(Value::as_str) {
        // Android puts a name that is a text in quotation marks.
        say("network.wifi.ssid", Some(format!("\"{name}\"")));
    }
    if let Some(time) = device.pointer("/build/time").and_then(Value::as_u64) {
        say("build.time", Some((time / 1000).to_string()));
    }
    let kinds = [("none", "0"), ("ac", "1"), ("usb", "2"), ("wireless", "4")];
    if let Some(plugged) = device.pointer("/battery/plugged").and_then(Value::as_str) {
        let number = kinds.iter().find(|(name, _)| *name == plugged).map(|(_, number)| (*number).to_owned());
        say("battery.plugged", number);
    }
    say("processor.parts", of_cores(device, "part"));
    say("processor.implementers", of_cores(device, "implementer"));
    say("processor.max_khz", of_cores(device, "max_khz"));
    say("processor.min_khz", of_cores(device, "min_khz"));
    let cores = device.pointer("/processor/cores").and_then(Value::as_array).map(|all| all.len().to_string());
    say("processor.cores", cores);
    for (name, limit) in device.pointer("/graphics/limits").and_then(Value::as_object).into_iter().flatten() {
        say(&format!("graphics.limits.{name}"), plain(limit));
    }
    // The name of the phone is that of its model when it has no other.
    if device.pointer("/identity/name").is_none() {
        say("identity.name", device.pointer("/identity/model").and_then(plain));
    }
    out
}

/// The phone without what `get_device` names as not supported inside of a list, such as `device.graphics.limits["GL_MAX_TEXTURE_SIZE"]` or
/// `device.codecs["c2.rose.decoder"].max_width`. An app must not see it, because it would use it. Gives the number of these parts.
pub fn without_open_parts<'a>(
    device: &Value,
    not_supported: impl IntoIterator<Item = &'a String>,
) -> (Value, usize) {
    let mut out = device.clone();
    let mut count = 0;
    for path in not_supported {
        let Some((field, rest)) = path.strip_prefix("device.").and_then(|path| path.split_once("[\"")) else {
            continue;
        };
        let Some((name, rest)) = rest.split_once("\"]") else { continue };
        let found = out.pointer_mut(&format!("/{}", field.replace('.', "/")));
        count += usize::from(found.is_some_and(|all| take(all, name, rest)));
    }
    (out, count)
}

/// If a path of `not_supported` is a feature that the app sees all the same, because its service says that it is switched off. It does not
/// see those of the graphics card that the card does not have.
pub fn is_seen_feature(path: &str, shown: &Value) -> bool {
    let name = path.strip_prefix("device.features[\"").and_then(|rest| rest.strip_suffix("\"]"));
    name.is_some_and(|name| shown["features"].get(name).is_some())
}

/// Takes an entry out of a list, or only the part of it that `rest` names. Gives if there was one.
fn take(all: &mut Value, name: &str, rest: &str) -> bool {
    match all {
        Value::Object(all) => all.remove(name).is_some(),
        Value::Array(all) => {
            let Some(at) = all.iter().position(|one| one == name || one["name"] == name) else {
                return false;
            };
            let part = rest.trim_start_matches('.');
            if part.is_empty() {
                all.remove(at);
            } else if let Some((field, inner)) = part.split_once("[\"") {
                return take(&mut all[at][field], inner.trim_end_matches("\"]"), "");
            } else if let Some(one) = all[at].as_object_mut() {
                one.remove(part);
            }
            true
        }
        _ => false,
    }
}

/// Files with the properties of each partition, in the order in which a phone reads them. A later one wins.
const PARTITIONS: [(&str, &str); 5] = [
    ("system", "/system/build.prop"),
    ("system_ext", "/system_ext/etc/build.prop"),
    ("vendor", "/vendor/build.prop"),
    ("odm", "/odm/etc/build.prop"),
    ("product", "/product/etc/build.prop"),
];

/// A text inside of single quotation marks of a shell.
fn quoted(text: &str) -> String {
    text.replace('\'', "'\\''")
}

/// The lists whose names the phone chooses: properties, settings, files and features. The shell reads each of them.
pub fn of_lists(device: &Value, shell: &mut Shell) -> Result<Vec<Answer>, String> {
    let mut out = Vec::new();
    let all = |place: &str| device.pointer(place).and_then(Value::as_object).cloned().unwrap_or_default();
    for (partition, file) in PARTITIONS {
        for (name, value) in all(&format!("/build/properties/{partition}")) {
            let fact = format!("build.properties.{partition}.{name}");
            out.extend(plain(&value).map(|value| Answer::new(&fact, WAY, value)));
            let later = PARTITIONS.iter().skip_while(|(other, _)| *other != partition).skip(1);
            if !later
                .into_iter()
                .any(|(other, _)| all(&format!("/build/properties/{other}")).contains_key(&name))
            {
                let value = shell(&format!("getprop '{}'", quoted(&name)))?;
                out.push(Answer::new(&fact, "getprop", value.trim()));
            }
            // On a phone only root reads these files.
            let command = format!(
                "[ -r {file} ] && grep -F '{}=' {file} | head -n 1 || echo '! closed'",
                quoted(&name)
            );
            let found = shell(&command)?.trim().to_owned();
            let value = found.split_once('=').map_or("", |(_, value)| value);
            out.push(Answer::new(&fact, file, if found.starts_with(REFUSED) { &found } else { value }));
        }
    }
    for table in ["global", "secure", "system"] {
        for (name, value) in all(&format!("/settings/{table}")) {
            let fact = format!("settings.{table}.{name}");
            out.extend(plain(&value).map(|value| Answer::new(&fact, WAY, value)));
            out.push(Answer::new(
                &fact,
                "settings get",
                shell(&format!("settings get {table} '{}'", quoted(&name)))?.trim(),
            ));
        }
    }
    for file in device["files"].as_array().into_iter().flatten() {
        let path = file["path"].as_str().unwrap_or_default();
        let fact = format!("files.{path}");
        if file["is_missing"] == true {
            out.push(Answer::new(&fact, WAY, "no"));
            out.push(Answer::new(
                &fact,
                "test -e",
                shell(&format!("test -e '{}' && echo yes || echo no", quoted(path)))?.trim(),
            ));
        } else if let Some(text) = file["text"].as_str() {
            out.push(Answer::new(&fact, WAY, text.trim()));
            out.push(Answer::new(&fact, "cat", shell(&format!("cat '{}'", quoted(path)))?.trim()));
        }
    }
    let features = all("/features");
    if !features.is_empty() {
        let shown = shell("pm list features")?;
        for (name, wanted) in features {
            let fact = format!("features.{name}");
            let line = shown.lines().find_map(|line| {
                let rest = line.strip_prefix("feature:")?.strip_prefix(name.as_str())?;
                (rest.is_empty() || rest.starts_with('=')).then_some(rest)
            });
            out.push(Answer::new(&fact, WAY, if wanted == false { "no" } else { "yes" }));
            out.push(Answer::new(&fact, "pm list features", if line.is_some() { "yes" } else { "no" }));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_phone_gives_the_answers() {
        let device = json!({
            "identity": { "model": "Rose 1" },
            "processor": { "abis": ["arm64-v8a", "armeabi-v7a"], "cores": [{ "part": "0xd46" }, { "part": "0xd4d" }] },
            "screen": { "width": 2400, "height": 1080, "x_dpi": 428.6, "refresh_rates": [120, 60] },
            "place": { "latitude": 52.5163, "longitude": 13.3777, "accuracy": 8 },
            "battery": { "plugged": "usb", "temperature": 27.5 },
            "network": { "wifi": { "ssid": "Home" } },
        });
        let all = expected(&device, WAY);
        let of = |fact: &str| all.iter().find(|a| a.fact == fact).map(|a| a.answer.as_str());
        assert_eq!((of("identity.model"), of("identity.name")), (Some("Rose 1"), Some("Rose 1")));
        assert_eq!((of("processor.abis"), of("processor.cores")), (Some("arm64-v8a,armeabi-v7a"), Some("2")));
        assert_eq!((of("processor.parts"), of("processor.max_khz")), (Some("0xd46 0xd4d"), None));
        assert_eq!(
            (of("screen.size"), of("screen.refresh_rates")),
            (Some("1080x2400"), Some("[60.0, 120.0]"))
        );
        assert_eq!((of("place.at"), of("place.accuracy")), (Some("52.5163 13.3777"), Some("8")));
        assert_eq!((of("battery.plugged"), of("battery.temperature")), (Some("2"), Some("27.5")));
        assert_eq!(of("network.wifi.ssid"), Some("\"Home\""));
        assert!(all.iter().all(|a| a.way == WAY));
    }

    #[test]
    fn what_the_program_cannot_do_is_not_expected() {
        let phone = json!({ "graphics": { "vendor": "Rose", "limits": { "GL_MAX_A": 4, "GL_MAX_B": 9 }, "extensions": ["GL_A", "GL_B"] } });
        let open = [
            "device.graphics.limits[\"GL_MAX_B\"]",
            "device.graphics.extensions[\"GL_A\"]",
            "device.sensors",
            "device.graphics.vulkan.name",
        ];
        let (out, count) = without_open_parts(&phone, &open.map(str::to_owned));
        let wanted = json!({ "vendor": "Rose", "limits": { "GL_MAX_A": 4 }, "extensions": ["GL_B"] });
        assert_eq!((&out["graphics"], count), (&wanted, 2));
        let phone = json!({ "codecs": [
            { "name": "a", "max_width": 9, "max_height": 9 },
            { "name": "b", "types": ["video/a", "video/b"] },
            { "name": "c" },
        ] });
        let open = [
            "device.codecs[\"a\"].max_width",
            "device.codecs[\"b\"].types[\"video/b\"]",
            "device.codecs[\"c\"]",
            "device.codecs[\"d\"]",
        ];
        let (out, count) = without_open_parts(&phone, &open.map(str::to_owned));
        let wanted = json!([{ "name": "a", "max_height": 9 }, { "name": "b", "types": ["video/a"] }]);
        assert_eq!((&out["codecs"], count), (&wanted, 3));
        assert_eq!(expected(&json!({ "network": { "addresses": [] } }), WAY)[0].answer, "none");
    }

    #[test]
    fn a_feature_that_is_switched_off_is_seen() {
        let shown = json!({ "features": { "rose.nfc": true } });
        let is_seen = |path: &str| is_seen_feature(path, &shown);
        assert!(is_seen("device.features[\"rose.nfc\"]"));
        assert!(!is_seen("device.features[\"rose.card\"]") && !is_seen("device.codecs[\"rose.nfc\"]"));
    }

    #[test]
    fn the_shell_reads_what_the_phone_names() {
        let device = json!({
            "build": { "properties": { "vendor": { "ro.rose": "red" }, "system": { "ro.rose": "blue" } } },
            "files": [{ "path": "/sys/rose", "text": "1\n" }, { "path": "/thorn", "is_missing": true }],
            "features": { "rose.garden": true, "rose.thorn": false },
        });
        let mut shell = |command: &str| {
            Ok(match command {
                "getprop 'ro.rose'" => "red\n",
                "[ -r /vendor/build.prop ] && grep -F 'ro.rose=' /vendor/build.prop | head -n 1 || echo '! closed'" => {
                    "ro.rose=white\n"
                }
                other if other.contains("/system/build.prop") => "ro.rose=blue\n",
                "cat '/sys/rose'" => "1\n",
                "pm list features" => "feature:rose.garden=3\nfeature:rose.thorns\n",
                _ => "no\n",
            }
            .to_owned())
        };
        let all = of_lists(&device, &mut shell).unwrap();
        let of =
            |fact: &str| all.iter().filter(|a| a.fact == fact).map(|a| a.answer.as_str()).collect::<Vec<_>>();
        assert_eq!(of("build.properties.vendor.ro.rose"), ["red", "red", "white"]);
        // Another partition has the last word about it.
        assert_eq!(of("build.properties.system.ro.rose"), ["blue", "blue"]);
        assert_eq!((of("files./sys/rose"), of("files./thorn")), (vec!["1", "1"], vec!["no", "no"]));
        assert_eq!(
            (of("features.rose.garden"), of("features.rose.thorn")),
            (vec!["yes", "yes"], vec!["no", "no"])
        );
    }
}
