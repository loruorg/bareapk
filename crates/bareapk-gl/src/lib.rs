//! EGL and OpenGL ES for Android apps in BareAPK, on top of wgpu.
//!
//! - `egl` connects contexts with windows. An app starts here.
//! - `glsl` compiles shaders.
//! - `context` is the state machine: it keeps what a program sets, and checks each call.
//! - `es1` makes shaders from the settings of version 1.1.
//! - `api` has all functions by their names, for callers that have only numbers and addresses.
//! - `device` is what the state machine wants from a back end. `gpu` is the one for graphics cards, `soft` the one for
//!   processors, and `auto` starts with the second and changes to the first when an app draws much.

mod alive;
pub mod api;
pub mod auto;
pub mod context;
pub mod device;
pub mod egl;
mod es1;
#[allow(non_upper_case_globals)] // The names are those of OpenGL.
pub mod gl;
pub mod glsl;
pub mod gpu;
pub mod limits;
mod pixels;
pub mod show;
pub mod soft;

pub use pixels::format;
