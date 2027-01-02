//! The system of the phone: its version, its kernel, and the properties of each partition.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use bareapk_control::phone::{Build, Identity};
use bareapk_control::{Phone, SessionOptions};
use bareapk_os::{Given, GivenFile, Os, Uname};
use bareapk_vm::Vm;

use super::Part;
use super::hardware::heap_mb;
use crate::dates::{date_of, days_of};
use crate::device::Device;
use crate::image::Image;
use crate::processor;
use crate::session::Session;

pub(super) const BUILD: Part = Part { works: &["build"], fill, ..Part::new("build") };

/// `Build.TAGS` of a device that is sold. Apps take the keys for tests as a sign of a changed device.
const TAGS: &str = "release-keys";
/// Where the system itself was built, for a phone with a name that does not say it.
const MAKER: &str = "android-build";
/// The partitions, in the order in which a phone reads their properties. A later one wins.
const PARTITIONS: [&str; 6] = ["bootimage", "system", "system_ext", "vendor", "odm", "product"];

/// `name=value` lines of a property file. Lines with `import` or `#` are left out.
fn read_properties(path: &Path) -> Vec<(String, String)> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines = text.lines().filter(|l| !l.starts_with('#'));
    lines.filter_map(|l| l.split_once('=')).map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned())).collect()
}

/// Properties by name. Setting one that is there gives it another value.
#[derive(Default)]
struct All(Vec<(String, String)>);

impl All {
    fn get(&self, name: &str) -> String {
        self.0.iter().find(|(known, _)| known == name).map(|(_, value)| value.clone()).unwrap_or_default()
    }

    fn set(&mut self, name: impl Into<String>, value: impl Into<String>) {
        let name = name.into();
        self.0.retain(|(known, _)| *known != name);
        self.0.push((name, value.into()));
    }

    /// Only when somebody has given it.
    fn set_given(&mut self, name: &str, value: Option<impl Into<String>>) {
        if let Some(value) = value {
            self.set(name, value);
        }
    }
}

/// `Mon Aug  5 10:20:30 UTC 2024`, as the command `date` writes it.
fn date_text(seconds: u64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] =
        ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    let (year, month, day) = date_of(days as i64);
    let (weekday, month) = (DAYS[(days % 7) as usize], MONTHS[(month - 1).clamp(0, 11) as usize]);
    format!("{weekday} {month} {day:2} {:02}:{:02}:{:02} UTC {year}", rest / 3600, rest / 60 % 60, rest % 60)
}

/// When the system was built, in seconds since 1970. A maker builds it within some weeks of its security patch.
fn built_at(phone: &Phone) -> Option<u64> {
    const NOON: i64 = 12 * 3600;
    let of_patch = || {
        let mut parts = phone.build.security_patch.as_ref()?.split('-').map(|part| part.parse::<i64>().ok());
        let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
        u64::try_from(days_of(year, month, day) * 86_400 + NOON).ok()
    };
    phone.build.time.map(|time| time / 1000).or_else(of_patch)
}

/// The properties of the platform, and what this phone says about itself. `own` is the processor type of the app.
pub(crate) fn properties(
    options: &SessionOptions,
    image: &Image,
    device: &Device,
    own: Option<&str>,
) -> Vec<(String, String)> {
    let mut all = All(read_properties(&image.path("etc/build.prop")));
    let phone = device.phone();
    system(&mut all, &phone, device.api);
    let state = device.state();
    let zone = phone.region.time_zone.clone().or_else(|| options.time_zone.clone());
    let zone = zone.unwrap_or_else(usual_time_zone);
    for (name, value) in processor::properties(image.of_phone.as_ref().unwrap_or(&image.abis), own) {
        all.set(name, value);
    }
    all.set_given("ro.config.low_ram", phone.memory.is_low_ram.map(|is_low| is_low.to_string()));
    all.set_given("ro.runtime.firstboot", device.start.shown.map(|at| at.to_string()));
    let (large, usual) = heap_mb(&phone);
    for (name, value) in [
        // An app writes its update into files. Without this it goes through a socket and a thread that copies it.
        ("fw.revocable_fd", "true"),
        ("ro.debuggable", "0"),
        ("ro.secure", "1"),
        ("ro.sf.lcd_density", &state.display.density.to_string()),
        ("ro.crypto.state", "encrypted"),
        ("ro.crypto.type", "file"),
        ("ro.opengles.version", &super::graphics::version(device).to_string()),
        ("ro.zygote", "zygote64"),
        ("sys.boot_completed", "1"),
        ("dev.bootcomplete", "1"),
        ("init.svc.zygote", "running"),
        ("persist.sys.locale", &state.locale),
        ("persist.sys.timezone", &zone),
        ("persist.sys.dalvik.vm.lib.2", "libart.so"),
        ("dalvik.vm.heapsize", &format!("{large}m")),
        ("dalvik.vm.heapgrowthlimit", &format!("{usual}m")),
    ] {
        all.set(name, value);
    }
    all.set_given("ro.hardware.egl", super::graphics::driver(device));
    all.set_given("ro.hardware.vulkan", super::graphics::driver(device));
    for (_, own) in entries(&phone) {
        own.iter().for_each(|(name, value)| all.set(name, value));
    }
    all.0
}

/// What somebody has given for each partition.
fn entries(phone: &Phone) -> [(&'static str, &BTreeMap<String, String>); 6] {
    let own = &phone.build.properties;
    let all = [&own.bootimage, &own.system, &own.system_ext, &own.vendor, &own.odm, &own.product];
    std::array::from_fn(|n| (PARTITIONS[n], all[n]))
}

/// What the phone and its system are called. What nobody has given follows from the rest, or is that of BareAPK.
fn system(all: &mut All, phone: &Phone, api: u32) {
    let (who, build) = (&phone.identity, &phone.build);
    let or = |given: &Option<String>, other: &str| given.clone().unwrap_or_else(|| other.to_owned());
    let (brand, maker, model) =
        (or(&who.brand, "BareAPK"), or(&who.manufacturer, "BareAPK"), or(&who.model, "BareAPK"));
    let device = or(&who.device, "bareapk");
    let (product, board, hardware) =
        (or(&who.product, &device), or(&who.board, &device), or(&who.hardware, &device));
    let builder = if who.device.is_some() { MAKER } else { "bareapk" };
    let [id, count] = [("id", &build.id), ("version.incremental", &build.incremental)]
        .map(|(name, given)| or(given, &all.get(&format!("ro.build.{name}"))));
    let (kind, tags) = (or(&build.kind, "user"), or(&build.tags, TAGS));
    let release = all.get("ro.build.version.release");
    // The parts of the fingerprint are those that the other names say.
    let fingerprint = format!("{brand}/{product}/{device}:{release}/{id}/{count}:{kind}/{tags}");
    let description = format!("{product}-{kind} {release} {id} {count} {tags}");
    for (name, value) in [
        ("ro.product.brand", &*brand),
        ("ro.product.manufacturer", &maker),
        ("ro.product.model", &model),
        ("ro.product.name", &product),
        ("ro.product.device", &device),
        ("ro.product.board", &board),
        ("ro.board.platform", &or(&who.platform, &hardware)),
        ("ro.hardware", &hardware),
        ("ro.boot.hardware", &hardware),
        ("ro.bootloader", &or(&who.bootloader, "unknown")),
        ("ro.product.first_api_level", &build.first_api_level.map_or(api, u32::from).to_string()),
        ("ro.build.fingerprint", &fingerprint),
        ("ro.build.description", &description),
        ("ro.build.display.id", &or(&build.display, &id)),
        ("ro.build.flavor", &format!("{product}-{kind}")),
        ("ro.build.product", &device),
        // Developer builds of the platform run slow checks.
        ("ro.build.type", &kind),
        ("ro.build.tags", &tags),
        ("ro.build.user", &or(&build.user, builder)),
        ("ro.build.host", &or(&build.host, builder)),
    ] {
        all.set(name, value);
    }
    let seconds = built_at(phone);
    for (name, value) in [
        ("ro.boot.bootloader", &who.bootloader),
        ("ro.soc.manufacturer", &who.soc_manufacturer),
        ("ro.soc.model", &who.soc_model),
        ("gsm.version.baseband", &who.radio),
        ("ro.build.id", &build.id),
        ("ro.build.version.incremental", &build.incremental),
        ("ro.build.version.security_patch", &build.security_patch),
        ("ro.build.version.base_os", &build.base_os),
        ("ro.build.date.utc", &seconds.map(|seconds| seconds.to_string())),
        ("ro.build.date", &seconds.map(date_text)),
    ] {
        all.set_given(name, value.clone());
    }
    // Each part of the system says the same. An app that finds two makers takes the device for a changed one.
    for part in PARTITIONS {
        for (name, value) in [("fingerprint", &fingerprint), ("type", &kind), ("tags", &tags)] {
            all.set(format!("ro.{part}.build.{name}"), value);
        }
        for (name, value) in [
            ("id", &build.id),
            ("version.incremental", &build.incremental),
            ("date.utc", &seconds.map(|seconds| seconds.to_string())),
            ("date", &seconds.map(date_text)),
        ] {
            all.set_given(&format!("ro.{part}.build.{name}"), value.clone());
        }
        for (name, value) in [
            ("brand", &brand),
            ("manufacturer", &maker),
            ("model", &model),
            ("device", &device),
            ("name", &product),
        ] {
            all.set(format!("ro.product.{part}.{name}"), value);
        }
    }
}

/// The `build.prop` of each partition, as the phone has them: only the system itself reads them, and `adb` as root. Without a name of
/// its own, a phone has the file of the platform.
pub(super) fn files(os: &Os, phone: &Phone, image: &Path) -> Vec<GivenFile> {
    if phone.identity == Identity::default() && phone.build == Build::default() {
        return Vec::new();
    }
    let of_platform: Vec<String> =
        read_properties(&image.join("etc/build.prop")).into_iter().map(|(name, _)| name).collect();
    let of_vendor = ["ro.board.platform", "ro.product.board", "ro.soc.", "ro.product.first_api_level"];
    let all = os.properties();
    let file = |(partition, own): (&str, &BTreeMap<String, String>)| {
        let path = match partition {
            "bootimage" => return None,
            "system" | "vendor" => format!("/{partition}/build.prop"),
            _ => format!("/{partition}/etc/build.prop"),
        };
        let names = [format!("ro.product.{partition}."), format!("ro.{partition}.")];
        let is_own = |name: &str| {
            own.contains_key(name)
                || names.iter().any(|start| name.starts_with(start))
                || partition == "system" && of_platform.iter().any(|known| known == name)
                || partition == "vendor" && of_vendor.iter().any(|start| name.starts_with(start))
        };
        let lines = all.iter().filter(|(name, _)| is_own(name)).map(|(name, value)| {
            // Another partition can have the last word about a name, and this one says its own all the same.
            format!("{name}={}\n", own.get(name).unwrap_or(value))
        });
        let text = format!("# begin build properties\n{}# end build properties\n", lines.collect::<String>());
        Some(GivenFile { path, what: Given::Bytes(text.into_bytes()), mode: Some(0o600), modified: None })
    };
    entries(phone).into_iter().filter_map(file).collect()
}

/// The time zone when nobody has given one.
pub(super) fn usual_time_zone() -> String {
    host_time_zone().unwrap_or_else(|| "UTC".into())
}

/// The time zone of the host, by its name in the database of time zones.
fn host_time_zone() -> Option<String> {
    if let Ok(name) = std::env::var("TZ")
        && name.contains('/')
    {
        return Some(name);
    }
    let target = std::fs::read_link("/etc/localtime").ok()?;
    let target = target.to_str()?;
    target.split_once("zoneinfo/").map(|(_, name)| name.to_owned())
}

/// What `uname` says of the kernel.
pub(crate) fn name_kernel(phone: &Phone, uname: &mut Uname) {
    if phone.is_named() {
        // The kernel of a phone does not have the name of this program.
        uname.release = uname.release.trim_end_matches("-bareapk").to_owned();
    }
    if let Some(seconds) = built_at(phone) {
        uname.version = format!("#1 SMP PREEMPT {}", date_text(seconds));
    }
    let Build { kernel_release, kernel_version, .. } = &phone.build;
    for (place, given) in [(&mut uname.release, kernel_release), (&mut uname.version, kernel_version)] {
        if let Some(given) = given {
            place.clone_from(given);
        }
    }
}

/// The values that the app sees now, where nobody has given any.
fn fill(_: &Arc<Vm>, session: &Session, phone: &mut Phone) {
    let get = |name: &str| session.os.property(name).filter(|value| !value.is_empty());
    let uname = session.os.uname();
    let build = &mut phone.build;
    for (place, name) in [
        (&mut build.id, "ro.build.id"),
        (&mut build.display, "ro.build.display.id"),
        (&mut build.incremental, "ro.build.version.incremental"),
        (&mut build.security_patch, "ro.build.version.security_patch"),
        (&mut build.kind, "ro.build.type"),
        (&mut build.tags, "ro.build.tags"),
        (&mut build.user, "ro.build.user"),
        (&mut build.host, "ro.build.host"),
        (&mut build.base_os, "ro.build.version.base_os"),
        (&mut build.fingerprint, "ro.build.fingerprint"),
    ] {
        if place.is_none() {
            *place = get(name);
        }
    }
    let number = |name: &str| get(name)?.parse::<u64>().ok();
    build.time = build.time.or_else(|| Some(number("ro.build.date.utc")? * 1000));
    let level = || number("ro.product.first_api_level")?.try_into().ok();
    build.first_api_level = build.first_api_level.or_else(level);
    build.kernel_release.get_or_insert(uname.release);
    build.kernel_version.get_or_insert(uname.version);
}

#[cfg(test)]
mod tests {
    use bareapk_control::phone::PROPERTIES;
    use serde_json::json;

    use super::*;

    fn made(json: &serde_json::Value) -> All {
        let platform = [
            ("ro.build.id", "P1"),
            ("ro.build.version.incremental", "1"),
            ("ro.build.version.release", "14"),
        ];
        let mut all = All(platform.map(|(name, value)| (name.to_owned(), value.to_owned())).into());
        system(&mut all, &Phone::read(json).unwrap(), 34);
        all
    }

    #[test]
    fn a_phone_without_a_name_is_that_of_bareapk() {
        let all = made(&json!({}));
        assert_eq!(all.get("ro.build.fingerprint"), "BareAPK/bareapk/bareapk:14/P1/1:user/release-keys");
        assert_eq!(all.get("ro.build.description"), "bareapk-user 14 P1 1 release-keys");
        let names = [
            "ro.product.model",
            "ro.product.vendor.brand",
            "ro.board.platform",
            "ro.build.host",
            "ro.build.display.id",
        ];
        assert_eq!(names.map(|name| all.get(name)), ["BareAPK", "BareAPK", "bareapk", "bareapk", "P1"]);
        assert_eq!(
            (all.get("ro.soc.model"), all.get("ro.product.first_api_level")),
            (String::new(), "34".into())
        );
    }

    #[test]
    fn a_phone_names_itself_everywhere() {
        let all = made(&json!({
            "identity": { "brand": "example", "manufacturer": "Example", "model": "Example 1", "device": "one", "platform": "chip" },
            "build": { "id": "AB1C", "incremental": "7", "time": 1_722_853_230_000u64, "first_api_level": 33 }
        }));
        let fingerprint = "example/one/one:14/AB1C/7:user/release-keys";
        for name in ["ro.build.fingerprint", "ro.vendor.build.fingerprint", "ro.bootimage.build.fingerprint"]
        {
            assert_eq!(all.get(name), fingerprint, "{name}");
        }
        for (name, value) in [
            ("ro.product.odm.model", "Example 1"),
            ("ro.product.name", "one"),
            ("ro.hardware", "one"),
            ("ro.board.platform", "chip"),
            ("ro.system.build.id", "AB1C"),
            ("ro.build.date", "Mon Aug  5 10:20:30 UTC 2024"),
            ("ro.product.first_api_level", "33"),
            ("ro.build.user", "android-build"),
        ] {
            assert_eq!(all.get(name), value, "{name}");
        }
        assert!(all.0.iter().all(|(_, value)| !value.to_lowercase().contains("bareapk")), "{:?}", all.0);
        let patched = made(&json!({ "build": { "security_patch": "2024-08-05" } }));
        assert_eq!(patched.get("ro.build.date"), "Mon Aug  5 12:00:00 UTC 2024");
    }

    /// The list that refuses a second value, and what is made here, are about the same names.
    #[test]
    fn a_field_reaches_its_properties() {
        let empty = made(&json!({}));
        for (name, field) in PROPERTIES {
            let (part, field) = field.split_once('.').unwrap();
            let value = match field {
                _ if !matches!(part, "identity" | "build") => continue,
                // Only those who may know it get it.
                "serial" => continue,
                "fingerprint" => json!("example/p/d:14/P1/1:user/release-keys"),
                "time" => json!(86_400_000),
                "first_api_level" => json!(21),
                "security_patch" => json!("2024-01-01"),
                _ => json!("example"),
            };
            let phone = if field == "fingerprint" {
                json!({ "identity": { "brand": "example", "product": "p", "device": "d" }, "build": { "id": "P1", "incremental": "1", field: value } })
            } else {
                json!({ part: { field: value } })
            };
            assert_ne!(made(&phone).get(name), empty.get(name), "{name}");
        }
    }
}
