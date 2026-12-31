//! A back end that starts on the processor, and moves to the graphics card when the app draws much.
//!
//! Most apps draw a few pictures and wait. The driver of a card needs more memory and time than all of these pictures.

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex, RwLock, RwLockReadGuard};

use crate::device::{
    Blit, Buffer, Clear, Counter, Description, Device, Dispatch, Draw, Fence, Kind, OutOfMemory, Program,
    Target, Texture,
};
use crate::glsl::link::Linked;
use crate::pixels::format::Compressed;
use crate::soft::{self, Soft};

/// Opens the graphics card. None when the computer has none.
type Open = Arc<dyn Fn() -> Option<Arc<dyn Device>> + Send + Sync>;

/// The share of one processor that drawing may use for as long as it wants.
const SHARE: f32 = 0.15;

/// Work beyond that share, as long as an app may have it. The first pictures of an app and a short movement stay below.
pub const PATIENCE: Duration = Duration::from_millis(400);

/// Calls of `flush` that wait for a moment when nobody needs a picture with several samples.
const LATE: u32 = 120;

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
    opened: Arc<OnceLock<Option<Arc<dyn Device>>>>,
    patience: Duration,
    load: Mutex<Load>,
}

/// How much the app draws.
struct Load {
    /// The last look, and the time that the processors had spent until then.
    at: Instant,
    spent: Duration,
    /// Work beyond the share.
    beyond: Duration,
    /// Somebody opens the card.
    asked: bool,
    late: u32,
}

/// The device that works now.
struct Now<'a>(&'a Soft, RwLockReadGuard<'a, Option<Arc<dyn Device>>>);

impl std::ops::Deref for Now<'_> {
    type Target = dyn Device;

    fn deref(&self) -> &Self::Target {
        self.1.as_deref().unwrap_or(self.0)
    }
}

impl Auto {
    pub fn new(soft: Soft, patience: Duration, open: Open) -> Self {
        let (at, zero) = (Instant::now(), Duration::ZERO);
        let load = Mutex::new(Load { at, spent: zero, beyond: zero, asked: false, late: 0 });
        Self { soft, now: RwLock::default(), open, opened: Arc::default(), patience, load }
    }

    fn now(&self) -> Now<'_> {
        Now(&self.soft, self.now.read())
    }

    /// The card, if there is one, when the app has drawn so much that it is worth it.
    fn wanted(&self) -> Option<Arc<dyn Device>> {
        let mut load = self.load.lock();
        let (at, spent) = (Instant::now(), self.soft.spent());
        let share = (at - load.at).mul_f32(SHARE);
        load.beyond = (load.beyond + (spent - load.spent)).saturating_sub(share);
        (load.at, load.spent) = (at, spent);
        if load.beyond >= self.patience && !std::mem::replace(&mut load.asked, true) {
            // The app goes on while the driver starts.
            let (open, opened) = (self.open.clone(), self.opened.clone());
            let opening = Opening::new();
            let start = move || {
                let _until_the_end = opening;
                let _ = opened.set(open());
            };
            let _ = std::thread::Builder::new().name("open card".into()).spawn(start);
        }
        let card = self.opened.get()?.clone()?;
        load.late += 1;
        // The samples of a pixel cannot move. An app that never gives them up draws them again.
        (load.late > LATE || self.soft.can_move()).then_some(card)
    }

    /// Opens the card without a look at the work, and moves to it if this loses nothing. True when the card works now.
    pub fn move_now(&self) -> bool {
        let card = self.opened.get_or_init(|| (self.open)()).clone();
        let mut now = self.now.write();
        if let Some(card) = card.filter(|_| now.is_none() && self.soft.can_move())
            && self.soft.move_to(&*card).is_ok()
        {
            *now = Some(card);
        }
        now.is_some()
    }

    /// Moves to the card if it is time for it. True when the card works now.
    pub fn look_for_card(&self) -> bool {
        if self.now.read().is_some() {
            return true;
        }
        let Some(card) = self.wanted() else { return false };
        let mut now = self.now.write();
        // A picture that the card cannot take keeps everything here. It can be gone at the next look.
        if now.is_none() && self.soft.move_to(&*card).is_ok() {
            *now = Some(card);
        }
        now.is_some()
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
        self.now().texture(description)
    }

    fn program(&self, linked: Arc<Linked>) -> Result<Arc<dyn Program>, String> {
        self.now().program(linked)
    }

    fn clear(&self, target: &Target, clear: &Clear) {
        self.now().clear(target, clear);
    }

    fn draw(&self, draw: &Draw<'_>) -> Result<(), String> {
        let now = self.now();
        if let Some(card) = now.1.as_deref() {
            soft::move_program(draw.resources.program, card)?;
            draw.counter.into_iter().for_each(|c| soft::move_counter(c, card));
        }
        now.draw(draw)
    }

    fn dispatch(&self, dispatch: &Dispatch<'_>) -> Result<(), String> {
        let now = self.now();
        if let Some(card) = now.1.as_deref() {
            soft::move_program(dispatch.resources.program, card)?;
        }
        now.dispatch(dispatch)
    }

    fn blit(&self, blit: &Blit<'_>) {
        self.now().blit(blit);
    }

    fn counter(&self) -> Arc<dyn Counter> {
        self.now().counter()
    }

    fn fetch(&self, buffer: &Arc<Buffer>) {
        self.now().fetch(buffer);
    }

    fn fence(&self) -> Arc<dyn Fence> {
        self.now().fence()
    }

    fn flush(&self) {
        if self.look_for_card() {
            self.now().flush();
        }
    }

    fn finish(&self) {
        // Apps without a window have no other end of a frame.
        self.look_for_card();
        self.now().finish();
    }

    fn discard(&self, target: &Target, colors: u8, depth: bool, stencil: bool) {
        self.now().discard(target, colors, depth, stencil);
    }

    fn rest(&self) {
        self.now().rest();
    }

    fn take_errors(&self) -> Vec<String> {
        self.now().take_errors()
    }
}
