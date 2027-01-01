//! `SurfaceTexture` where no picture can become a texture.

use std::sync::Arc;

use bareapk_vm::Vm;

use crate::natives::view::surface::Layer;

/// A `SurfaceTexture` whose pictures no context can have.
#[derive(Default)]
pub(crate) struct Attached;

impl Attached {
    pub fn new(_: Option<u32>, _: &Layer) -> Self {
        Self
    }

    pub fn attach(&mut self, _: &Arc<Vm>, _: &Layer, _: u32) -> bool {
        false
    }

    pub fn detach(&mut self, _: &Arc<Vm>, _: &Layer) -> bool {
        false
    }

    pub fn update(&mut self, _: &Arc<Vm>, _: &Layer) -> bool {
        false
    }

    /// That of a texture that had no picture yet.
    pub fn time(&self) -> i64 {
        0
    }

    pub fn release(&mut self, _: &Arc<Vm>) {}
}
