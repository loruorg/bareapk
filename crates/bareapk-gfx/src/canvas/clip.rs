//! The clip of a canvas: a rectangle of pixels and shapes inside of it.

use std::sync::Arc;

use crate::geom::{IRect, Matrix, RRect, Rect};
use crate::path::Path;
use crate::raster::scene::{Clip, ClipPart, Scene};
use crate::raster::shape::Shape;

/// What may be painted.
#[derive(Clone, Debug)]
pub(crate) struct ClipState {
    pub bounds: IRect,
    pub parts: Vec<ClipPart>,
    /// The number of this clip in the scene, once a step used it.
    pub id: Option<u32>,
}

/// More shapes than this are joined, because each one costs time for every band.
const MAX_PARTS: usize = 64;

impl ClipState {
    pub fn new(bounds: IRect) -> ClipState {
        ClipState { bounds, parts: Vec::new(), id: Some(0) }
    }

    fn limit(&mut self, r: IRect) {
        self.bounds = self.bounds.intersect(&r);
        if self.bounds.is_empty() {
            self.bounds = IRect::EMPTY;
            self.parts.clear();
        }
        if !self.parts.is_empty() {
            self.id = None;
        }
    }

    fn part(&mut self, part: ClipPart) {
        if self.parts.len() < MAX_PARTS {
            self.parts.push(part);
        }
        self.id = None;
    }

    /// Keeps what lies in the rectangle, or what lies outside.
    pub fn rect(&mut self, r: &Rect, m: &Matrix, difference: bool, aa: bool) {
        if m.rect_stays_rect() || m.is_scale_translate() {
            let d = m.map_rect(r);
            if !aa || d.is_integral() {
                let i = if r.is_empty() { IRect::EMPTY } else { d.round() };
                if !difference {
                    return self.limit(i);
                }
                return self.exclude(i);
            }
        }
        self.path(&Path::from_rect(*r), m, difference, aa);
    }

    /// Takes a rectangle of pixels away. When a rectangle is left, no shape is necessary.
    fn exclude(&mut self, i: IRect) {
        let b = self.bounds;
        let c = i.intersect(&b);
        if c.is_empty() {
            return;
        }
        if c == b {
            return self.limit(IRect::EMPTY);
        }
        if c.left == b.left && c.right == b.right {
            if c.top == b.top {
                return self.limit(IRect { top: c.bottom, ..b });
            }
            if c.bottom == b.bottom {
                return self.limit(IRect { bottom: c.top, ..b });
            }
        }
        if c.top == b.top && c.bottom == b.bottom {
            if c.left == b.left {
                return self.limit(IRect { left: c.right, ..b });
            }
            if c.right == b.right {
                return self.limit(IRect { right: c.left, ..b });
            }
        }
        self.path(&Path::from_rect(c.to_rect()), &Matrix::IDENTITY, true, false);
    }

    pub fn rrect(&mut self, r: &RRect, m: &Matrix, difference: bool, aa: bool) {
        if r.is_rect() {
            return self.rect(&r.rect, m, difference, aa);
        }
        let before = self.parts.len();
        self.path(&Path::from_rrect(r), m, difference, aa);
        if !difference
            && self.parts.len() == before + 1
            && m.rect_stays_rect()
            && let Some(part) = self.parts.last_mut()
        {
            part.inside = inner(&m.map_rect(&r.inner_rect()));
        }
    }

    pub fn path(&mut self, p: &Path, m: &Matrix, difference: bool, aa: bool) {
        if !difference
            && m.rect_stays_rect()
            && let Some(r) = p.as_rect()
            && (!aa || m.map_rect(&r).is_integral())
        {
            return self.rect(&r, m, false, aa);
        }
        let inverse = p.fill.is_inverse();
        let shape = Shape::new(p, m, self.bounds, aa);
        if shape.is_empty() {
            if !difference {
                self.limit(IRect::EMPTY);
            }
            return;
        }
        if !difference && !inverse {
            self.limit(shape.bounds);
        }
        self.part(ClipPart { shape: Arc::new(shape), difference, inside: IRect::EMPTY });
    }

    /// The number of the clip for a step that paints in `r`. Zero when no shape matters there.
    pub fn number(&mut self, scene: &mut Scene, r: &IRect) -> u32 {
        if self.parts.iter().all(|p| p.inside.contains(r)) {
            return 0;
        }
        if let Some(id) = self.id {
            return id;
        }
        scene.clips.push(Clip { parts: self.parts.clone(), bounds: self.bounds });
        let id = scene.clips.len() as u32 - 1;
        self.id = Some(id);
        id
    }
}

/// The whole pixels inside of a rectangle.
fn inner(r: &Rect) -> IRect {
    let i = Rect::new(r.left.ceil(), r.top.ceil(), r.right.floor(), r.bottom.floor());
    if i.is_empty() { IRect::EMPTY } else { i.round() }
}
