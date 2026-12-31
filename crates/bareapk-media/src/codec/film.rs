//! Films that the program makes itself: H.264, in the profile that every player reads.

pub use super::video::PictureEncoder;

/// What a film is like.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Film {
    pub width: usize,
    pub height: usize,
    /// Bits in a second.
    pub bits: u32,
    /// Pictures in a second.
    pub rate: f32,
    /// Seconds from one picture that stands for itself to the next. Zero means that all do.
    pub key_every: f32,
}

/// A picture as a packet. `key` says that it stands for itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drawn {
    pub data: Vec<u8>,
    pub key: bool,
}
