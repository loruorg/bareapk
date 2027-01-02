//! The screen: puts the pictures of all windows on top of each other and gives the result to the host.

mod behind;
#[cfg(feature = "gl")]
mod cards;
#[cfg(all(feature = "gl-remote", not(feature = "gl")))]
#[path = "screen/far.rs"]
mod cards;
#[cfg(not(any(feature = "gl", feature = "gl-remote")))]
#[path = "without/cards.rs"]
mod cards;
mod mirror;
mod wall;

use std::collections::HashMap;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use bareapk_control::{Bounds, Event, FrameView};
use bareapk_gfx::geom::IRect;
use bareapk_vm::Vm;
use parking_lot::{Condvar, Mutex};

use crate::bars::{Bar, Bars};
use crate::mix::{Piece, Stack};
use crate::natives::view::scale::scaled;
use crate::natives::view::surface::Layer;
use crate::session::{self, Session};
use crate::sheet::{self, Sheet};
use crate::timeline;
use cards::Cards;
pub(crate) use cards::{Frame, has_card, leave_card, on_card, rest};
pub(crate) use wall::Wall;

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
        card.copy.get_or_init(|| sheet::finished(cards::copy(&card.frame))).clone()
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
    /// The displays that the app has made, by the number of the process.
    walls: Mutex<HashMap<i32, Vec<Weak<Wall>>>>,
    /// All layers, to find those that belong to another one.
    layers: Mutex<Vec<Weak<Layer>>>,
    /// How many layers there were.
    numbers: AtomicI32,
    /// Keeps the layers as they are while somebody looks at them, and counts their changes. Nobody waits for the host with it.
    still: Mutex<u64>,
    /// The picture that is put together, when there is more than one. It is empty otherwise. Also makes pictures reach
    /// the host one by one, so whoever has it can wait for the host.
    buffer: Mutex<Vec<u8>>,
    /// Does the same on the graphics card when a picture is there.
    cards: Cards,
    pub bars: Bars,
    frames: AtomicU64,
    last_change: Mutex<Option<Instant>>,
    /// The last call of [`pack_unused`](Self::pack_unused) that did something.
    packed: Mutex<Option<Instant>>,
    /// The first change is there.
    drawn: Condvar,
}

/// A picture and its place, before anybody has asked for its pixels.
struct Part {
    content: Content,
    /// [`Layer::mark`].
    mark: (i32, u64),
    x: i32,
    y: i32,
    /// The size on the screen.
    size: (u32, u32),
    alpha: f32,
    dim: f32,
    is_secure: bool,
}

/// A picture of the screen for somebody who asked for one.
pub(crate) struct Shot {
    pub picture: Picture,
    /// The app wants no pictures of a part of it.
    pub is_secure: bool,
}

impl Part {
    /// Whether the screen looks the same without it.
    fn is_empty(&self) -> bool {
        self.dim <= 0.0 && matches!(&self.content, Content::Memory(picture) if picture.is_empty())
    }

    fn is(&self, picture: &Arc<Sheet>) -> bool {
        matches!(&self.content, Content::Memory(own) if Arc::ptr_eq(own, picture))
    }

    fn piece(&self) -> Piece {
        if let Content::Card(card) = &self.content
            && cards::is_hole(&card.frame)
        {
            return Piece::hole(self.x, self.y, self.size, self.alpha, self.dim);
        }
        let mut picture = self.content.picture();
        if (picture.width, picture.height) != self.size {
            picture = sheet::finished(scaled(&picture.copy(), self.size.0, self.size.1));
        }
        Piece { picture, x: self.x, y: self.y, alpha: self.alpha, dim: self.dim, hole: None }
    }
}

/// The screen of the app. A runtime without one, as tests have it, gets a screen of its own.
pub(crate) fn of(vm: &Vm) -> Arc<Screen> {
    session::of(vm).map_or_else(|| vm.extension::<Screen>(), |session| session.screen.clone())
}

impl Screen {
    /// The number of a new layer.
    pub fn next_number(&self) -> i32 {
        self.numbers.fetch_add(1, Ordering::Relaxed) + 1
    }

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
        note_look(session);
        self.compose(session, None, |_| {});
    }

    /// Changes layers. The host sees nothing of it before `change` is done.
    pub fn together<R>(&self, change: impl FnOnce() -> R) -> R {
        let mut changes = self.still.lock();
        *changes += 1;
        change()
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
        self.show_walls();
    }

    /// Sets the displays that one process has made. Somebody else owns them: what a wall gives its pictures to can hold this screen.
    pub fn set_walls(&self, pid: i32, walls: Vec<Weak<Wall>>) {
        self.walls.lock().insert(pid, walls);
    }

    /// Gives the displays of the app what is new for them.
    pub fn show_walls(&self) {
        let walls: Vec<Weak<Wall>> = self.walls.lock().values().flatten().cloned().collect();
        if !walls.is_empty() {
            let layers = self.layers();
            walls.iter().filter_map(Weak::upgrade).for_each(|wall| wall.show(&layers));
        }
    }

    fn layers(&self) -> Vec<Arc<Layer>> {
        self.layers.lock().iter().filter_map(Weak::upgrade).collect()
    }

    /// Puts the pictures together where they have changed, and presents the result.
    fn compose(&self, session: &Session, change: Option<(&Arc<Sheet>, IRect)>, count: impl FnOnce(&Session)) {
        let (width, height) = size(session);
        let all = IRect::new(0, 0, width as i32, height as i32);
        let mut buffer = self.buffer.lock();
        let (before, mut parts) = {
            let changes = self.still.lock();
            (*changes, self.parts(session))
        };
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
        cards::tell(session, &parts, (width, height));
        // Nobody needs the pixels of an empty window over a game, here or on the card.
        if parts.len() > 1 && !parts.iter().all(Part::is_empty) {
            parts.retain(|part| !part.is_empty());
        }
        let scene = cards::scene(&parts, (width, height));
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
            && let Some(card) = scene.card()
        {
            // The card puts everything together, and its memory is read once.
            *buffer = Vec::new();
            count(session);
            self.cards.look(&card, scene, &mut |pixels, stride| {
                session.host.present(FrameView::new(width, height, stride, pixels));
            });
            return;
        }
        let give = |pixels: &[u8], part: IRect| {
            count(session);
            let damage = Bounds { left: part.left, top: part.top, right: part.right, bottom: part.bottom };
            let stride = width as usize * 4;
            session.host.present(FrameView { damage, ..FrameView::new(width, height, stride, pixels) });
        };
        let mut pieces: Vec<_> = parts.iter().map(Part::piece).collect();
        if let [one] = &pieces[..]
            && one.fits(width, height)
            && one.alpha >= 1.0
        {
            *buffer = Vec::new();
            return give(&one.picture.look(), part);
        }
        let changes = self.still.lock();
        let is_same = *changes == before;
        if !is_same {
            pieces = self.parts(session).iter().map(Part::piece).collect();
            if pieces.is_empty() {
                return;
            }
        }
        let stack = Stack::new(&pieces, width, height);
        if let Some(alone) = stack.alone() {
            drop(changes);
            *buffer = Vec::new();
            return give(alone, if is_same { part } else { all });
        }
        // The rest of an old mixture is right only when it has the same size.
        let size = width as usize * height as usize * 4;
        let part = if is_same && buffer.len() == size { part } else { all };
        buffer.resize(size, 0);
        stack.mix(&mut buffer, part);
        drop((stack, changes));
        give(&buffer, part);
    }

    /// If the app wants no pictures of something that is on the screen now.
    pub fn is_secure(&self, session: &Session) -> bool {
        self.parts(session).iter().any(|part| part.is_secure)
    }

    /// The present picture, or None before the app has drawn. With `hide_secure` it is black where the app wants no pictures.
    pub fn picture(&self, session: &Session, hide_secure: bool) -> Option<Shot> {
        let (width, height) = size(session);
        let _still = self.still.lock();
        let parts = self.parts(session);
        if parts.is_empty() {
            return None;
        }
        let piece = |part: &Part| {
            let is_hidden = hide_secure && part.is_secure;
            if is_hidden { Piece::black(part.x, part.y, part.size, part.dim) } else { part.piece() }
        };
        let pieces: Vec<_> = parts.iter().map(piece).collect();
        note_look(session);
        let mut pixels = vec![0; width as usize * height as usize * 4];
        Stack::new(&pieces, width, height).mix(&mut pixels, IRect::new(0, 0, width as i32, height as i32));
        let is_secure = parts.iter().any(|part| part.is_secure);
        Some(Shot { picture: Picture { width, height, pixels }, is_secure })
    }

    /// What decides how the whole screen looks now.
    fn signs(&self, session: &Session) -> Vec<wall::Sign> {
        let _still = self.still.lock();
        let (parts, size) = (self.parts(session), size(session));
        let of_part = |part: &Part| {
            let mut sign = wall::sign(part);
            if let (0, Content::Memory(sheet)) = (part.mark.0, &part.content) {
                // The bars have no mark, and a new picture when they change.
                sign.0 = (0, Arc::as_ptr(sheet) as u64);
            }
            sign
        };
        std::iter::once(((0, 0), (0, 0), size, (0, 0))).chain(parts.iter().map(of_part)).collect()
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
        self.cards.rest();
        self.layers().iter().filter_map(|l| l.content()).for_each(|c| c.pack());
        alone
    }

    /// Packs the pictures that nobody uses while the app goes on with others. Each process that works calls this about once in a
    /// second. Two calls with less between them would find each picture unused.
    pub fn pack_unused(&self) {
        const PAUSE: Duration = Duration::from_millis(900);
        {
            let mut packed = self.packed.lock();
            if packed.is_some_and(|last| last.elapsed() < PAUSE) {
                return;
            }
            *packed = Some(Instant::now());
        }
        let all = self.layers();
        all.iter().filter_map(|l| l.content()?.in_memory()).for_each(|picture| picture.pack_unused());
    }

    /// Forgets the card that puts the pictures together.
    pub fn rest_cards(&self) {
        self.cards.rest();
    }

    fn parts(&self, session: &Session) -> Vec<Part> {
        let windows = self.windows.lock().clone();
        let mut out = parts_of(&self.layers(), &windows);
        // Bars alone are no picture of the app.
        if !out.is_empty() {
            let bars = self.bars.pictures(session, |frame| behind::is_light(&out, frame)).into_iter();
            out.extend(bars.map(|b: Bar| Part {
                x: b.x,
                y: b.y,
                size: (b.picture.width, b.picture.height),
                alpha: 1.0,
                dim: 0.0,
                is_secure: false,
                mark: (0, 0),
                content: Content::Memory(b.picture),
            }));
        }
        out
    }
}

fn note_look(session: &Session) {
    if let Some(quiet) = session.quiet.get() {
        quiet.look();
    }
}

/// The picture of a screen on which nothing is.
pub(crate) fn dark(session: &Session) -> Picture {
    let (width, height) = size(session);
    Picture { width, height, pixels: [0, 0, 0, 255].repeat(width as usize * height as usize) }
}

fn size(session: &Session) -> (u32, u32) {
    let (width, height) = session.device.state().size();
    (width.max(0) as u32, height.max(0) as u32)
}

/// The pictures of windows, the lowest first.
fn parts_of(layers: &[Arc<Layer>], windows: &[Shown]) -> Vec<Part> {
    let mut out = Vec::new();
    for window in windows {
        let before = out.len();
        collect(layers, &window.layer, &mut out);
        if let Some(first) = out.get_mut(before) {
            first.dim = window.dim;
        }
    }
    out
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
    // Before the content, so that a picture that comes meanwhile counts as new.
    let mark = layer.mark();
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
            is_secure: layer.is_secure(),
            dim: 0.0,
            mark,
            content,
        });
    }
    for other in &others[below..] {
        collect(all, other, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let secure = |all: &[Arc<Layer>]| {
            let mut out = Vec::new();
            collect(all, &window, &mut out);
            out.iter().map(|p| p.is_secure).collect::<Vec<_>>()
        };
        below.state.lock().is_secure = true;
        assert_eq!(secure(&all), [true, true, false, false]);
        below.state.lock().visible = false;
        assert_eq!(pieces(&all), [(1, 1), (4, 7)]);
        window.state.lock().is_secure = true;
        assert_eq!(secure(&all), [true, true]);
    }
}
