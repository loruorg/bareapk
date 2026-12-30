//! The screen: puts the pictures of all windows on top of each other and gives the result to the host.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use bareapk_control::{Bounds, Event, FrameView};
use bareapk_gfx::geom::IRect;
use bareapk_gl::egl::Frame;
use bareapk_gl::show::{self, Composer, Scene};
use bareapk_vm::Vm;
use parking_lot::{Condvar, Mutex};

use crate::bars::{Bar, Bars};
use crate::natives::view::scale::scale as scale_picture;
use crate::natives::view::surface::Layer;
use crate::quiet::Quiet;
use crate::session::Session;
use crate::sheet::{self, Sheet};
use crate::timeline;

/// Premultiplied RGBA, rows from the top without gaps.
pub(crate) struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// A picture where it was drawn.
#[derive(Clone)]
pub(crate) enum Content {
    Memory(Arc<Sheet>),
    /// A picture that OpenGL has drawn.
    Card(Arc<CardPicture>),
}

/// A picture on the graphics card. It is copied to memory when somebody looks at its pixels, and only once.
pub(crate) struct CardPicture {
    pub frame: Frame,
    copy: OnceLock<Arc<Sheet>>,
}

impl Content {
    pub fn of_frame(frame: Frame) -> Self {
        Self::Card(Arc::new(CardPicture { frame, copy: OnceLock::new() }))
    }

    /// The picture, if it is not on the graphics card.
    pub fn in_memory(self) -> Option<Arc<Sheet>> {
        if let Self::Memory(picture) = self { Some(picture) } else { None }
    }

    /// Packs the pixels that are in memory.
    fn pack(&self) {
        let picture = match self {
            Self::Memory(picture) => Some(picture),
            Self::Card(card) => card.copy.get(),
        };
        picture.into_iter().for_each(|p| p.pack());
    }

    pub fn picture(&self) -> Arc<Sheet> {
        let card = match self {
            Self::Memory(picture) => return picture.clone(),
            Self::Card(card) => card,
        };
        let copy = || {
            let (width, height) = (card.frame.width, card.frame.height);
            sheet::finished(Picture { width, height, pixels: card.frame.pixels() })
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
    /// The picture that is put together, when there is more than one. It is empty otherwise. Also makes pictures reach
    /// the host one by one.
    buffer: Mutex<Vec<u8>>,
    /// Does the same on the graphics card when a picture is there.
    composer: Mutex<Option<Composer>>,
    pub bars: Bars,
    /// Gives memory back when nothing happens on the screen.
    pub quiet: OnceLock<Quiet>,
    frames: AtomicU64,
    last_change: Mutex<Option<Instant>>,
    /// The first change is there.
    drawn: Condvar,
}

/// A picture and its place, before anybody has asked for its pixels.
struct Part {
    content: Content,
    x: i32,
    y: i32,
    /// The size on the screen.
    size: (u32, u32),
    alpha: f32,
    dim: f32,
}

impl Part {
    fn is(&self, picture: &Arc<Sheet>) -> bool {
        matches!(&self.content, Content::Memory(own) if Arc::ptr_eq(own, picture))
    }

    fn piece(&self) -> Piece {
        let mut picture = self.content.picture();
        if (picture.width, picture.height) != self.size {
            picture = sheet::finished(scale_picture(&picture.copy(), self.size.0, self.size.1));
        }
        Piece { picture, x: self.x, y: self.y, alpha: self.alpha, dim: self.dim }
    }
}

/// The parts for a graphics card that puts them together. None when no part is on one.
fn scene(parts: &[Part], (width, height): (u32, u32)) -> Option<Scene> {
    parts.iter().any(|p| matches!(p.content, Content::Card(_))).then_some(())?;
    let piece = |p: &Part| show::Piece {
        source: match &p.content {
            Content::Memory(picture) => show::Source::Memory(picture.clone()),
            Content::Card(card) => show::Source::Card(card.frame.clone()),
        },
        x: p.x,
        y: p.y,
        size: p.size,
        alpha: p.alpha,
        dim: p.dim,
    };
    Some(Scene { width, height, pieces: parts.iter().map(piece).collect() })
}

/// One picture and its place.
struct Piece {
    picture: Arc<Sheet>,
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

    /// Waits for the first picture. False if there is none when the time is over.
    pub fn wait_for_first(&self, limit: Duration) -> bool {
        let mut last = self.last_change.lock();
        self.drawn.wait_while_for(&mut last, |last| last.is_none(), limit);
        last.is_some()
    }

    /// Gives the host the present picture. Nothing happens before the app has drawn.
    pub fn show(&self, session: &Session) {
        self.give(session, None);
    }

    /// Gives the host the present picture after a part of one layer has changed.
    pub fn show_part(&self, session: &Session, new: &Arc<Sheet>, part: IRect) {
        self.give(session, Some((new, part)));
    }

    /// Gives the host the picture that it had already.
    pub fn repeat(&self, session: &Session) {
        self.note_look();
        self.compose(session, None, |_| {});
    }

    fn note_look(&self) {
        if let Some(quiet) = self.quiet.get() {
            quiet.look();
        }
    }

    fn give(&self, session: &Session, change: Option<(&Arc<Sheet>, IRect)>) {
        self.compose(session, change, |session| {
            let before = self.frames.fetch_add(1, Ordering::Relaxed);
            *self.last_change.lock() = Some(Instant::now());
            if before == 0 {
                self.drawn.notify_all();
                session.timeline.end(timeline::Part::Picture);
                let after_ms = session.timeline.elapsed().as_millis() as u64;
                session.host.event(Event::FirstFrame { after_ms });
            }
        });
    }

    /// Puts the pictures together where they have changed, and presents the result.
    fn compose(&self, session: &Session, change: Option<(&Arc<Sheet>, IRect)>, count: impl FnOnce(&Session)) {
        let (width, height) = size(session);
        let all = IRect::new(0, 0, width as i32, height as i32);
        let mut buffer = self.buffer.lock();
        let parts = self.parts(session);
        let part = match change {
            Some((new, part)) => {
                let Some(piece) = parts.iter().find(|p| p.is(new)) else {
                    // A newer picture of the layer is on its way, or nobody sees the layer.
                    return;
                };
                // A picture that is scaled mixes pixels with those around them.
                if (new.width, new.height) == piece.size {
                    part.offset(piece.x, piece.y).intersect(&all)
                } else {
                    all
                }
            }
            None => all,
        };
        if parts.is_empty() {
            return;
        }
        let scene = scene(&parts, (width, height));
        if let Some(scene) = &scene
            && session.host.present_scene(scene)
        {
            // The mixture of before is older than what the host shows now.
            *buffer = Vec::new();
            return count(session);
        }
        if session.host.pass() {
            // The mixture is old now.
            *buffer = Vec::new();
            return count(session);
        }
        if let Some(scene) = &scene
            && let Some(gpu) = scene.card()
        {
            // The card puts everything together, and its memory is read once.
            *buffer = Vec::new();
            count(session);
            let mut composer = self.composer.lock();
            let composer = match &mut *composer {
                Some(known) if known.is_on(&gpu) => known,
                other => other.insert(Composer::new(&gpu)),
            };
            composer.look(scene, &mut |pixels, stride| {
                session.host.present(FrameView::new(width, height, stride, pixels));
            });
            return;
        }
        let pieces: Vec<_> = parts.iter().map(Part::piece).collect();
        let look;
        let (pixels, part) = match &pieces[..] {
            [one] if one.covers(width, height) && one.alpha >= 1.0 => {
                *buffer = Vec::new();
                look = one.picture.look();
                (&*look, part)
            }
            many => {
                // The rest of an old mixture is right only when it has the same size.
                let old = buffer.len() == width as usize * height as usize * 4;
                let part = if old { part } else { all };
                blend_all(&mut buffer, width, height, many, part);
                (&buffer[..], part)
            }
        };
        count(session);
        let damage = Bounds { left: part.left, top: part.top, right: part.right, bottom: part.bottom };
        let stride = width as usize * 4;
        session.host.present(FrameView { damage, ..FrameView::new(width, height, stride, pixels) });
    }

    /// The present picture, or None before the app has drawn.
    pub fn picture(&self, session: &Session) -> Option<Picture> {
        let (width, height) = size(session);
        let pieces: Vec<_> = self.parts(session).iter().map(Part::piece).collect();
        if pieces.is_empty() {
            return None;
        }
        self.note_look();
        let mut pixels = Vec::new();
        let all = IRect::new(0, 0, width as i32, height as i32);
        blend_all(&mut pixels, width, height, &pieces, all);
        Some(Picture { width, height, pixels })
    }

    /// Makes the pictures small until somebody draws again. False when somebody still looks, so another rest is due.
    pub fn rest(&self, session: Option<&Session>) -> bool {
        let alone = {
            // The lock keeps new pictures away from the host meanwhile.
            let mut buffer = self.buffer.lock();
            // The next frame of several windows is put together from all of them.
            *buffer = Vec::new();
            session.is_none_or(|session| session.host.rest())
        };
        *self.composer.lock() = None;
        let layers: Vec<_> = self.layers.lock().iter().filter_map(Weak::upgrade).collect();
        layers.iter().filter_map(|l| l.content()).for_each(|c| c.pack());
        alone
    }

    fn parts(&self, session: &Session) -> Vec<Part> {
        let windows = self.windows.lock().clone();
        let layers: Vec<_> = self.layers.lock().iter().filter_map(Weak::upgrade).collect();
        let mut out = Vec::new();
        for window in &windows {
            let before = out.len();
            collect(&layers, &window.layer, &mut out);
            if let Some(first) = out.get_mut(before) {
                first.dim = window.dim;
            }
        }
        // Bars alone are no picture of the app.
        if !out.is_empty() {
            let bars = self.bars.pictures(session).into_iter();
            out.extend(bars.map(|b: Bar| Part {
                x: b.x,
                y: b.y,
                size: (b.picture.width, b.picture.height),
                alpha: 1.0,
                dim: 0.0,
                content: Content::Memory(b.picture),
            }));
        }
        out
    }
}

fn size(session: &Session) -> (u32, u32) {
    let (width, height) = session.device.state().size();
    (width.max(0) as u32, height.max(0) as u32)
}

/// A layer and those that belong to it, the lowest first.
fn collect(all: &[Arc<Layer>], layer: &Arc<Layer>, out: &mut Vec<Part>) {
    let Some(place) = layer.place() else { return };
    let mut others: Vec<_> = all.iter().filter(|l| l.is_ordered_by(layer)).collect();
    others.sort_by_key(|l| l.state.lock().z);
    let below = others.partition_point(|l| l.state.lock().z < 0);
    for other in &others[..below] {
        collect(all, other, out);
    }
    if let Some(content) = layer.content() {
        let (width, height) = match &content {
            Content::Memory(picture) => (picture.width, picture.height),
            // A picture of OpenGL can have another size than its surface.
            Content::Card(_) => {
                let state = layer.state.lock();
                (state.width.max(1) as u32, state.height.max(1) as u32)
            }
        };
        let scaled = |v: u32, by: f32| ((v as f32 * by).round() as u32).max(1);
        out.push(Part {
            x: place.x.round() as i32,
            y: place.y.round() as i32,
            size: (scaled(width, place.scale.0), scaled(height, place.scale.1)),
            alpha: place.alpha,
            dim: 0.0,
            content,
        });
    }
    for other in &others[below..] {
        collect(all, other, out);
    }
}

/// Mixes the pictures inside of a part of the screen, which has to lie on it.
fn blend_all(to: &mut Vec<u8>, width: u32, height: u32, pieces: &[Piece], part: IRect) {
    let stride = width as usize * 4;
    to.resize(stride * height as usize, 0);
    if part.is_empty() {
        return;
    }
    // Black, as a screen without a picture.
    each_pixel(to, stride, part, |p| *p = [0, 0, 0, 255]);
    for piece in pieces {
        if piece.dim > 0.0 {
            let keep = ((1.0 - piece.dim.min(1.0)) * 256.0) as u32;
            each_pixel(to, stride, part, |p| p[..3].iter_mut().for_each(|c| *c = scale(*c, keep)));
        }
        blend(to, width as i32, piece, part);
    }
}

fn each_pixel(to: &mut [u8], stride: usize, part: IRect, change: impl Fn(&mut [u8; 4])) {
    let columns = part.left as usize * 4..part.right as usize * 4;
    for row in to.chunks_exact_mut(stride).take(part.bottom as usize).skip(part.top as usize) {
        row[columns.clone()].as_chunks_mut::<4>().0.iter_mut().for_each(&change);
    }
}

/// `value * by / 256`.
fn scale(value: u8, by: u32) -> u8 {
    ((u32::from(value) * by) >> 8) as u8
}

fn blend(to: &mut [u8], width: i32, piece: &Piece, part: IRect) {
    let from = &piece.picture;
    let (left, top) = (piece.x.max(part.left), piece.y.max(part.top));
    let right = part.right.min(piece.x.saturating_add(from.width as i32));
    let bottom = part.bottom.min(piece.y.saturating_add(from.height as i32));
    if right <= left || bottom <= top {
        return;
    }
    let pixels = from.look();
    let row = if piece.alpha >= 1.0 { blend_row } else { blend_pixels };
    let alpha = (piece.alpha.clamp(0.0, 1.0) * 256.0).round() as u32;
    let len = (right - left) as usize * 4;
    for y in top..bottom {
        let source = ((y - piece.y) as usize * from.width as usize + (left - piece.x) as usize) * 4;
        let target = (y as usize * width as usize + left as usize) * 4;
        let (Some(source), Some(target)) =
            (pixels.get(source..source + len), to.get_mut(target..target + len))
        else {
            return;
        };
        row(source, target, alpha);
    }
}

/// [`blend_pixels`] with all of the alpha. Most groups of pixels are opaque or, in the hole of a `SurfaceView`, empty.
fn blend_row(source: &[u8], target: &mut [u8], alpha: u32) {
    const GROUP: usize = 64;
    for (s, t) in source.chunks(GROUP).zip(target.chunks_mut(GROUP)) {
        let (every, some) = s.as_chunks::<4>().0.iter().fold((u32::MAX, 0), |(every, some), pixel| {
            let pixel = u32::from_le_bytes(*pixel);
            (every & pixel, some | pixel)
        });
        if every >> 24 == 255 {
            t.copy_from_slice(s);
        } else if some != 0 {
            blend_pixels(s, t, alpha);
        }
    }
}

/// Puts premultiplied pixels on top of others. `alpha` goes to 256.
fn blend_pixels(source: &[u8], target: &mut [u8], alpha: u32) {
    for (s, t) in source.as_chunks::<4>().0.iter().zip(target.as_chunks_mut::<4>().0) {
        // 255 stands for all of it, so it counts as 256.
        let own = scale(s[3], alpha);
        let rest = 256 - u32::from(own) - u32::from(own >> 7);
        for (s, t) in s.iter().zip(t) {
            *t = scale(*s, alpha).saturating_add(scale(*t, rest));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn piece(width: u32, color: [u8; 4], at: (i32, i32), alpha: f32, dim: f32) -> Piece {
        let pixels = color.repeat((width * width) as usize);
        let picture = crate::sheet::finished(Picture { width, height: width, pixels });
        Piece { picture, x: at.0, y: at.1, alpha, dim }
    }

    #[test]
    fn puts_pictures_on_top_of_each_other() {
        let mut to = Vec::new();
        let white = piece(4, [255; 4], (0, 0), 1.0, 0.0);
        let red = piece(2, [255, 0, 0, 255], (3, -1), 1.0, 0.5);
        let half = piece(1, [0, 0, 128, 128], (0, 3), 1.0, 0.0);
        let pieces = [white, red, half];
        blend_all(&mut to, 4, 4, &pieces, IRect::new(0, 0, 4, 4));
        let at = |x: usize, y: usize| <[u8; 4]>::try_from(&to[(y * 4 + x) * 4..][..4]).unwrap();
        assert_eq!(at(0, 0), [127, 127, 127, 255]);
        assert_eq!(at(3, 0), [255, 0, 0, 255]);
        assert_eq!(at(3, 1), [127, 127, 127, 255]);
        let mixed = at(0, 3);
        assert!(mixed[0].abs_diff(63) < 3 && mixed[2].abs_diff(191) < 3 && mixed[3] > 252, "{mixed:?}");
        // A part comes out the same, and nothing else changes.
        let whole = std::mem::replace(&mut to, vec![7; 4 * 4 * 4]);
        blend_all(&mut to, 4, 4, &pieces, IRect::new(1, 1, 4, 3));
        for (n, (new, all)) in to.as_chunks::<4>().0.iter().zip(whole.as_chunks::<4>().0).enumerate() {
            let inside = (1..4).contains(&(n % 4)) && (1..3).contains(&(n / 4));
            assert_eq!(new, if inside { all } else { &[7; 4] }, "pixel {n}");
        }
    }

    #[test]
    fn groups_of_pixels_are_blended_like_single_ones() {
        // Runs of opaque, empty and mixed pixels, so all kinds of groups occur.
        let mut state = 1u32;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            state >> 16
        };
        let mut source = Vec::new();
        while source.len() < 40_000 {
            let (kind, run) = (next() % 3, 1 + next() % 60);
            for _ in 0..run {
                let alpha = [0, 255, next() % 256][kind as usize];
                let color = |value: u32| (value % 256 * alpha / 255) as u8;
                source.extend([color(next()), color(next()), color(next()), alpha as u8]);
            }
        }
        let below: Vec<u8> = source.iter().map(|_| next() as u8).collect();
        let (mut groups, mut single) = (below.clone(), below);
        blend_row(&source, &mut groups, 256);
        blend_pixels(&source, &mut single, 256);
        assert!(groups == single);
    }

    #[test]
    fn layers_have_their_order_and_their_place() {
        let window = Layer::sample(1, 0, None, None);
        let bounds = Layer::sample(2, 0, Some(&window), None);
        bounds.clear();
        // As a `SurfaceView` does it: inside of the bounds, and below the window.
        let below = Layer::sample(3, -2, Some(&bounds), Some(&window));
        let above = Layer::sample(4, 1, Some(&bounds), Some(&window));
        let inside = Layer::sample(5, 0, Some(&below), None);
        let all = [above, inside, bounds, below.clone(), window.clone()];
        let pieces = |all: &[Arc<Layer>]| {
            let mut out = Vec::new();
            collect(all, &window, &mut out);
            out.iter().map(|p| (p.content.picture().look()[0], p.x)).collect::<Vec<_>>()
        };
        assert_eq!(pieces(&all), [(3, 6), (5, 11), (1, 1), (4, 7)]);
        below.state.lock().visible = false;
        assert_eq!(pieces(&all), [(1, 1), (4, 7)]);
    }

    #[test]
    fn a_picture_outside_changes_nothing() {
        let mut to = Vec::new();
        let pieces = [piece(2, [9; 4], (5, 5), 1.0, 0.0), piece(2, [9; 4], (-7, 0), 1.0, 0.0)];
        blend_all(&mut to, 2, 2, &pieces, IRect::new(0, 0, 2, 2));
        assert_eq!(to, [0, 0, 0, 255].repeat(4));
    }
}
