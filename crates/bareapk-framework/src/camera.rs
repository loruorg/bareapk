//! The cameras of a phone. The option `device.cameras` lists them, and each one sees a picture or a film of this computer, or a room that we draw.
//! Without the option there is no camera.

pub(crate) mod data;
pub(crate) mod device;
pub(crate) mod exif;
mod film;
pub(crate) mod of_phone;
pub(crate) mod request;
mod tags;
pub(crate) mod view;
pub(crate) mod work;

use bareapk_control::Phone;

use crate::session::Session;
use of_phone::Lens;

/// What the cameras of the phone are now. Their numbers count from 0.
pub(crate) fn lenses(session: &Session) -> Vec<Lens> {
    of(&session.device.phone())
}

/// The cameras of a phone.
pub(crate) fn of(phone: &Phone) -> Vec<Lens> {
    phone.cameras.iter().flatten().enumerate().map(|(number, own)| Lens::new(number, own)).collect()
}

/// What the names of their features begin with.
pub(crate) const FEATURE: &str = "android.hardware.camera";

/// One of them, by the text that Java code has for its number.
pub(crate) fn lens(session: &Session, id: &str) -> Option<Lens> {
    lenses(session).into_iter().nth(id.parse().ok()?)
}

/// What apps ask `PackageManager` for.
pub(crate) fn features(all: &[Lens]) -> Vec<&'static str> {
    use bareapk_control::phone::{CameraLevel, Facing};
    let any = |which: fn(&Lens) -> bool| all.iter().any(which);
    let own = [
        ("android.hardware.camera", any(|l| l.facing == Facing::Back)),
        ("android.hardware.camera.any", !all.is_empty()),
        ("android.hardware.camera.front", any(|l| l.facing == Facing::Front)),
        ("android.hardware.camera.external", any(|l| l.facing == Facing::External)),
        ("android.hardware.camera.flash", any(|l| l.has_flash)),
        ("android.hardware.camera.autofocus", any(|l| l.facing == Facing::Back)),
        (
            "android.hardware.camera.level.full",
            any(|l| matches!(l.level, CameraLevel::Full | CameraLevel::Level3)),
        ),
    ];
    own.into_iter().filter(|(_, has)| *has).map(|(name, _)| name).collect()
}
