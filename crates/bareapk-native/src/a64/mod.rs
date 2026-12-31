//! Guest processors for arm64 programs.

#[cfg(target_arch = "aarch64")]
mod arm;
#[cfg(all(test, any(target_arch = "x86_64", target_arch = "aarch64")))]
mod broken;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
pub mod cache;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
pub mod code;
pub use crate::cpu;
pub mod decode;
mod decode_vector;
pub mod engine;
#[cfg(target_arch = "x86_64")]
mod files;
pub mod inst;
pub mod interp;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod notes;
pub mod ops;
pub mod region;
pub mod uses;
#[cfg(target_arch = "x86_64")]
mod x64;
