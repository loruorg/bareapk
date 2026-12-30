//! Sound and moving pictures for BareAPK, in pure Rust.
//!
//! [`container`] reads files, and [`codec`] decodes the sound and pictures in them. [`coder`]
//! decodes beside its owner.
//! [`player`] plays a whole file, and [`mixer`] many sounds at once on the loudspeaker of the computer. [`ear`] gives what
//! its microphone hears.

#![forbid(unsafe_code)]

pub mod codec;
pub mod coder;
pub mod container;
pub mod device;
pub mod ear;
pub mod mixer;
pub mod pcm;
pub mod player;
