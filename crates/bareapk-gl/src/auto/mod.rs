//! A back end that starts on the processor, and moves to the graphics card when the app draws much. It comes back when the app
//! rests for long.
//!
//! Most apps draw a few pictures and wait, or turn a small circle for as long as they load something. The driver of a card needs
//! more memory and time than all of these pictures.
//!
//! The app gets `objects` that stand for those of the device that works now. No device sees them.

mod load;
mod objects;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex, RwLock, RwLockReadGuard};

use self::load::{IS_DEAR, Load};
pub use self::objects::of_device;
use self::objects::{AnyCounter, AnyFence, AnyProgram, Picture, counter_on, picture, program_on};
use crate::alive::Alive;
use crate::device::{
    Attachment, Blit, Buffer, Clear, Counter, Description, Device, Dispatch, Draw, Fence, Kind, OutOfMemory,
    Program, Resources, Sampled, Stored, Target, Texture,
};
use crate::glsl::link::Linked;
use crate::pixels::format::Compressed;
use crate::soft::Soft;

/// Opens the graphics card. None when the computer has none.
type Open = Arc<dyn Fn() -> Option<Arc<dyn Device>> + Send + Sync>;

/// Work beyond its share, as long as an app may have it. The first pictures of an app and a short movement stay below.
pub const PATIENCE: Duration = Duration::from_secs(1);

/// An app that had the card before gets it again after this part of the time.
const AGAIN: u32 = 4;

/// How long the finished card waits for a moment when nobody needs a picture with several samples. An app that draws much is
/// slow until then, so this counts time, not pictures.
const LATE: Duration = Duration::from_secs(1);
/// Calls of `flush` in this time at least, if the last one is not the end of a picture. Some come in the middle, and an app
/// that gives its samples up does so at the end.
const LOOKS: u32 = 3;

/// After so many lost cards the processor draws for the rest of the session.
const LOSSES: u32 = 4;

/// How many threads open a card now.
static OPENING: Mutex<u32> = Mutex::new(0);
static OPENED: Condvar = Condvar::new();

/// A thread that opens a card, from the wish to the end.
struct Opening;

impl Opening {
    fn new() -> Self {
        *OPENING.lock() += 1;
        Self
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        *OPENING.lock() -= 1;
        OPENED.notify_all();
    }
}

/// Waits until no card is being opened. A program that ends in the middle of this takes the libraries of the driver away from
/// the thread that starts them.
pub fn finish_opening(limit: Duration) {
    OPENED.wait_while_for(&mut OPENING.lock(), |count| *count > 0, limit);
}

pub struct Auto {
    soft: Soft,
    /// The card, after the move. Whoever works with a device holds this for reading.
    now: RwLock<Option<Arc<dyn Device>>>,
    open: Open,
    patience: Duration,
    wish: Mutex<Wish>,
    known: Mutex<Known>,
    news: Mutex<Vec<String>>,
    losses: AtomicU32,
}

/// How much the app needs the card.
struct Wish {
    load: Load,
    patience: Duration,
    /// Somebody opens the card.
    asked: bool,
    opened: Arc<OnceLock<Option<Arc<dyn Device>>>>,
    /// Since when the card waits, and how often it could have moved.
    waits: Option<Instant>,
    looks: u32,
}

/// Everything that has to move, too.
#[derive(Default)]
struct Known {
    pictures: Alive<Picture>,
    programs: Alive<AnyProgram>,
    counters: Alive<AnyCounter>,
    fences: Alive<AnyFence>,
    /// Pictures with a format that only the card has.
    of_card: Alive<dyn Texture>,
}

/// The device that works now.
struct Now<'a>(&'a Soft, RwLockReadGuard<'a, Option<Arc<dyn Device>>>);

impl std::ops::Deref for Now<'_> {
    type Target = dyn Device;

    fn deref(&self) -> &Self::Target {
        self.1.as_deref().unwrap_or(self.0)
    }
}

/// Notes that somebody draws into the pictures of a target.
fn note_use(target: &Target) {
    let all = target.colors.iter().flatten().chain(&target.depth).chain(&target.stencil);
    all.filter_map(|a| picture(&a.texture)).for_each(|p| p.give_up(false));
}

/// A target with the pictures of the device.
fn target_on(target: &Target) -> Target {
    let one = |a: &Attachment| Attachment { texture: of_device(&a.texture), ..*a };
    Target {
        colors: target.colors.iter().map(|a| a.as_ref().map(one)).collect(),
        depth: target.depth.as_ref().map(one),
        stencil: target.stencil.as_ref().map(one),
        ..*target
    }
}

fn samplers_on(all: &[Sampled]) -> Vec<Sampled> {
    all.iter().map(|s| Sampled { texture: s.texture.as_ref().map(of_device), ..*s }).collect()
}

fn images_on(all: &[Stored]) -> Vec<Stored> {
    let one = |texture: &Arc<dyn Texture>| {
        if let Some(own) = picture(texture) {
            own.give_up(false);
        }
        of_device(texture)
    };
    all.iter().map(|s| Stored { texture: s.texture.as_ref().map(one), ..*s }).collect()
}

impl Auto {
    pub fn new(soft: Soft, patience: Duration, open: Open) -> Self {
        let load = Load::new(soft.spent(), soft.busy(), IS_DEAR);
        let wish =
            Mutex::new(Wish { load, patience, asked: false, opened: Arc::default(), waits: None, looks: 0 });
        Self {
            soft,
            now: RwLock::default(),
            open,
            patience,
            wish,
            known: Mutex::default(),
            news: Mutex::default(),
            losses: AtomicU32::new(0),
        }
    }

    fn now(&self) -> Now<'_> {
        Now(&self.soft, self.now.read())
    }

    fn can_move(&self) -> bool {
        self.known.lock().pictures.all().iter().all(|p| p.can_move())
    }

    /// Gives everything that the app has to another device. An error leaves all things as they were. Nobody may draw during
    /// this.
    fn move_to(&self, device: &dyn Device) -> Result<(), OutOfMemory> {
        let known = self.known.lock();
        let pictures = known.pictures.all();
        let new = pictures.iter().map(|p| p.like(device)).collect::<Result<Vec<_>, _>>()?;
        pictures.iter().zip(new).for_each(|(p, new)| p.take(new));
        known.programs.all().iter().for_each(|p| p.forget());
        known.counters.all().iter().for_each(|c| c.finish());
        known.fences.all().iter().for_each(|f| f.finish());
        Ok(())
    }

    /// The card, if there is one, when the app has drawn so much that it is worth it. `shows` is for the end of a picture, and
    /// tells whether that is a large one.
    fn wanted(&self, shows: Option<bool>) -> Option<Arc<dyn Device>> {
        let mut wish = self.wish.lock();
        let at = Instant::now();
        wish.load.look(at, self.soft.spent());
        if let Some(large) = shows {
            wish.load.show(at, self.soft.busy(), large);
        }
        if wish.load.wants_card(wish.patience) && !std::mem::replace(&mut wish.asked, true) {
            // The app goes on while the driver starts.
            let (open, opened) = (self.open.clone(), wish.opened.clone());
            let opening = Opening::new();
            let start = move || {
                let _until_the_end = opening;
                let _ = opened.set(open());
            };
            let _ = std::thread::Builder::new().name("open card".into()).spawn(start);
        }
        let card = wish.opened.get()?.clone()?;
        let waits = *wish.waits.get_or_insert(at);
        wish.looks += 1;
        // The samples of a pixel cannot move. An app that never gives them up draws them again.
        let is_good_moment = shows.is_some() || wish.looks >= LOOKS;
        let is_late = is_good_moment && at.saturating_duration_since(waits) >= LATE;
        (is_late || self.can_move()).then_some(card)
    }

    /// Opens the card without a look at the work, and moves to it if this loses nothing. True when the card works now.
    pub fn move_now(&self) -> bool {
        let opened = self.wish.lock().opened.clone();
        let card = opened.get_or_init(|| (self.open)()).clone();
        let mut now = self.now.write();
        if let Some(card) = card.filter(|_| now.is_none() && self.can_move())
            && self.move_to(&*card).is_ok()
        {
            *now = Some(card);
        }
        now.is_some()
    }

    /// Moves to the card if it is time for it. True when the card works now.
    pub fn look_for_card(&self) -> bool {
        self.look(None)
    }

    fn look(&self, shows: Option<bool>) -> bool {
        self.replace_lost();
        if self.now.read().is_some() {
            return true;
        }
        let Some(card) = self.wanted(shows) else { return false };
        let mut now = self.now.write();
        // A picture that the card cannot take keeps everything here. It can be gone at the next look.
        if now.is_none() && self.move_to(&*card).is_ok() {
            self.news.lock().push(format!("{} draws now", card.name()));
            *now = Some(card);
        }
        now.is_some()
    }

    /// Goes on without a card that is gone. A game wants the next one at once, and often the same card works again. Without one
    /// the processor draws. All pictures are empty, and the owners of the contexts tell the app.
    fn replace_lost(&self) {
        let is_lost = |now: &Option<Arc<dyn Device>>| now.as_ref().is_some_and(|card| card.losses() > 0);
        if !is_lost(&self.now.read()) {
            return;
        }
        let mut now = self.now.write();
        // Another thread can have been faster.
        let Some(old) = now.take_if(|card| card.losses() > 0) else { return };
        let losses = self.losses.fetch_add(1, Ordering::AcqRel) + 1;
        // The app shares some buffers with the card. Their last bytes that came back stay.
        old.leave();
        let errors = old.take_errors();
        let opening = Opening::new();
        let card = if losses < LOSSES { (self.open)() } else { None };
        drop(opening);
        let next: &dyn Device = card.as_deref().unwrap_or(&self.soft);
        let known = self.known.lock();
        for picture in known.pictures.all() {
            // One that has no place now belongs to the lost card for ever, and is black.
            if let Ok(new) = picture.like(next) {
                picture.lose(new);
            }
        }
        known.programs.all().iter().for_each(|p| p.forget());
        known.counters.all().iter().for_each(|c| c.lose());
        known.fences.all().iter().for_each(|f| f.finish());
        let mut news = self.news.lock();
        news.extend(errors);
        news.push(format!("{} draws now, and the app has to make its pictures again", next.name()));
        if card.is_none() {
            let (load, patience) = (Load::new(self.soft.spent(), self.soft.busy(), IS_DEAR), self.patience);
            // Somebody has asked already, when there will be no other card.
            let asked = losses >= LOSSES;
            *self.wish.lock() = Wish { load, patience, asked, opened: Arc::default(), waits: None, looks: 0 };
        }
        *now = card;
    }

    /// Comes back from the card, if this loses nothing.
    fn come_back(&self) {
        let mut now = self.now.write();
        let Some(card) = now.clone() else { return };
        let is_bound = !self.known.lock().of_card.all().is_empty();
        if is_bound || !self.can_move() {
            return;
        }
        card.finish();
        card.leave();
        if self.move_to(&self.soft).is_ok() {
            self.news.lock().push(format!("{} draws again", self.soft.name()));
            *now = None;
            let (load, patience) =
                (Load::new(self.soft.spent(), self.soft.busy(), IS_DEAR), self.patience / AGAIN);
            *self.wish.lock() =
                Wish { load, patience, asked: false, opened: Arc::default(), waits: None, looks: 0 };
        }
    }
}

impl Drop for Auto {
    fn drop(&mut self) {
        if let Some(card) = self.now.get_mut().take() {
            card.leave();
        }
    }
}

impl Device for Auto {
    fn name(&self) -> String {
        self.now().name()
    }

    fn keeps(&self, format: Compressed, kind: Kind) -> bool {
        self.now().keeps(format, kind)
    }

    fn texture(&self, description: Description) -> Result<Arc<dyn Texture>, OutOfMemory> {
        let now = self.now();
        let made = now.texture(description)?;
        let mut known = self.known.lock();
        if made.description().format.compressed().is_some() {
            known.of_card.add(&made);
            return Ok(made);
        }
        let made = Arc::new(Picture::new(made));
        known.pictures.add(&made);
        Ok(made)
    }

    fn program(&self, linked: Arc<Linked>) -> Result<Arc<dyn Program>, String> {
        let now = self.now();
        let made = Arc::new(AnyProgram::new(now.program(linked)?));
        self.known.lock().programs.add(&made);
        Ok(made)
    }

    fn clear(&self, target: &Target, clear: &Clear) {
        let now = self.now();
        note_use(target);
        now.clear(&target_on(target), clear);
    }

    fn draw(&self, d: &Draw<'_>) -> Result<(), String> {
        let now = self.now();
        note_use(d.target);
        let (target, program) = (target_on(d.target), program_on(d.resources.program, &*now)?);
        let (samplers, images) = (samplers_on(d.resources.samplers), images_on(d.resources.images));
        let resources =
            Resources { program: &program, samplers: &samplers, images: &images, ..d.resources.clone() };
        let counter = d.counter.map(|c| counter_on(c, &*now));
        now.draw(&Draw { target: &target, resources, counter: counter.as_ref(), ..d.clone() })
    }

    fn dispatch(&self, d: &Dispatch<'_>) -> Result<(), String> {
        let now = self.now();
        let program = program_on(d.resources.program, &*now)?;
        let (samplers, images) = (samplers_on(d.resources.samplers), images_on(d.resources.images));
        let resources =
            Resources { program: &program, samplers: &samplers, images: &images, ..d.resources.clone() };
        now.dispatch(&Dispatch { resources, groups: d.groups })
    }

    fn blit(&self, blit: &Blit<'_>) {
        let now = self.now();
        note_use(blit.to);
        let (from, to) = (target_on(blit.from), target_on(blit.to));
        now.blit(&Blit { from: &from, to: &to, ..*blit });
    }

    fn counter(&self) -> Arc<dyn Counter> {
        let made = Arc::new(AnyCounter::default());
        self.known.lock().counters.add(&made);
        made
    }

    fn fetch(&self, buffer: &Arc<Buffer>) {
        self.now().fetch(buffer);
    }

    fn fence(&self) -> Arc<dyn Fence> {
        let now = self.now();
        let made = Arc::new(AnyFence::new(now.fence()));
        self.known.lock().fences.add(&made);
        made
    }

    fn flush(&self) {
        if self.look(None) {
            self.now().flush();
        }
    }

    fn flush_picture(&self, large: bool) {
        if self.look(Some(large)) {
            self.now().flush();
        }
    }

    fn finish(&self) {
        // Apps without a window have no other end of a frame.
        self.look_for_card();
        self.now().finish();
    }

    fn discard(&self, target: &Target, colors: u8, depth: bool, stencil: bool) {
        let now = self.now();
        now.discard(&target_on(target), colors, depth, stencil);
        target
            .without(colors, depth, stencil)
            .filter_map(|a| picture(&a.texture))
            .for_each(|p| p.give_up(true));
    }

    fn rest(&self) {
        self.now().rest();
    }

    fn has_card(&self) -> bool {
        self.now.read().is_some()
    }

    fn leave(&self) {
        self.come_back();
        self.now().rest();
    }

    fn take_news(&self) -> Vec<String> {
        std::mem::take(&mut self.news.lock())
    }

    fn take_errors(&self) -> Vec<String> {
        self.now().take_errors()
    }

    fn losses(&self) -> u32 {
        self.replace_lost();
        self.losses.load(Ordering::Acquire)
    }
}
