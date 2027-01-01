//! All functions of OpenGL ES by their names, for callers that have only addresses and numbers.

mod args;
#[cfg(feature = "draw")]
mod es1;
#[cfg(feature = "draw")]
mod es2;
#[cfg(feature = "draw")]
mod es3;
#[cfg(feature = "draw")]
mod es31;
#[cfg(feature = "draw")]
mod extensions;
#[cfg(feature = "draw")]
mod function;

pub use args::{Args, Gl, Lent, Memory, Stop};

pub use crate::pixels::outside::Store;
#[cfg(feature = "draw")]
pub use function::{Function, find, functions};
#[cfg(feature = "draw")]
use function::{Run, function};

/// Endings of functions that did the same in extensions before they were a part of the language.
pub(crate) const ENDINGS: [&str; 6] = ["OES", "EXT", "KHR", "ANGLE", "NV", "ANDROID"];
