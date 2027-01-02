//! What the graphics card says about itself. OpenGL, EGL, the properties, `PackageManager` and the shell all ask [`names`], and Vulkan asks
//! [`vulkan`].

use std::sync::Arc;

use bareapk_control::phone::{Graphics, Vulkan};
use bareapk_control::{Failure, FailureKind, Phone};
use bareapk_gl::names::{Card, Names};
use bareapk_vm::Vm;

use super::Part;
use crate::device::Device;
use crate::session::{self, Session};

pub(super) const GRAPHICS: Part = Part {
    works: &[
        "graphics.vendor",
        "graphics.renderer",
        "graphics.version",
        "graphics.egl_vendor",
        "graphics.egl_version",
        "graphics.extensions",
        "graphics.egl_extensions",
        "graphics.limits",
        "graphics.vulkan",
    ],
    fill,
    only_shown,
    ..Part::new("graphics")
};

/// A phone that says nothing about its card has no name of ours there. Without a phone, all of it is as it is.
fn read(phone: &Phone) -> Result<Names, Failure> {
    if *phone == Phone::default() {
        return Ok(Names::default());
    }
    let Graphics {
        vendor,
        renderer,
        version,
        egl_vendor,
        egl_version,
        extensions,
        egl_extensions,
        limits,
        ..
    } = phone.graphics.clone();
    let limits = limits.into_iter().collect();
    let card =
        Card { vendor, renderer, version, egl_vendor, egl_version, extensions, egl_extensions, limits };
    Names::of(card).map_err(|e| Failure::new(FailureKind::InvalidRequest, format!("device.graphics.{e}")))
}

/// An error names the value that no card can have.
pub(crate) fn check(phone: &Phone) -> Result<(), Failure> {
    check_vulkan(&phone.graphics.vulkan)?;
    read(phone).map(drop)
}

/// Bytes of a name that Vulkan has room for.
const NAME: usize = 255;

fn check_vulkan(own: &Vulkan) -> Result<(), Failure> {
    let wrong = |field: &str, is: String, must: &str| {
        let text = format!("device.graphics.vulkan.{field} is {is}. It must {must}.");
        Err(Failure::new(FailureKind::InvalidRequest, text))
    };
    if let Some(text) = own.api_version.as_ref().filter(|text| number(text).is_none()) {
        return wrong("api_version", format!("{text:?}"), "have three numbers, such as 1.3.128");
    }
    if let Some(name) = own.name.as_ref().filter(|name| name.len() > NAME || name.contains('\0')) {
        return wrong("name", format!("{name:?}"), "have at most 255 bytes, without a zero");
    }
    let numbers =
        [("vendor_id", own.vendor_id), ("device_id", own.device_id), ("driver_version", own.driver_version)];
    for (field, value) in numbers {
        if let Some(value) = value.filter(|value| u32::try_from(*value).is_err()) {
            return wrong(field, value.to_string(), "be at most 4294967295");
        }
    }
    Ok(())
}

/// The number that Vulkan makes of a version such as `1.3.128`. None for a text that is no version.
fn number(version: &str) -> Option<u32> {
    let mut parts = version.split('.').map(|part| part.parse::<u32>().ok());
    let (major, minor, patch) = (parts.next()??, parts.next()??, parts.next()??);
    let fits = parts.next().is_none() && (1..1 << 7).contains(&major) && minor < 1 << 10 && patch < 1 << 12;
    fits.then_some(major << 22 | minor << 12 | patch)
}

/// What the card says in Vulkan. None without a phone. What a phone does not say about it comes from its OpenGL.
#[cfg(feature = "code")]
pub(crate) fn vulkan(device: &Device) -> Option<bareapk_vulkan::Names> {
    let phone = device.phone();
    if *phone == Phone::default() {
        return None;
    }
    let (names, own) = (names(device), &phone.graphics.vulkan);
    let small = |value: Option<u64>| value.and_then(|value| u32::try_from(value).ok());
    let version = names.version_text(names.version());
    Some(bareapk_vulkan::Names {
        name: own.name.clone().unwrap_or_else(|| names.renderer(|| names.vendor().to_owned())),
        vendor: small(own.vendor_id).unwrap_or_else(|| bareapk_vulkan::Names::vendor_of(names.vendor())),
        device: small(own.device_id).unwrap_or(0),
        driver: small(own.driver_version).unwrap_or(0),
        // The same release of the driver does both.
        release: version.splitn(4, ' ').nth(3).unwrap_or_default().to_owned(),
        version: own.api_version.as_deref().and_then(number),
    })
}

/// Puts in what an app reads in Vulkan, where the phone says nothing. Nobody opens the driver of the computer for this.
#[cfg(feature = "code")]
fn fill_vulkan(session: &Session, own: &mut Vulkan) {
    let Some(names) = vulkan(&session.device) else { return };
    own.name.get_or_insert(names.name);
    own.vendor_id.get_or_insert(names.vendor.into());
    own.device_id.get_or_insert(names.device.into());
    own.driver_version.get_or_insert(names.driver.into());
}

/// A newer version than that of the computer. Only an app that gets Vulkan can see that.
fn has_old_vulkan(vm: &Arc<Vm>, phone: &Phone) -> bool {
    let wanted = phone.graphics.vulkan.api_version.as_deref().and_then(number);
    let has = || session::of(vm)?.vulkan();
    wanted.is_some_and(|wanted| has().is_some_and(|has| has >> 12 < wanted >> 12))
}

/// What the card says. The phone was checked at the start, and this part of it stays.
pub(crate) fn names(device: &Device) -> Names {
    read(&device.phone()).unwrap_or_default()
}

/// The version of OpenGL ES in the form of `reqGlEsVersion`.
pub(crate) fn version(device: &Device) -> u32 {
    names(device).packed_version()
}

/// The name of the driver in `ro.hardware.egl` and `ro.hardware.vulkan`. None for a card of which nobody knows it.
pub(crate) fn driver(device: &Device) -> Option<&'static str> {
    let renderer = device.phone().graphics.renderer.clone()?.to_lowercase();
    ["mali", "adreno", "powervr"].into_iter().find(|name| renderer.contains(name))
}

/// The lines of `dumpsys SurfaceFlinger` about the card. Without a phone, there are none.
pub(crate) fn dump(device: &Device) -> String {
    if *device.phone() == Phone::default() {
        return String::new();
    }
    let names = names(device);
    let version = names.version_text(names.version());
    let (vendor, renderer) = (names.vendor(), names.renderer(String::new));
    format!("GLES: {vendor}, {renderer}, {version}\n{}\n", names.extensions(names.version()).join(" "))
}

fn fill(_: &Arc<Vm>, session: &Session, phone: &mut Phone) {
    let (names, own) = (names(&session.device), &mut phone.graphics);
    let version = names.version();
    let texts = [
        (&mut own.vendor, names.vendor().to_owned()),
        (&mut own.renderer, names.renderer(|| names.vendor().to_owned())),
        (&mut own.version, names.version_text(version)),
        (&mut own.egl_vendor, names.egl_vendor().to_owned()),
        (&mut own.egl_version, names.egl_version().to_owned()),
    ];
    texts.into_iter().for_each(|(to, text)| _ = to.get_or_insert(text));
    let list = |all: Vec<&str>| all.into_iter().map(str::to_owned).collect();
    // An app sees less than a phone has, where we cannot do all of it.
    own.extensions = Some(list(names.extensions(version)));
    own.egl_extensions = Some(list(names.egl_extensions().split_whitespace().collect()));
    for (name, value) in names.limits() {
        own.limits.insert(name.to_owned(), value);
    }
    #[cfg(feature = "code")]
    fill_vulkan(session, &mut own.vulkan);
}

fn only_shown(vm: &Arc<Vm>, phone: &Phone) -> Vec<String> {
    let names = read(phone).unwrap_or_default();
    let missing = names.not_supported().iter().map(|m| format!("graphics.{}[{:?}]", m.list, m.name));
    missing.chain(has_old_vulkan(vm, phone).then(|| "graphics.vulkan.api_version".to_owned())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrong_limit_has_its_whole_path() {
        let with = |value: i64| {
            let limits = [("GL_MAX_TEXTURE_SIZE".to_owned(), value)].into();
            Phone { graphics: Graphics { limits, ..Graphics::default() }, ..Phone::default() }
        };
        // One that is better than ours is no error.
        assert!(check(&with(65536)).is_ok());
        let error = check(&with(-1)).unwrap_err();
        assert_eq!(
            (error.kind, error.message.as_str()),
            (
                FailureKind::InvalidRequest,
                "device.graphics.limits[\"GL_MAX_TEXTURE_SIZE\"] is -1. It must be 0 or more."
            )
        );
        assert!(check(&Phone::default()).is_ok());
    }

    #[test]
    fn a_version_of_vulkan_has_three_numbers() {
        assert_eq!(number("1.3.128"), Some(1 << 22 | 3 << 12 | 128));
        for wrong in ["", "1.3", "1.3.128.1", "0.9.1", "1.3.x", "1.3.4096", "-1.3.1"] {
            assert_eq!(number(wrong), None, "{wrong}");
        }
        let with = |vulkan: Vulkan| Phone {
            graphics: Graphics { vulkan, ..Graphics::default() },
            ..Phone::default()
        };
        let version = Vulkan { api_version: Some("1.3".into()), ..Vulkan::default() };
        assert_eq!(
            check(&with(version)).unwrap_err().message,
            "device.graphics.vulkan.api_version is \"1.3\". It must have three numbers, such as 1.3.128."
        );
        let vendor = Vulkan { vendor_id: Some(1 << 32), ..Vulkan::default() };
        assert!(check(&with(vendor)).unwrap_err().message.contains("vulkan.vendor_id is 4294967296"));
        assert!(check(&with(Vulkan { vendor_id: Some(0x13b5), ..Vulkan::default() })).is_ok());
    }
}
