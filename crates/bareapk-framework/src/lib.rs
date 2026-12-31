//! Native methods and system services of the Android framework, written in Rust for BareAPK.

mod app;
mod bars;
mod beside;
mod callback;
mod dates;
mod device;
mod engine;
mod files;
mod gl;
mod guest;
mod image;
mod instrument;
mod java;
mod kept;
mod launch;
mod linker;
mod made;
mod mix;
mod natives;
mod permission;
mod processor;
mod quiet;
mod raw;
mod screen;
mod services;
mod session;
mod sheet;
mod start;
mod system;
#[cfg(test)]
mod tests;
mod text;
mod timeline;
mod trial;
mod web;

use std::sync::Arc;

use bareapk_control::{Engine, EngineHost, Failure, SessionOptions};
use bareapk_vm::Registry;

pub use bareapk_os::{patiently, wait_for_saves};
pub use engine::again::App;
pub use engine::{Runtime, Settings};
pub use image::{FORMAT as IMAGE_FORMAT, RULES as IMAGE_RULES};
pub use made::forget;
pub use start::{Addresses, USES_START_IMAGE, make_app_image, make_start_image, survey_start_image};
pub use web::browser_folder;

/// Adds the natives of the framework to a runtime that has not started yet.
pub fn register(reg: &mut Registry) {
    // The providers have databases of their own.
    bareapk_sql::watch_waits(bareapk_vm::is_running);
    natives::register(reg);
    guest::register(reg);
    web::register(reg);
    // The last one, because it names what the others have added.
    start::register(reg);
}

/// Starts an app. The call returns when its runtime exists and its main thread runs. `host` gets everything that happens
/// from then on.
pub fn start(options: SessionOptions, host: Arc<dyn EngineHost>) -> Result<Arc<dyn Engine>, Failure> {
    Ok(Arc::new(App::start(options, host)?))
}
