//! OpenGL ES for a place where somebody else draws, such as a web page with WebGL 2.
//!
//! Each call becomes some numbers in memory that both sides see. The caller waits only for an answer, and at the end of a
//! frame until the one before is done. A page knows version 3.0 without vertices in the memory of the app, without mapped
//! buffers, and without sharing between contexts. The first two are made here from what it has.

mod arrays;
mod context;
mod egl;
mod functions;
mod mapped;
mod names;
mod stream;
mod table;

pub use context::Context;
pub use egl::{Egl, Frame, Window};
pub use functions::{Function, find};
pub use stream::{HEAD, Page};

pub use crate::pixels::outside::Store;
