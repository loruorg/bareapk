//! A picture as a list of simple steps in device space, ready to be drawn in bands on several threads.

use std::sync::Arc;

use super::brush::Brush;
use super::format::PixelFormat;
use super::mesh::Mesh;
use super::shape::Shape;
use crate::color::ColorSpace;
use crate::geom::{IRect, Rect};

/// Coverage of a rectangle of pixels.
#[derive(Debug)]
pub(crate) struct Mask {
    pub width: i32,
    pub height: i32,
    pub data: Vec<u8>,
}

impl Mask {
    pub fn new(width: i32, height: i32) -> Mask {
        let (width, height) = (width.max(0), height.max(0));
        Mask { width, height, data: vec![0; width as usize * height as usize] }
    }

    pub fn row(&self, y: i32) -> &[u8] {
        let w = self.width as usize;
        &self.data[y as usize * w..][..w]
    }
}

/// The mask of a letter and where its top left corner lies.
#[derive(Clone, Debug)]
pub(crate) struct PlacedMask {
    pub mask: Arc<Mask>,
    pub x: i32,
    pub y: i32,
}

/// Which pixels a step paints.
#[derive(Debug)]
pub(crate) enum Geom {
    /// All pixels of the bounds.
    All,
    /// A rectangle with edges between pixels.
    Rect(Rect),
    Shape(Arc<Shape>),
    /// Letters. Where two meet, both are painted.
    Masks(Vec<PlacedMask>),
    /// A mask whose middle column and row are repeated to fill a rectangle. Nothing is painted in the hole.
    Stretched {
        mask: Arc<Mask>,
        to: IRect,
        hole: IRect,
    },
    Mesh(Box<Mesh>),
}

/// One step.
#[derive(Debug)]
pub(crate) enum Item {
    Draw {
        bounds: IRect,
        clip: u32,
        geom: Geom,
        brush: Brush,
    },
    /// The steps up to the matching [`Item::Pop`] paint on a transparent layer.
    Push {
        bounds: IRect,
        /// Index of the matching pop.
        end: u32,
    },
    /// Paints the layer on what is below. The source of the brush is not used.
    Pop {
        bounds: IRect,
        clip: u32,
        brush: Brush,
    },
    /// Takes the pixels away until the matching [`Item::Back`].
    Aside(IRect),
    /// Paints the pixels that were taken away below the new ones.
    Back,
}

/// A shape that limits what is painted.
#[derive(Clone, Debug)]
pub(crate) struct ClipPart {
    pub shape: Arc<Shape>,
    pub difference: bool,
    /// Pixels that surely are not affected.
    pub inside: IRect,
}

/// The common part of all shapes.
#[derive(Clone, Debug, Default)]
pub(crate) struct Clip {
    pub parts: Vec<ClipPart>,
    /// Nothing outside is painted. Every step that uses the clip lies inside.
    pub bounds: IRect,
}

/// Steps with the clips that they use. Clip zero limits nothing.
#[derive(Debug)]
pub(crate) struct Scene {
    pub items: Vec<Item>,
    pub clips: Vec<Clip>,
    pub bounds: IRect,
    pub format: PixelFormat,
    pub space: ColorSpace,
}

impl Scene {
    pub fn new(bounds: IRect, format: PixelFormat, space: ColorSpace) -> Scene {
        Scene { items: Vec::new(), clips: vec![Clip::default()], bounds, format, space }
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.clips.truncate(1);
    }

    /// Layers have more room than some targets.
    pub fn layer_format(&self) -> PixelFormat {
        match self.format {
            PixelFormat::RgbaF16 | PixelFormat::Rgba1010102 => PixelFormat::RgbaF16,
            _ => PixelFormat::Rgba8888,
        }
    }

    /// The part outside of which no step paints.
    pub fn painted(&self) -> IRect {
        self.items.iter().fold(IRect::EMPTY, |all, item| match item {
            Item::Draw { bounds, .. } | Item::Pop { bounds, .. } => all.union(bounds),
            Item::Push { .. } | Item::Aside(_) | Item::Back => all,
        })
    }

    /// Pixels that all steps together may touch, to decide how many threads are worth it.
    pub fn work(&self) -> u64 {
        self.items
            .iter()
            .map(|i| match i {
                Item::Draw { bounds, .. } | Item::Pop { bounds, .. } => {
                    bounds.width().max(0) as u64 * bounds.height().max(0) as u64
                }
                Item::Push { .. } | Item::Aside(_) | Item::Back => 0,
            })
            .sum()
    }
}
