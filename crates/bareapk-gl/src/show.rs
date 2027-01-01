//! Pictures of an app on the way to a window: several of them on top of each other, some of them on the graphics card.

use std::sync::Arc;

use crate::egl::Frame;
pub use crate::gpu::{Composer, Gpu, Presenter};

/// A picture in memory. Its colors are multiplied by their transparency, and its first row is the highest one.
pub trait Pixels: Send + Sync {
    fn size(&self) -> (u32, u32);
    /// Changes with the pixels.
    fn version(&self) -> u64;
    /// Shows red, green, blue and alpha of each pixel, without gaps.
    fn see(&self, f: &mut dyn FnMut(&[u8]));
}

/// Where a picture is.
#[derive(Clone)]
pub enum Source {
    /// Drawn by OpenGL.
    Card(Frame),
    Memory(Arc<dyn Pixels>),
}

/// A picture with its place on the screen of the app.
#[derive(Clone)]
pub struct Piece {
    pub source: Source,
    pub x: i32,
    pub y: i32,
    /// The size on the screen, which can differ from that of the picture.
    pub size: (u32, u32),
    pub alpha: f32,
    /// How much darker everything behind it gets, from 0 to 1.
    pub dim: f32,
}

impl Piece {
    /// Whether it is all that a screen shows, without anything that shines through it.
    pub(crate) fn fills(&self, scene: &Scene) -> bool {
        let is_opaque = match &self.source {
            Source::Card(frame) => frame.opaque,
            // Nobody has looked at each pixel. What is transparent would be black.
            Source::Memory(_) => false,
        };
        let is_all = (self.x, self.y, self.size) == (0, 0, (scene.width, scene.height));
        is_opaque && is_all && self.alpha >= 1.0 && self.dim <= 0.0
    }
}

/// All that the screen shows, the lowest first. What nobody covers is black.
#[derive(Clone, Default)]
pub struct Scene {
    pub width: u32,
    pub height: u32,
    pub pieces: Vec<Piece>,
}

impl Scene {
    /// The graphics card that has drawn a part of the scene.
    pub fn card(&self) -> Option<Arc<Gpu>> {
        self.pieces.iter().find_map(|p| match &p.source {
            Source::Card(frame) => crate::gpu::card_of(&frame.picture),
            Source::Memory(_) => None,
        })
    }
}

/// A place in a window, in its pixels from the upper left.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Place {
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
}
