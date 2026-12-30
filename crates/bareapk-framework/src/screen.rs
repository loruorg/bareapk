//! The screen: puts the pictures of all windows on top of each other and gives the result to the host.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Instant;

use bareapk_control::{Event, FrameView};
use bareapk_gl::egl::Frame;
use bareapk_vm::Vm;
use parking_lot::Mutex;

use crate::bars::Bars;
use crate::natives::view::surface::{Layer, LayerState};
use crate::session::Session;

/// Premultiplied RGBA, rows from the top without gaps.
pub(crate) struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// A picture where it was drawn.
#[derive(Clone)]
pub(crate) enum Content {
    Memory(Arc<Picture>),
    /// A picture that OpenGL has drawn.
    Card(Arc<CardPicture>),
}

/// A picture on the graphics card. It is copied to memory when somebody looks at its pixels, and only once.
pub(crate) struct CardPicture {
    pub frame: Frame,
    copy: OnceLock<Arc<Picture>>,
}

impl Content {
    pub fn of_frame(frame: Frame) -> Self {
        Self::Card(Arc::new(CardPicture { frame, copy: OnceLock::new() }))
    }

    pub fn picture(&self) -> Arc<Picture> {
        let card = match self {
            Self::Memory(picture) => return picture.clone(),
            Self::Card(card) => card,
        };
        let copy = || {
            let (width, height) = (card.frame.width, card.frame.height);
            Arc::new(Picture { width, height, pixels: card.frame.pixels() })
        };
        card.copy.get_or_init(copy).clone()
    }
}

/// A window as the screen shows it.
#[derive(Clone)]
pub(crate) struct Shown {
    pub layer: Arc<Layer>,
    /// How dark everything behind the window gets, from 0 to 1.
    pub dim: f32,
}

#[derive(Default)]
pub(crate) struct Screen {
    /// The lowest first.
    windows: Mutex<Vec<Shown>>,
    /// All layers, to find those that belong to another one.
    layers: Mutex<Vec<Weak<Layer>>>,
    /// The picture that is put together, when there is more than one. Also makes pictures reach the host one by one.
    buffer: Mutex<Vec<u8>>,
    pub bars: Bars,
    frames: AtomicU64,
    last_change: Mutex<Option<Instant>>,
}

/// One picture and its place.
struct Piece {
    picture: Arc<Picture>,
    x: i32,
    y: i32,
    alpha: f32,
    dim: f32,
}

impl Piece {
    fn covers(&self, width: u32, height: u32) -> bool {
        (self.x, self.y) == (0, 0) && (self.picture.width, self.picture.height) == (width, height)
    }
}

pub(crate) fn of(vm: &Vm) -> Arc<Screen> {
    vm.extension::<Screen>()
}

impl Screen {
    pub fn add_layer(&self, layer: &Arc<Layer>) {
        let mut layers = self.layers.lock();
        layers.retain(|l| l.strong_count() > 0);
        layers.push(Arc::downgrade(layer));
    }

    pub fn set_windows(&self, session: &Session, windows: Vec<Shown>) {
        *self.windows.lock() = windows;
        self.show(session);
    }

    /// How many pictures the host got.
    pub fn frames(&self) -> u64 {
        self.frames.load(Ordering::Relaxed)
    }

    /// When the host got the last picture.
    pub fn last_change(&self) -> Option<Instant> {
        *self.last_change.lock()
    }

    /// Gives the host the present picture. Nothing happens before the app has drawn.
    pub fn show(&self, session: &Session) {
        let (width, height) = size(session);
        if !session.host.takes_pictures() {
            // Nobody sees them, so none is put together. Those who wait for the app still learn that it has drawn.
            if self.has_picture() {
                self.count(session);
            }
            return;
        }
        let pieces = self.pieces(session);
        let mut buffer = self.buffer.lock();
        let pixels = match &pieces[..] {
            [] => return,
            [one] if one.covers(width, height) && one.alpha >= 1.0 => &one.picture.pixels,
            all => {
                blend_all(&mut buffer, width, height, all);
                &*buffer
            }
        };
        self.count(session);
        session.host.present(FrameView { width, height, stride: width as usize * 4, pixels });
    }

    fn count(&self, session: &Session) {
        let before = self.frames.fetch_add(1, Ordering::Relaxed);
        *self.last_change.lock() = Some(Instant::now());
        if before == 0 {
            let after_ms = session.start.elapsed().as_millis() as u64;
            session.host.event(Event::FirstFrame { after_ms });
        }
    }

    /// Whether a window has something to show.
    fn has_picture(&self) -> bool {
        let layers: Vec<_> = self.layers.lock().iter().filter_map(Weak::upgrade).collect();
        self.windows.lock().iter().any(|w| shows(&layers, &w.layer))
    }

    /// The present picture, or None before the app has drawn.
    pub fn picture(&self, session: &Session) -> Option<Picture> {
        let (width, height) = size(session);
        let pieces = self.pieces(session);
        if pieces.is_empty() {
            return None;
        }
        let mut pixels = Vec::new();
        blend_all(&mut pixels, width, height, &pieces);
        Some(Picture { width, height, pixels })
    }

    fn pieces(&self, session: &Session) -> Vec<Piece> {
        let windows = self.windows.lock().clone();
        let layers: Vec<_> = self.layers.lock().iter().filter_map(Weak::upgrade).collect();
        let mut out = Vec::new();
        for window in &windows {
            let before = out.len();
            collect(&layers, &window.layer, (0.0, 0.0), 1.0, &mut out);
            if let Some(first) = out.get_mut(before) {
                first.dim = window.dim;
            }
        }
        // Bars alone are no picture of the app.
        if !out.is_empty() {
            let bars = self.bars.pictures(session).into_iter();
            out.extend(bars.map(|b| Piece { picture: b.picture, x: b.x, y: b.y, alpha: 1.0, dim: 0.0 }));
        }
        out
    }
}

fn size(session: &Session) -> (u32, u32) {
    let (width, height) = session.device.state().size();
    (width.max(0) as u32, height.max(0) as u32)
}

/// Whether a layer, or one that belongs to it, has a picture that can be seen.
fn shows(all: &[Arc<Layer>], layer: &Arc<Layer>) -> bool {
    layer.state.lock().visible
        && (layer.content().is_some() || all.iter().any(|l| l.is_child_of(layer) && shows(all, l)))
}

/// A layer and those that belong to it, the lowest first.
fn collect(all: &[Arc<Layer>], layer: &Arc<Layer>, origin: (f32, f32), alpha: f32, out: &mut Vec<Piece>) {
    let LayerState { x, y, alpha: own, visible, .. } = *layer.state.lock();
    if !visible {
        return;
    }
    let (x, y, alpha) = (origin.0 + x, origin.1 + y, alpha * own);
    let mut children: Vec<_> = all.iter().filter(|l| l.is_child_of(layer)).collect();
    children.sort_by_key(|l| l.state.lock().z);
    let below = children.partition_point(|l| l.state.lock().z < 0);
    for child in &children[..below] {
        collect(all, child, (x, y), alpha, out);
    }
    if let Some(picture) = layer.picture() {
        out.push(Piece { picture, x: x.round() as i32, y: y.round() as i32, alpha, dim: 0.0 });
    }
    for child in &children[below..] {
        collect(all, child, (x, y), alpha, out);
    }
}

fn blend_all(to: &mut Vec<u8>, width: u32, height: u32, pieces: &[Piece]) {
    to.clear();
    // Black, as a screen without a picture.
    to.resize(width as usize * height as usize * 4, 0);
    to.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 255);
    for piece in pieces {
        if piece.dim > 0.0 {
            let keep = ((1.0 - piece.dim.min(1.0)) * 256.0) as u32;
            to.as_chunks_mut::<4>()
                .0
                .iter_mut()
                .for_each(|p| p[..3].iter_mut().for_each(|c| *c = scale(*c, keep)));
        }
        blend(to, width as i32, height as i32, piece);
    }
}

/// `value * by / 256`.
fn scale(value: u8, by: u32) -> u8 {
    ((u32::from(value) * by) >> 8) as u8
}

fn blend(to: &mut [u8], width: i32, height: i32, piece: &Piece) {
    let from = &piece.picture;
    let (left, top) = (piece.x.max(0), piece.y.max(0));
    let right = width.min(piece.x.saturating_add(from.width as i32));
    let bottom = height.min(piece.y.saturating_add(from.height as i32));
    if right <= left || bottom <= top {
        return;
    }
    let alpha = (piece.alpha.clamp(0.0, 1.0) * 256.0).round() as u32;
    let len = (right - left) as usize * 4;
    for y in top..bottom {
        let source = ((y - piece.y) as usize * from.width as usize + (left - piece.x) as usize) * 4;
        let target = (y as usize * width as usize + left as usize) * 4;
        let (Some(source), Some(target)) =
            (from.pixels.get(source..source + len), to.get_mut(target..target + len))
        else {
            return;
        };
        for (s, t) in source.as_chunks::<4>().0.iter().zip(target.as_chunks_mut::<4>().0) {
            // 255 stands for all of it, so it counts as 256.
            let own = scale(s[3], alpha);
            let rest = 256 - u32::from(own) - u32::from(own >> 7);
            for (s, t) in s.iter().zip(t) {
                *t = scale(*s, alpha).saturating_add(scale(*t, rest));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn piece(width: u32, color: [u8; 4], at: (i32, i32), alpha: f32, dim: f32) -> Piece {
        let pixels = color.repeat((width * width) as usize);
        let picture = Arc::new(Picture { width, height: width, pixels });
        Piece { picture, x: at.0, y: at.1, alpha, dim }
    }

    #[test]
    fn puts_pictures_on_top_of_each_other() {
        let mut to = Vec::new();
        let white = piece(4, [255; 4], (0, 0), 1.0, 0.0);
        let red = piece(2, [255, 0, 0, 255], (3, -1), 1.0, 0.5);
        let half = piece(1, [0, 0, 128, 128], (0, 3), 1.0, 0.0);
        blend_all(&mut to, 4, 4, &[white, red, half]);
        let at = |x: usize, y: usize| <[u8; 4]>::try_from(&to[(y * 4 + x) * 4..][..4]).unwrap();
        assert_eq!(at(0, 0), [127, 127, 127, 255]);
        assert_eq!(at(3, 0), [255, 0, 0, 255]);
        assert_eq!(at(3, 1), [127, 127, 127, 255]);
        let mixed = at(0, 3);
        assert!(mixed[0].abs_diff(63) < 3 && mixed[2].abs_diff(191) < 3 && mixed[3] > 252, "{mixed:?}");
    }

    #[test]
    fn a_picture_outside_changes_nothing() {
        let mut to = Vec::new();
        blend_all(&mut to, 2, 2, &[piece(2, [9; 4], (5, 5), 1.0, 0.0), piece(2, [9; 4], (-7, 0), 1.0, 0.0)]);
        assert_eq!(to, [0, 0, 0, 255].repeat(4));
    }
}
