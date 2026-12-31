//! A build without OpenGL. Its classes are there, and their native methods are missing.

use std::sync::Arc;
use std::time::Duration;

use bareapk_vm::{Env, Method, NativeCode, Vm};

use crate::natives::view::surface::Layer;

pub(crate) fn find(_: &Env, _: &Method) -> Option<NativeCode> {
    None
}

pub(crate) fn end(_: &Arc<Vm>, _: Duration) {}

/// A `SurfaceTexture` whose pictures no context can have.
#[derive(Default)]
pub(crate) struct Attached;

impl Attached {
    pub fn new(_: Option<u32>) -> Self {
        Self
    }

    pub fn attach(&mut self, _: &Arc<Vm>, _: u32) -> bool {
        false
    }

    pub fn detach(&mut self, _: &Arc<Vm>) -> bool {
        false
    }

    pub fn update(&mut self, _: &Arc<Vm>, _: &Layer) -> bool {
        false
    }

    pub fn release(&mut self, _: &Arc<Vm>) {}
}
