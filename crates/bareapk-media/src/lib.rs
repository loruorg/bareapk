//! Sound and moving pictures for BareAPK, in pure Rust.
//!
//! [`mixer`] plays many sounds at once on the loudspeaker of the computer.

#![forbid(unsafe_code)]

pub mod device;
pub mod mixer;
pub mod pcm;
