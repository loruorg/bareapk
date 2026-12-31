//! A build without OpenGL. Its classes are there, and their native methods are missing.

use std::sync::Arc;
use std::time::Duration;

use bareapk_vm::{Env, Method, NativeCode, Vm};

#[path = "texture.rs"]
mod texture;

pub(crate) use texture::Attached;

pub(crate) fn find(_: &Env, _: &Method) -> Option<NativeCode> {
    None
}

pub(crate) fn end(_: &Arc<Vm>, _: Duration) {}
