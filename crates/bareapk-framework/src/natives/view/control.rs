//! Layers that machine code fills with buffers, and not with a surface: `ASurfaceControl`.
//!
//! A transaction says what the buffer is, which part of it counts, and where that part goes. The calls come in any order, so a
//! [`Board`] notes them, and makes its layer new after the last one.

use std::sync::{Arc, Weak};

use bareapk_gl::device::Rect;
use parking_lot::Mutex;

use super::surface::{Control, Layer, Target};
use super::transaction::{Settle, Transaction};
use crate::gl::Gl;
use crate::natives::graphics::hardware_buffer::{BufferPeer, pixels_of};
use crate::screen::{Content, Picture};
use crate::sheet;

/// What a picture is turned by: bits for left and right, for up and down, and for a quarter to the right after these.
pub(crate) const MIRRORED: i32 = 1;
pub(crate) const UPSIDE_DOWN: i32 = 2;
const QUARTER: i32 = 4;

/// Left, top, right and bottom.
pub(crate) type Edges = [i32; 4];

/// What the transactions have said. None is what the layer has from somebody else.
#[derive(Default)]
pub(crate) struct Wishes {
    pub buffer: Option<Arc<BufferPeer>>,
    /// Red, green, blue and alpha, when there is no buffer.
    pub color: Option<[f32; 4]>,
    /// The part of the buffer that is seen.
    pub crop: Option<Edges>,
    pub position: Option<(f32, f32)>,
    pub scale: Option<(f32, f32)>,
    pub turned: i32,
    /// Alpha of the buffer has no meaning.
    pub is_opaque: bool,
}

/// A layer that gets buffers.
pub(crate) struct Board {
    pub target: Target,
    gl: Arc<Gl>,
    wishes: Mutex<Wishes>,
}

fn size_of(edges: Edges) -> (i32, i32) {
    (edges[2].saturating_sub(edges[0]), edges[3].saturating_sub(edges[1]))
}

/// The part of a picture, turned. All rows are without gaps.
fn cut(from: &Picture, part: Edges, turned: i32, is_opaque: bool) -> Picture {
    let (wide, high) = size_of(part);
    let (width, height) = if turned & QUARTER != 0 { (high, wide) } else { (wide, high) };
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        for x in 0..width {
            // The quarter comes last, so it goes back first.
            let (x, y) = if turned & QUARTER != 0 { (y, high - 1 - x) } else { (x, y) };
            let x = if turned & MIRRORED != 0 { wide - 1 - x } else { x };
            let y = if turned & UPSIDE_DOWN != 0 { high - 1 - y } else { y };
            let at = (y + part[1]) as usize * from.width as usize + (x + part[0]) as usize;
            pixels.extend_from_slice(&from.pixels[4 * at..4 * at + 4]);
        }
    }
    if is_opaque {
        pixels.iter_mut().skip(3).step_by(4).for_each(|a| *a = u8::MAX);
    }
    Picture { width: width as u32, height: height as u32, pixels }
}

impl Board {
    pub fn new(gl: Arc<Gl>, target: Target) -> Self {
        Self { target, gl, wishes: Mutex::default() }
    }

    /// A new layer in another one. It has no size before its first buffer.
    pub fn inside(&self, parent: &Target) -> Self {
        Self::new(self.gl.clone(), parent.child())
    }

    pub fn first(gl: Arc<Gl>, parent: &Target) -> Self {
        Self::new(gl, parent.child())
    }

    /// The part of the buffer that is there.
    fn part(wishes: &Wishes, buffer: &BufferPeer) -> Option<Edges> {
        let (width, height) = (buffer.width, buffer.height);
        let [left, top, right, bottom] = wishes.crop.unwrap_or([0, 0, width, height]);
        let part = [left.max(0), top.max(0), right.min(width), bottom.min(height)];
        let (wide, high) = size_of(part);
        (wide > 0 && high > 0).then_some(part)
    }

    fn content(&self, wishes: &Wishes) -> Option<(Content, (i32, i32))> {
        let Some(buffer) = &wishes.buffer else {
            let [red, green, blue, alpha] = wishes.color?;
            let one = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
            let pixels = vec![one(red * alpha), one(green * alpha), one(blue * alpha), one(alpha)];
            let picture = Picture { width: 1, height: 1, pixels };
            return Some((Content::Memory(sheet::finished(picture)), (1, 1)));
        };
        let part = Self::part(wishes, buffer)?;
        let (width, height) = size_of(part);
        // A copy on the card, so the app can draw into the buffer again at once.
        if wishes.turned & QUARTER == 0
            && let Some(drawn) = buffer.drawn.lock().clone()
        {
            let flip = (wishes.turned & MIRRORED != 0, wishes.turned & UPSIDE_DOWN != 0);
            let area = Rect::new(part[0], part[1], width, height);
            let frame = self.gl.egl.frame_of(&drawn, area, flip, wishes.is_opaque).ok()?;
            return Some((Content::of_frame(frame), (width, height)));
        }
        let picture = cut(&pixels_of(buffer)?, part, wishes.turned, wishes.is_opaque);
        let size = (picture.width as i32, picture.height as i32);
        Some((Content::Memory(sheet::finished(picture)), size))
    }
}

impl Settle for Board {
    fn settle(&self) -> bool {
        let wishes = self.wishes.lock();
        let layer = &self.target.layer;
        match self.content(&wishes) {
            Some((content, size)) => {
                (layer.state.lock().width, layer.state.lock().height) = size;
                self.target.count();
                layer.keep(content);
            }
            None => layer.clear(),
        }
        let mut state = layer.state.lock();
        let first = wishes.crop.map_or((0, 0), |part| (part[0].max(0), part[1].max(0)));
        // A color fills the part, because it has no pixels of its own.
        let fills = wishes.buffer.is_none().then(|| wishes.crop.map(size_of)).flatten().unwrap_or((1, 1));
        let scale = wishes.scale.unwrap_or((1.0, 1.0));
        if wishes.position.is_some() || wishes.crop.is_some() {
            let (x, y) = wishes.position.unwrap_or_default();
            (state.x, state.y) = (x + first.0 as f32 * scale.0, y + first.1 as f32 * scale.1);
        }
        if wishes.scale.is_some() || fills != (1, 1) {
            state.scale = (scale.0 * fills.0 as f32, scale.1 * fills.1 as f32);
        }
        true
    }

    fn number(&self) -> usize {
        std::ptr::from_ref(self).addr()
    }
}

impl Transaction {
    /// Notes a wish for a layer.
    pub fn wish(&self, board: &Arc<Board>, change: impl FnOnce(&mut Wishes) + Send + Sync + 'static) {
        let own = board.clone();
        self.push(move || {
            change(&mut own.wishes.lock());
            true
        });
        self.settle_later(board.clone());
    }

    pub fn show(&self, board: &Board, visible: bool) {
        self.change(&Control(board.target.layer.clone()), move |s| s.visible = visible);
    }

    pub fn fade(&self, board: &Board, alpha: f32) {
        self.change(&Control(board.target.layer.clone()), move |s| s.alpha = alpha);
    }

    pub fn raise(&self, board: &Board, z: i32) {
        self.order(&Control(board.target.layer.clone()), None::<Weak<Layer>>, z);
    }

    /// Without a new parent, nobody sees the layer.
    pub fn give_to(&self, board: &Board, parent: Option<&Board>) {
        let (layer, parent) = (board.target.layer.clone(), parent.map(|p| p.target.layer.clone()));
        self.push(move || layer.set_parent(parent));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_is_turned() {
        // Numbers of the pixels: 0 to 2 in the first row, 3 to 5 in the second one.
        let from = Picture { width: 3, height: 2, pixels: (0..6).flat_map(|n| [n, 0, 0, 9]).collect() };
        let look = |part: Edges, turned: i32| {
            let made = cut(&from, part, turned, turned == 0);
            let alpha = if turned == 0 { 255 } else { 9 };
            assert!(made.pixels.iter().skip(3).step_by(4).all(|a| *a == alpha));
            (made.width, made.pixels.iter().step_by(4).copied().collect::<Vec<_>>())
        };
        assert_eq!(look([1, 0, 3, 2], 0), (2, vec![1, 2, 4, 5]));
        assert_eq!(look([1, 0, 3, 2], MIRRORED), (2, vec![2, 1, 5, 4]));
        assert_eq!(look([1, 0, 3, 2], UPSIDE_DOWN), (2, vec![4, 5, 1, 2]));
        // To the right: the lowest row becomes the first column.
        assert_eq!(look([0, 0, 3, 2], QUARTER), (2, vec![3, 0, 4, 1, 5, 2]));
        assert_eq!(look([0, 0, 3, 2], QUARTER | MIRRORED | UPSIDE_DOWN), (2, vec![2, 5, 1, 4, 0, 3]));
    }
}
