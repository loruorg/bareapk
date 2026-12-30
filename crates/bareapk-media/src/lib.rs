//! Sound and moving pictures for BareAPK, in pure Rust.
//!
//! [`container`] reads files, and [`codec`] decodes the sound and pictures in them. [`mixer`] plays many sounds at once on the loudspeaker of the computer.

#![forbid(unsafe_code)]

pub mod codec;
pub mod container;
pub mod device;
pub mod mixer;
pub mod pcm;
