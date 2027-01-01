//! A build without OpenGL, where all pictures are in memory.

use std::convert::Infallible;

use bareapk_vm::Vm;

use super::{Part, Picture};
use crate::session::Session;

/// A picture that OpenGL has drawn.
pub(crate) struct Frame(Infallible);

pub(crate) fn on_card() -> Vec<(String, u64)> {
    Vec::new()
}

pub(crate) fn rest(_: &Vm) {}

pub(crate) fn leave_card(_: &Vm) {}

pub(crate) fn has_card(_: &Vm) -> bool {
    false
}

pub(super) fn copy(frame: &Frame) -> Picture {
    match frame.0 {}
}

/// All pictures have their pixels here.
pub(super) fn is_hole(_: &Frame) -> bool {
    false
}

/// The host has no picture of its own.
pub(super) fn tell(_: &Session, _: &[Part], _: (u32, u32)) {}

/// Something with a part on a graphics card.
pub(super) struct Scene(Infallible);

impl Scene {
    pub fn card(&self) -> Option<Scene> {
        match self.0 {}
    }
}

pub(super) fn scene(_: &[Part], _: (u32, u32)) -> Option<Scene> {
    None
}

#[derive(Default)]
pub(super) struct Cards;

impl Cards {
    pub fn rest(&self) {}

    pub fn look(&self, card: &Scene, _: &Scene, _: &mut dyn FnMut(&[u8], usize)) {
        match card.0 {}
    }
}
