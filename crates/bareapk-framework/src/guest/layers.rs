//! `ASurfaceControl` and `ASurfaceTransaction`: layers that machine code puts on the screen by itself.

use std::collections::HashMap;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Weak};
use std::time::Duration;

use bareapk_native::{Loan, Objects, Thread, user};
use parking_lot::Mutex;

use super::lent::address_of;
use super::{Answer, Guest, Library};
use crate::natives::view::control::{Board, Edges, Wishes};
use crate::natives::view::surface::{self, Target};
use crate::natives::view::transaction::{self, Transaction};

/// No fence: whoever wants the buffer does not have to wait.
const NO_FENCE: u64 = -1i64 as u64;

type Boards = Arc<Mutex<Vec<Arc<Board>>>>;

/// A transaction with what the app wants to hear about it.
pub(super) struct Deal {
    transaction: Arc<Transaction>,
    /// The layers that it changes.
    boards: Mutex<Boards>,
}

/// What a function of the app gets after a transaction.
pub(super) struct Stats {
    /// When the screen took it, in nanoseconds of the monotonic clock.
    time: u64,
    /// The names of its layers, which the app has as long as its function runs.
    boards: Vec<u64>,
}

/// A function of the app that hears of a transaction.
struct Call {
    function: u64,
    context: u64,
    boards: Vec<Arc<Board>>,
    /// It waits until the picture is on the screen.
    is_last: bool,
}

#[derive(Default)]
pub(super) struct Tables {
    boards: Objects<Board>,
    deals: Objects<Deal>,
    stats: Objects<Stats>,
    /// Lists of layers that the app has not given back.
    lists: Mutex<HashMap<u64, Loan>>,
    /// The thread that calls the app. It ends with this end of its queue.
    calls: Mutex<Option<Sender<Call>>>,
}

impl Tables {
    /// Nobody is called from here on, and the layers that the app has left go.
    pub fn close(&self) {
        *self.calls.lock() = None;
        drop((self.boards.take_all(), self.deals.take_all()));
    }
}

impl Deal {
    fn new(transaction: Arc<Transaction>) -> Self {
        Self { transaction, boards: Mutex::default() }
    }

    fn touch(&self, board: &Arc<Board>) {
        let all = self.boards.lock();
        let mut all = all.lock();
        if !all.iter().any(|known| Arc::ptr_eq(known, board)) {
            all.push(board.clone());
        }
    }
}

/// Calls the functions of the app in the order of the transactions, at most once for each beat of the screen.
fn call_app(g: &Weak<Guest>, t: &mut Thread, calls: &std::sync::mpsc::Receiver<Call>) {
    let mut beat = 0;
    while let Ok(call) = calls.recv() {
        let now = t.os().monotonic_nanos();
        if call.is_last {
            let interval = call.boards.first().map_or(0, |b| b.target.interval());
            std::thread::sleep(Duration::from_nanos((beat - now).max(0) as u64));
            beat = now.max(beat) + interval;
        }
        let Some(g) = g.upgrade() else { return };
        let boards: Vec<u64> = call.boards.into_iter().map(|board| g.layers.boards.lend(board)).collect();
        let name = g.layers.stats.lend(Arc::new(Stats { time: now as u64, boards: boards.clone() }));
        let result = t.call(call.function, &[call.context, name]);
        g.layers.stats.release(name);
        boards.into_iter().for_each(|board| _ = g.layers.boards.release(board));
        if result.is_err() {
            return;
        }
    }
}

/// Adds a function of the app to a transaction.
fn listen(g: &Guest, t: &mut Thread, is_last: bool) -> Answer {
    let (context, function) = (t.argument(1), t.argument(2));
    let Some(deal) = g.layers.deals.get(t.argument(0)) else { return Ok(0) };
    let (boards, guest) = (deal.boards.lock().clone(), g.me.clone());
    {
        let mut calls = g.layers.calls.lock();
        if calls.is_none() {
            let (send, receive) = channel();
            let own = guest.clone();
            if g.worker(t, "SurfaceControl", move |t| call_app(&own, t, &receive)) {
                *calls = Some(send);
            }
        }
    }
    deal.transaction.tell(move || {
        let Some(g) = guest.upgrade() else { return };
        let call = Call { function, context, boards: boards.lock().clone(), is_last };
        if let Some(calls) = &*g.layers.calls.lock() {
            // Without the thread, the process ends.
            let _ = calls.send(call);
        }
    });
    Ok(0)
}

fn lend(g: &Guest, board: Board) -> u64 {
    g.layers.boards.lend(Arc::new(board))
}

fn from_window(g: &Guest, t: &mut Thread) -> Answer {
    let (Some(window), Some(vm)) = (g.windows.get(t.argument(0)), g.vm()) else { return Ok(0) };
    Ok(lend(g, Board::first(crate::gl::of(&vm), &window.target)))
}

fn inside(g: &Guest, t: &mut Thread) -> Answer {
    let parent = g.layers.boards.get(t.argument(0));
    Ok(parent.map_or(0, |parent| lend(g, parent.inside(&parent.target))))
}

fn from_java(g: &Guest, t: &mut Thread) -> Answer {
    let handle = t.argument(1);
    let Some(vm) = g.vm() else { return Ok(0) };
    let layer = g.java(t, |java| surface::layer_of(java.env, java.object(handle).unwrap_or_default()));
    let target = layer.and_then(|layer| Target::new(&vm, &layer));
    Ok(target.map_or(0, |target| lend(g, Board::new(crate::gl::of(&vm), target))))
}

fn transaction_from_java(g: &Guest, t: &mut Thread) -> Answer {
    let handle = t.argument(1);
    let found = g.java(t, |java| transaction::of_object(java.env, java.object(handle).unwrap_or_default()));
    Ok(found.map_or(0, |transaction| g.layers.deals.lend(Arc::new(Deal::new(transaction)))))
}

fn apply(g: &Guest, t: &mut Thread) -> Answer {
    let Some(deal) = g.layers.deals.get(t.argument(0)) else { return Ok(0) };
    let changes = deal.transaction.take();
    // The app can use the transaction again. Those who hear of this one keep its layers.
    let boards = std::mem::take(&mut *deal.boards.lock());
    let first = boards.lock().first().cloned();
    match first {
        Some(board) => board.target.apply(changes),
        None => changes.place().1.tell(),
    }
    Ok(0)
}

/// The transaction and the layer of a call, when both are there.
fn both(g: &Guest, t: &Thread) -> Option<(Arc<Deal>, Arc<Board>)> {
    let (deal, board) = (g.layers.deals.get(t.argument(0))?, g.layers.boards.get(t.argument(1))?);
    deal.touch(&board);
    Some((deal, board))
}

fn wish(g: &Guest, t: &Thread, change: impl FnOnce(&mut Wishes) + Send + Sync + 'static) -> Answer {
    if let Some((deal, board)) = both(g, t) {
        deal.transaction.wish(&board, change);
    }
    Ok(0)
}

fn reparent(g: &Guest, t: &mut Thread) -> Answer {
    if let Some((deal, board)) = both(g, t) {
        deal.transaction.give_to(&board, g.layers.boards.get(t.argument(2)).as_deref());
    }
    Ok(0)
}

fn set_visible(g: &Guest, t: &mut Thread) -> Answer {
    if let Some((deal, board)) = both(g, t) {
        deal.transaction.show(&board, t.argument(2) as i8 != 0);
    }
    Ok(0)
}

fn set_order(g: &Guest, t: &mut Thread) -> Answer {
    if let Some((deal, board)) = both(g, t) {
        deal.transaction.raise(&board, t.argument(2) as i32);
    }
    Ok(0)
}

fn set_buffer(g: &Guest, t: &mut Thread) -> Answer {
    let (buffer, fence) = (g.buffers.get(t.argument(2)), t.argument(3) as i32);
    if fence >= 0 {
        // The device does all commands in their order, so what was drawn before this call is there. The file is ours now.
        let _ = t.os().close(fence);
    }
    wish(g, t, move |w| w.buffer = buffer)
}

/// The numbers after the transaction and the layer, which are `float`.
fn floats<const N: usize>(t: &Thread) -> [f32; N] {
    let mut from = t.arguments();
    let _both = (from.integer(), from.integer());
    [(); N].map(|()| f32::from_bits(from.float().unwrap_or(0) as u32))
}

fn edges(at: u64) -> Option<Edges> {
    let found: Edges = user::read(at).ok()?;
    // An empty rectangle stands for all.
    (found[2] > found[0] && found[3] > found[1]).then_some(found)
}

fn set_geometry(g: &Guest, t: &mut Thread) -> Answer {
    let (source, turned) = (edges(t.argument(2)), t.argument(4) as i32);
    let Some(place) = edges(t.argument(3)) else { return Ok(0) };
    wish(g, t, move |w| {
        let size = w.buffer.as_ref().map_or([0, 0, 1, 1], |b| [0, 0, b.width, b.height]);
        let from = source.unwrap_or(size);
        let [wide, high] = [from[2] - from[0], from[3] - from[1]].map(|v| v as f32);
        let (wide, high) = if turned & 4 != 0 { (high, wide) } else { (wide, high) };
        let scale = ((place[2] - place[0]) as f32 / wide, (place[3] - place[1]) as f32 / high);
        (w.crop, w.turned, w.scale) = (Some(from), turned, Some(scale));
        let corner = (place[0] as f32 - from[0] as f32 * scale.0, place[1] as f32 - from[1] as f32 * scale.1);
        w.position = Some(corner);
    })
}

/// The time of the screen, and no time for a buffer: nobody has waited for one.
fn latch_time(g: &Guest, t: &mut Thread) -> Answer {
    let time = g.layers.stats.get(t.argument(0)).map_or(0, |s| s.time);
    Ok(time)
}

fn list(g: &Guest, t: &mut Thread) -> Answer {
    let Some(stats) = g.layers.stats.get(t.argument(0)) else { return Ok(0) };
    let word = t.abi().word() as usize;
    let mut bytes: Vec<u8> =
        stats.boards.iter().flat_map(|name| name.to_le_bytes()[..word].to_vec()).collect();
    bytes.resize(bytes.len().max(word), 0);
    let Ok(made) = t.lend(bytes) else { return Ok(0) };
    let written = t
        .write_address(t.argument(1), made.address())
        .and_then(|()| t.write_address(t.argument(2), stats.boards.len() as u64));
    if written.is_ok() {
        g.layers.lists.lock().insert(address_of(t, &made), made);
    }
    Ok(0)
}

pub(super) fn register(library: Library) -> Library {
    const NOTHING: super::Function = |_, _| Ok(0);
    library.functions(&[
        ("ASurfaceControl_createFromWindow", from_window),
        ("ASurfaceControl_create", inside),
        ("ASurfaceControl_fromJava", from_java),
        ("ASurfaceControl_acquire", |g, t| Ok(g.layers.boards.acquire(t.argument(0)) as u64)),
        ("ASurfaceControl_release", |g, t| Ok(g.layers.boards.release(t.argument(0)) as u64)),
        ("ASurfaceTransaction_create", |g, _| Ok(g.layers.deals.lend(Arc::new(Deal::new(Arc::default()))))),
        ("ASurfaceTransaction_fromJava", transaction_from_java),
        ("ASurfaceTransaction_delete", |g, t| Ok(g.layers.deals.release(t.argument(0)) as u64)),
        ("ASurfaceTransaction_apply", apply),
        ("ASurfaceTransaction_setOnCommit", |g, t| listen(g, t, false)),
        ("ASurfaceTransaction_setOnComplete", |g, t| listen(g, t, true)),
        ("ASurfaceTransaction_reparent", reparent),
        ("ASurfaceTransaction_setVisibility", set_visible),
        ("ASurfaceTransaction_setZOrder", set_order),
        ("ASurfaceTransaction_setBuffer", set_buffer),
        ("ASurfaceTransaction_setColor", |g, t| {
            let color = floats::<4>(t);
            wish(g, t, move |w| w.color = Some(color))
        }),
        ("ASurfaceTransaction_setGeometry", set_geometry),
        ("ASurfaceTransaction_setCrop", |g, t| {
            let crop = edges(t.argument(2));
            wish(g, t, move |w| w.crop = crop)
        }),
        ("ASurfaceTransaction_setPosition", |g, t| {
            let [x, y] = [t.argument(2), t.argument(3)].map(|v| v as i32 as f32);
            wish(g, t, move |w| w.position = Some((x, y)))
        }),
        ("ASurfaceTransaction_setScale", |g, t| {
            let [x, y] = floats::<2>(t);
            wish(g, t, move |w| w.scale = Some((x, y)))
        }),
        ("ASurfaceTransaction_setBufferTransform", |g, t| {
            let turned = t.argument(2) as i32;
            wish(g, t, move |w| w.turned = turned)
        }),
        ("ASurfaceTransaction_setBufferTransparency", |g, t| {
            // `ASURFACE_TRANSACTION_TRANSPARENCY_OPAQUE`
            const OPAQUE: i8 = 2;
            let is_opaque = t.argument(2) as i8 == OPAQUE;
            wish(g, t, move |w| w.is_opaque = is_opaque)
        }),
        ("ASurfaceTransaction_setBufferAlpha", |g, t| {
            let [alpha] = floats::<1>(t);
            if let Some((deal, board)) = both(g, t) {
                deal.transaction.fade(&board, alpha);
            }
            Ok(0)
        }),
        ("ASurfaceTransactionStats_getLatchTime", latch_time),
        ("ASurfaceTransactionStats_getAcquireTime", latch_time),
        ("ASurfaceTransactionStats_getPresentFenceFd", |_, _| Ok(NO_FENCE)),
        ("ASurfaceTransactionStats_getPreviousReleaseFenceFd", |_, _| Ok(NO_FENCE)),
        ("ASurfaceTransactionStats_getASurfaceControls", list),
        ("ASurfaceTransactionStats_releaseASurfaceControls", |g, t| {
            Ok(g.layers.lists.lock().remove(&t.argument(0)).is_some() as u64)
        }),
        // Hints for a compositor: the screen looks at the whole picture, as soon as it comes, and in one color space.
        ("ASurfaceTransaction_setDamageRegion", NOTHING),
        ("ASurfaceTransaction_setDesiredPresentTime", NOTHING),
        ("ASurfaceTransaction_setBufferDataSpace", NOTHING),
        ("ASurfaceTransaction_setHdrMetadata_smpte2086", NOTHING),
        ("ASurfaceTransaction_setHdrMetadata_cta861_3", NOTHING),
        ("ASurfaceTransaction_setExtendedRangeBrightness", NOTHING),
        ("ASurfaceTransaction_setFrameRate", NOTHING),
        ("ASurfaceTransaction_setFrameRateWithChangeStrategy", NOTHING),
        ("ASurfaceTransaction_clearFrameRate", NOTHING),
        ("ASurfaceTransaction_setEnableBackPressure", NOTHING),
        ("ASurfaceTransaction_setFrameTimeline", NOTHING),
    ])
}
