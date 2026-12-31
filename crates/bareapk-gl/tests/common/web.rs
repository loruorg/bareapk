//! Apps in a page, whose host has the functions for OpenGL ES.

use std::sync::Arc;

use bareapk_gl::remote::Page;

use super::remote::Remote;
use super::{App, Back, watch};

/// The host of the page.
struct Host;

#[link(wasm_import_module = "bareapk")]
unsafe extern "C" {
    fn gl_send(context: u32, block: *mut u32, before: *mut u32) -> i32;
    fn gl_wait(block: *mut u32) -> i32;
}

impl Page for Host {
    fn send(&self, context: u32, block: *mut u32, _: usize, before: Option<*mut u32>) -> bool {
        // SAFETY: the block stays as it is until the page says that it is done.
        unsafe { gl_send(context, block, before.unwrap_or(std::ptr::null_mut())) != 0 }
    }

    fn wait(&self, block: *mut u32) -> bool {
        // SAFETY: as above.
        unsafe { gl_wait(block) != 0 }
    }
}

/// Runs a scene in the page. It has version 3.0 at most.
pub fn everywhere(version: u32, scene: impl Fn(&mut App)) {
    if !(20..=30).contains(&version) {
        eprintln!("a page has no version {version}, so this scene does not run");
        return;
    }
    watch();
    let size = (64, 48);
    let remote = Remote::new(Arc::new(Host), Some(size));
    let mut app = App { back: Back::Page(remote), name: "the page".into(), size };
    scene(&mut app);
    app.check();
}

/// A scene that WebGL cannot have. The test says why.
pub fn on_devices(_: u32, _: impl Fn(&mut App)) {
    eprintln!("WebGL has no equal for this scene, so it does not run");
}
