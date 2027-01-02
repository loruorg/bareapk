//! Native methods and system services of the Android framework, written in Rust for BareAPK.
//!
//! Parts that a build can leave out are features. Each has a file of the same name in `without`, which takes its place there and
//! does what a device without that part does.

// What only a missing part uses stays in the core, so that the parts need no names of each other in it.
#![cfg_attr(
    not(all(
        feature = "code",
        feature = "discovery",
        feature = "gl",
        feature = "jit",
        feature = "pages",
        feature = "pdf"
    )),
    allow(dead_code)
)]

mod app;
mod bars;
mod beside;
mod callback;
mod camera;
#[cfg(feature = "code")]
mod code;
#[cfg(not(feature = "code"))]
#[path = "without/code.rs"]
mod code;
#[cfg(feature = "jit")]
mod compiler;
#[cfg(not(feature = "jit"))]
#[path = "without/compiler.rs"]
mod compiler;
mod dates;
mod device;
mod drawing;
mod engine;
mod files;
#[cfg(feature = "gl")]
mod gl;
#[cfg(all(feature = "gl-remote", not(feature = "gl")))]
#[path = "gl/remote.rs"]
mod gl;
#[cfg(not(any(feature = "gl", feature = "gl-remote")))]
#[path = "without/gl.rs"]
mod gl;
#[cfg(feature = "code")]
mod guest;
mod image;
mod instrument;
mod jars;
mod java;
mod kept;
mod launch;
mod linker;
mod made;
mod mix;
mod motion;
mod natives;
mod permission;
mod phone;
mod processes;
mod processor;
mod quiet;
mod raw;
mod screen;
mod sensors;
mod services;
mod session;
mod sheet;
mod start;
mod system;
#[cfg(test)]
mod tests;
mod text;
mod timeline;
mod tool;
mod trial;
#[cfg(feature = "pages")]
mod web;
#[cfg(not(feature = "pages"))]
#[path = "without/web.rs"]
mod web;
mod worker;

use std::sync::Arc;

use bareapk_control::{Engine, EngineHost, Failure, SessionOptions};
use bareapk_vm::Registry;

#[cfg(all(feature = "gl-remote", not(feature = "gl")))]
pub use bareapk_gl::remote::Page as GlPage;
pub use bareapk_os::{patiently, wait_for_saves};
pub use compiler::Options as CompilerOptions;
pub use engine::again::App;
pub use engine::{Runtime, Settings};
#[cfg(all(feature = "gl-remote", not(feature = "gl")))]
pub use gl::draw_with;
pub use image::{FORMAT as IMAGE_FORMAT, RULES as IMAGE_RULES};
pub use made::forget;
pub use start::{Addresses, USES_START_IMAGE, make_app_image, make_start_image, survey_start_image};
#[cfg(feature = "pages")]
pub use web::browser_folders;

/// Adds the natives of the framework to a runtime that has not started yet.
pub fn register(reg: &mut Registry) {
    // The providers have databases of their own.
    bareapk_sql::watch_waits(bareapk_vm::is_running);
    natives::register(reg);
    code::register(reg);
    web::register(reg);
    // The last one, because it names what the others have added.
    start::register(reg);
}

/// Starts an app. The call returns when its runtime exists and its main thread runs. `host` gets everything that happens
/// from then on.
pub fn start(options: SessionOptions, host: Arc<dyn EngineHost>) -> Result<Arc<dyn Engine>, Failure> {
    Ok(Arc::new(App::start(options, host)?))
}
