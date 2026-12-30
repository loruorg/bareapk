//! Nodes with a picture of their own: hardware layers, effects and stretched content.

use std::sync::{Arc, Weak};

use parking_lot::Mutex;

use super::super::op::DisplayList;
use super::super::{LayerPaint, Paint, Painter};
use super::{Node, Properties, draw_list};
use crate::bitmap::{Bitmap, ImageInfo};
use crate::color::Color;
use crate::filter::ImageFilter;
use crate::filter::image::Placed;
use crate::geom::{IRect, Matrix, Rect};
use crate::path::Path;
use crate::raster::BlendMode;
use crate::shader::{Filter, Shader, TileMode};

/// The content of a node, which stays while nothing in it changes.
#[derive(Debug)]
pub(super) struct Picture {
    bitmap: Bitmap,
    /// The part that is out of date, in the space of the node.
    dirty: Rect,
    filtered: Arc<Mutex<Filtered>>,
}

/// What the effect of a node has made of its picture. It is kept when a second frame needs it for the same content, for example
/// because something moves on top of the node.
#[derive(Debug, Default)]
struct Filtered {
    /// The effect and the generation of the pixels.
    of: Option<(Arc<ImageFilter>, u32)>,
    /// All pixels that frames have asked for.
    seen: IRect,
    /// The pixels that the result was made for.
    area: IRect,
    result: Option<Placed>,
}

/// The kept results of all nodes.
static KEPT: Mutex<Vec<Weak<Mutex<Filtered>>>> = Mutex::new(Vec::new());

/// Frees the results of all effects. The next frame makes those that it needs.
pub(crate) fn forget_results() {
    let kept = std::mem::take(&mut *KEPT.lock());
    for filtered in kept.iter().filter_map(Weak::upgrade) {
        let mut filtered = filtered.lock();
        (filtered.of, filtered.result) = (None, None);
    }
}

fn keep(filtered: &Arc<Mutex<Filtered>>) {
    let mut kept = KEPT.lock();
    kept.retain(|k| k.strong_count() > 0);
    if !kept.iter().any(|k| std::ptr::eq(k.as_ptr(), Arc::as_ptr(filtered))) {
        kept.push(Arc::downgrade(filtered));
    }
}

impl Filtered {
    /// The result for the wanted pixels. None in the first frame after a change, because the next one can have another change,
    /// and then a result that is drawn directly costs less than one that is kept.
    fn get(
        &mut self,
        effect: &Arc<ImageFilter>,
        generation: u32,
        wanted: IRect,
        make: impl FnOnce(IRect) -> Option<Placed>,
    ) -> Option<Placed> {
        self.seen = self.seen.union(&wanted);
        let is_same = self.of.as_ref().is_some_and(|(e, g)| Arc::ptr_eq(e, effect) && *g == generation);
        if !is_same {
            // Its memory can serve for the next one.
            self.result = None;
            self.of = Some((effect.clone(), generation));
            return None;
        }
        if self.result.is_none() || self.area.union(&wanted) != self.area {
            self.result = None;
            self.area = self.seen;
            self.result = make(self.area);
        }
        self.result.clone()
    }
}

impl Picture {
    /// Notes that a part of the content has changed.
    pub fn damage(&mut self, part: &Rect) {
        self.dirty = self.dirty.union(part);
    }
}

impl Node {
    /// Draws the node as a picture that is kept while the content stays the same.
    pub(super) fn draw_picture(&self, c: &mut Painter, p: &Properties, list: &Arc<DisplayList>) {
        let (w, h) = (p.width().max(0) as u32, p.height().max(0) as u32);
        if w == 0 || h == 0 {
            return;
        }
        let paint =
            LayerPaint { alpha: p.alpha * p.layer_paint.alpha, image_filter: None, ..p.layer_paint.clone() };
        let Some((bitmap, filtered)) = self.picture(c, w, h, list, p.outline.path().as_deref()) else {
            // Too large for a picture.
            c.save_layer(Some(&p.bounds()), &paint);
            draw_list(c, list, p.outline.path().as_deref());
            c.restore();
            return;
        };
        let mut drawn = Paint {
            anti_alias: !c.matrix().rect_stays_rect(),
            color: Color::BLACK.with_alpha(paint.alpha),
            blender: paint.blender.clone(),
            color_filter: paint.color_filter.clone(),
            ..Paint::default()
        };
        let bounds = p.bounds();
        if let Some(effect) = &p.effect {
            let wanted = c.local_clip().round_out();
            let kept = filtered.lock().get(effect, bitmap.generation(), wanted, |area| {
                keep(&filtered);
                c.filtered(&bitmap, effect, area)
            });
            let [dx, dy] = [2, 5].map(|i| c.matrix().0[i]);
            let is_moved = c.matrix().is_translate() && dx.fract() == 0.0 && dy.fract() == 0.0;
            if is_moved && !p.stretch.is_active() {
                let found = match kept {
                    Some(placed) => Some((placed.shader(TileMode::Decal), placed.bounds())),
                    None => c.filtered_shader(&bitmap, effect, wanted),
                };
                if let Some((shader, changed)) = found {
                    drawn.shader = Some(Arc::new(shader));
                    c.draw_rect(&changed.to_rect(), &drawn);
                }
                return;
            }
            let Some(placed) = kept.or_else(|| c.filtered(&bitmap, effect, wanted)) else { return };
            let r = placed.bounds().to_rect();
            if p.stretch.is_active() {
                let content = placed.shader(TileMode::Decal);
                drawn.shader = p.stretch.shader(bounds.width(), bounds.height(), content).map(Arc::new);
                c.draw_rect(&r, &drawn);
            } else {
                c.draw_bitmap(&placed.bitmap, r.left, r.top, &drawn);
            }
            return;
        }
        if p.stretch.is_active() {
            let content = Shader::Image {
                bitmap,
                tile: (TileMode::Clamp, TileMode::Clamp),
                filter: Filter::Linear,
                local: Matrix::IDENTITY,
            };
            drawn.shader = p.stretch.shader(bounds.width(), bounds.height(), content).map(Arc::new);
            c.draw_rect(&bounds, &drawn);
            return;
        }
        c.draw_bitmap(&bitmap, 0.0, 0.0, &drawn);
    }

    /// The present content, and what the effect has made of it. None when it is too large.
    fn picture(
        &self,
        c: &Painter,
        w: u32,
        h: u32,
        list: &Arc<DisplayList>,
        outline: Option<&Path>,
    ) -> Option<(Bitmap, Arc<Mutex<Filtered>>)> {
        const MOST: u32 = 8192;
        if w > MOST || h > MOST {
            return None;
        }
        let info = ImageInfo { width: w, height: h, ..c.layer_info() };
        let all = info.bounds().to_rect();
        // Drawing the content locks other nodes and also this one, when it is a projection receiver.
        let own = self.state.lock().picture.take().filter(|p| *p.bitmap.info() == info);
        let mut p = match own {
            Some(p) => p,
            None => Picture { bitmap: Bitmap::new(info)?, dirty: all, filtered: Arc::default() },
        };
        let part = p.dirty.intersect(&all).round_out().intersect(&info.bounds());
        if !part.is_empty() {
            let mut inner = Painter::new(&info, part);
            inner.light = c.light;
            inner.draw_color(Color::TRANSPARENT, BlendMode::Src);
            draw_list(&mut inner, list, outline);
            inner.draw_on(&p.bitmap, part);
        }
        p.dirty = Rect::EMPTY;
        let now = (p.bitmap.clone(), p.filtered.clone());
        self.state.lock().picture = Some(p);
        Some(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_result_is_kept_from_the_second_frame_on() {
        let effects = [2.0, 3.0].map(|sigma| {
            let edge = TileMode::Decal;
            Arc::new(ImageFilter::Blur { sigma_x: sigma, sigma_y: sigma, edge, input: None })
        });
        let made = std::cell::RefCell::new(Vec::new());
        let make = |area: IRect| {
            made.borrow_mut().push(area);
            Placed::new(area, &ImageInfo::rgba(1, 1))
        };
        let mut kept = Filtered::default();
        let [small, large] = [IRect::new(5, 5, 9, 9), IRect::new(0, 0, 50, 20)];
        assert!(kept.get(&effects[0], 1, large, make).is_none(), "nobody knows if a second one comes");
        assert_eq!(kept.get(&effects[0], 1, small, make).unwrap().bounds(), large);
        assert!(kept.get(&effects[0], 1, large, make).is_some());
        assert_eq!(*made.borrow(), [large]);
        // More pixels than before, other pixels, and another effect.
        let other = IRect::new(40, 0, 90, 20);
        assert_eq!(kept.get(&effects[0], 1, other, make).unwrap().bounds(), IRect::new(0, 0, 90, 20));
        assert!(kept.get(&effects[0], 2, small, make).is_none());
        assert!(kept.get(&effects[1], 2, small, make).is_none());
        assert!(kept.get(&effects[1], 2, small, make).is_some());
        assert_eq!(made.borrow().len(), 3);
    }
}
