//! EGL and OpenGL ES for Android apps in BareAPK, on top of wgpu.
//!
//! - `egl` connects contexts with windows. An app starts here.
//! - `glsl` compiles shaders.
//! - `context` is the state machine: it keeps what a program sets, and checks each call.
//! - `es1` makes shaders from the settings of version 1.1.
//! - `api` has all functions by their names, for callers that have only numbers and addresses.
//! - `device` is what the state machine wants from a back end. `gpu` is the one for graphics cards, `soft` the one for
//!   processors, and `auto` starts with the second and changes to the first when an app draws much.
//! - `remote` is for a place where somebody else draws, such as a web page. It writes the calls as numbers.
//!
//! Without the feature `draw` there is only `remote`, with the names and numbers that it needs.

#[cfg(feature = "draw")]
mod alive;
pub mod api;
#[cfg(feature = "draw")]
pub mod auto;
#[cfg(feature = "draw")]
pub mod context;
#[cfg(feature = "draw")]
pub mod device;
pub mod egl;
#[cfg(feature = "draw")]
mod es1;
#[allow(non_upper_case_globals)] // The names are those of OpenGL.
pub mod gl;
#[cfg(feature = "draw")]
pub mod glsl;
#[cfg(feature = "draw")]
pub mod gpu;
pub mod limits;
pub mod names;
mod pixels;
/// Pictures in blocks, for other interfaces of graphics cards.
#[cfg(feature = "draw")]
pub mod blocks {
    pub use crate::pixels::format::Compressed;
    pub use crate::pixels::unpack::unpack;
}
pub mod remote;
#[cfg(feature = "draw")]
pub mod show;
#[cfg(feature = "draw")]
pub mod soft;

#[cfg(feature = "draw")]
pub use pixels::format;
