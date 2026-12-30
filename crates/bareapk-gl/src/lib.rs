//! EGL and OpenGL ES for Android apps in BareAPK, on top of wgpu.

#[allow(non_upper_case_globals)] // The names are those of OpenGL.
mod gl;
pub mod glsl;
pub mod limits;
mod pixels;
