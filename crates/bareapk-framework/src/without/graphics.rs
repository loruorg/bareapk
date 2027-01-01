//! A build without OpenGL has no card that says something.

use bareapk_control::{Failure, Phone};

use super::Part;
use crate::device::Device;

pub(super) const GRAPHICS: Part = Part::new("graphics");

pub(crate) fn check(_: &Phone) -> Result<(), Failure> {
    Ok(())
}

/// The newest version, as in a build with OpenGL.
pub(crate) fn version(_: &Device) -> u32 {
    0x3_0002
}

pub(crate) fn driver(_: &Device) -> Option<&'static str> {
    None
}

pub(crate) fn dump(_: &Device) -> String {
    String::new()
}
