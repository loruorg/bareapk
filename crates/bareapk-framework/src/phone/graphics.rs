//! What the graphics card says about itself. OpenGL, EGL, the properties, `PackageManager` and the shell all ask [`names`].

use std::sync::Arc;

use bareapk_control::phone::Graphics;
use bareapk_control::{Failure, FailureKind, Phone};
use bareapk_gl::names::{Card, Names};
use bareapk_vm::Vm;

use super::Part;
use crate::device::Device;
use crate::session::Session;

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

/// An error names the value that the card of this computer cannot have.
pub(crate) fn check(phone: &Phone) -> Result<(), Failure> {
    read(phone).map(drop)
}

/// What the card says. The phone was checked at the start, and this part of it stays.
pub(crate) fn names(device: &Device) -> Names {
    read(&device.phone()).unwrap_or_default()
}

/// The version of OpenGL ES in the form of `reqGlEsVersion`.
pub(crate) fn version(device: &Device) -> u32 {
    names(device).packed_version()
}

/// The name of the driver in `ro.hardware.egl`. None for a card of which nobody knows it.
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
    own.extensions.get_or_insert_with(|| list(names.extensions(version)));
    own.egl_extensions.get_or_insert_with(|| list(names.egl_extensions().split_whitespace().collect()));
    for (name, value) in names.limits() {
        own.limits.entry(name.to_owned()).or_insert(value);
    }
}

fn only_shown(_: &Arc<Vm>, phone: &Phone) -> Vec<String> {
    let names = read(phone).unwrap_or_default();
    let in_list = |list: &'static str, all: Vec<(usize, String)>| {
        all.into_iter().map(move |(i, name)| format!("graphics.{list}[{i}]: {name}"))
    };
    let (gl, egl) = names.not_supported();
    in_list("extensions", gl).chain(in_list("egl_extensions", egl)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limit_over_ours_has_its_whole_path() {
        let limits = [("GL_MAX_TEXTURE_SIZE".to_owned(), 65536)].into();
        let phone = Phone { graphics: Graphics { limits, ..Graphics::default() }, ..Phone::default() };
        let error = check(&phone).unwrap_err();
        assert_eq!(
            (error.kind, error.message.as_str()),
            (
                FailureKind::InvalidRequest,
                "device.graphics.limits[\"GL_MAX_TEXTURE_SIZE\"] is 65536. It must be 0 to 16384."
            )
        );
        assert!(check(&Phone::default()).is_ok());
    }
}
