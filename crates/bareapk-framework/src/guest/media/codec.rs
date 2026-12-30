//! `AMediaCodec`.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use bareapk_media::coder::Info;
use bareapk_native::{Abi, Argument, Loan, Thread, user};
use parking_lot::Mutex;

use super::{Answer, Guest, INVALID_OBJECT, INVALID_PARAMETER, Library, OK, UNKNOWN, addresses, long, text};
use crate::guest::worker::Busy;
use crate::natives::media::codec_list::{self, Entry};
use crate::natives::media::format::Format;
use crate::natives::media::machine::{Got, Machine, News, Place, Trouble};
use crate::natives::media::screen;

/// Answers of `AMediaCodec_dequeueOutputBuffer`.
const TRY_AGAIN: i32 = -1;
const FORMAT_CHANGED: i32 = -2;
const BUFFERS_CHANGED: i32 = -3;
const ENCODE: u32 = 1;

/// The functions of the app for what a codec tells, in the order of `AMediaCodecOnAsyncNotifyCallback`, and their word.
#[derive(Clone, Copy)]
struct Listener {
    functions: [u64; 4],
    word: u64,
}

/// What the thread that calls the app has to say.
enum Message {
    /// The number says how often the codec had been stopped or emptied.
    News(Listener, News, u64),
    /// A picture is on the screen: the function and its word, the time of the picture, and the time now.
    Shown((u64, u64), i64, i64),
}

#[derive(Default)]
struct State {
    /// The thread that calls the app, once it must.
    messages: Option<Sender<Message>>,
    on_shown: Option<(u64, u64)>,
    turned: u32,
}

pub(in crate::guest) struct Coding {
    machine: Arc<Machine>,
    name: &'static str,
    /// Buffers of a guest that cannot reach those of the codec, by whether they are inputs and by their number.
    lent: Mutex<HashMap<(bool, usize), Loan>>,
    state: Mutex<State>,
    busy: Busy,
    /// Counts what ends all news on their way.
    era: AtomicU64,
}

impl Coding {
    /// Ends the codec, and the thread that calls the app.
    pub fn close(&self) {
        self.machine.stop();
        self.machine.set_listener(None);
        self.busy.close();
        // The thread ends when nobody can send any more.
        self.state.lock().messages = None;
    }

    /// Forgets all buffers and the news about them.
    fn next_era(&self) {
        self.era.fetch_add(1, Ordering::AcqRel);
        self.lent.lock().clear();
    }

    /// The address where the guest finds a buffer of the codec.
    fn lend(&self, t: &Thread, input: bool, n: usize, (at, size): Place) -> Option<u64> {
        if t.abi().is_wide() || size == 0 {
            return Some(at);
        }
        let mut lent = self.lent.lock();
        if let Some(known) = lent.get(&(input, n)).filter(|l| l.size() == size) {
            return Some(known.address());
        }
        let bytes = if input { vec![0; size] } else { user::read_bytes(at, size).ok()? };
        let made = t.lend(bytes).ok()?;
        let at = made.address();
        lent.insert((input, n), made);
        Some(at)
    }

    /// Brings an input that was lent to the codec.
    fn take(&self, n: usize, start: usize, size: usize) -> Option<()> {
        let lent = self.lent.lock();
        let Some(loan) = lent.get(&(true, n)) else { return Some(()) };
        if start.checked_add(size)? > loan.size() {
            return None;
        }
        let bytes = user::read_bytes(loan.address() + start as u64, size).ok()?;
        let (at, room) = self.machine.input(n).ok()??;
        if start + size > room {
            return None;
        }
        user::write_bytes(at + start as u64, &bytes).ok()
    }
}

fn new(g: &Guest, t: &Thread, entry: Option<&'static Entry>, asked: &str) -> Answer {
    let Some(entry) = entry else {
        t.process().note_missing(format!("libmediandk.so: the codec {asked}"));
        return Ok(0);
    };
    let codec = Coding {
        machine: Machine::new(entry),
        name: entry.name,
        lent: Mutex::default(),
        state: Mutex::default(),
        busy: Busy::default(),
        era: AtomicU64::new(0),
    };
    Ok(g.codecs.lend(Arc::new(codec)))
}

fn status(done: Result<(), Trouble>) -> i32 {
    match done {
        Ok(()) => OK,
        // The functions of the platform do not say more.
        Err(_) => UNKNOWN,
    }
}

type Action = fn(&Guest, &Arc<Coding>, &mut Thread) -> i64;

fn with(g: &Guest, t: &mut Thread, f: Action) -> Answer {
    Ok(g.codecs.get(t.argument(0)).map_or(INVALID_OBJECT.into(), |c| f(g, &c, t)) as u64)
}

/// The time to wait: a number below zero has no end.
fn patience(micros: u64) -> Option<Duration> {
    u64::try_from(micros as i64).ok().map(Duration::from_micros)
}

fn configure(g: &Guest, c: &Arc<Coding>, t: &mut Thread) -> i64 {
    let Some(format) = g.formats.get(t.argument(1)) else { return INVALID_PARAMETER.into() };
    let (window, crypto, flags) = (t.argument(2), t.argument(3), t.argument(4) as u32);
    if crypto != 0 {
        t.process().note_missing("libmediandk.so: encrypted streams");
        return UNKNOWN.into();
    }
    let format = format.get();
    let turned = format.get_int("rotation-degrees").unwrap_or(0).rem_euclid(360) as u32;
    c.state.lock().turned = turned;
    let show = match (window, g.windows.get(window)) {
        (0, _) => None,
        (_, Some(w)) => Some(screen::show_on(w.target.clone(), turned)),
        (_, None) => return INVALID_PARAMETER.into(),
    };
    status(c.machine.configure(format, show, flags & ENCODE != 0)).into()
}

/// Calls the app with what happens, one thing after the other.
fn call_app(g: &Guest, t: &mut Thread, codec: u64, message: Message) -> Option<()> {
    // A codec that is gone tells nothing any more.
    let c = g.codecs.get(codec)?;
    let (l, news) = match message {
        Message::News(_, _, era) if era != c.era.load(Ordering::Acquire) => return Some(()),
        Message::News(l, news, _) => (l, news),
        Message::Shown((function, word), time, now) => {
            let times = [time, now].map(|v| Argument::Long(v as u64));
            return c.busy.call(t, function, &[codec.into(), word.into(), times[0], times[1]]).map(|_| ());
        }
    };
    let call = |t: &mut Thread, n: usize, more: &[u64]| match l.functions[n] {
        0 => Some(()),
        f => c.busy.call(t, f, &[&[codec, l.word], more].concat()).map(|_| ()),
    };
    match news {
        News::Input(n) => call(t, 0, &[n as u64]),
        News::Output(n, info) => {
            let info = t.lend(info_words(info).map(u32::to_le_bytes).concat()).ok()?;
            call(t, 1, &[n as u64, info.address()])
        }
        News::Form(format) => {
            let format = g.lend_format(format);
            let done = call(t, 2, &[format]);
            // An app that has deleted it did the same.
            g.formats.release(format);
            done
        }
        News::Failed(e) => {
            let detail = t.process().lend_text(&e.to_string()).ok()?;
            call(t, 3, &[UNKNOWN as u64, 0, detail.address()])
        }
    }
}

/// `AMediaCodecBufferInfo`: offset, size, the time in two words, flags, and the rest of the last eight bytes.
fn info_words(info: Info) -> [u32; 6] {
    [0, info.size as u32, info.time as u32, (info.time >> 32) as u32, info.flags, 0]
}

/// The way to the thread that calls the app. The first question starts it.
fn messages(g: &Guest, c: &Coding, t: &Thread) -> Option<Sender<Message>> {
    let mut s = c.state.lock();
    if s.messages.is_none() {
        let (tell, told) = channel();
        let (guest, codec) = (g.me.clone(), t.argument(0));
        let started = g.worker(t, "codec events", move |t| {
            for message in told {
                let Some(g) = guest.upgrade() else { return };
                if call_app(&g, t, codec, message).is_none() {
                    return;
                }
            }
        });
        s.messages = started.then_some(tell);
    }
    s.messages.clone()
}

/// The structure with four functions that is the second argument, and the word behind it.
fn callbacks(t: &Thread) -> Option<([u64; 4], u64)> {
    let mut all = t.arguments();
    let mut next = || all.integer().ok();
    let _codec = next()?;
    match t.abi() {
        // The structure is too large for registers, so this is the address of a copy.
        Abi::Arm64 => Some((addresses(t, next()?).ok()?, next()?)),
        // Its words are arguments of their own.
        Abi::Arm32 => Some(([next()?, next()?, next()?, next()?], next()?)),
        // It lies on the stack, behind the registers for arguments. The function uses two of the six.
        Abi::X86_64 => {
            let word = next()?;
            for _ in 2..6 {
                next()?;
            }
            Some(([next()?, next()?, next()?, next()?], word))
        }
    }
}

fn set_listener(g: &Guest, c: &Arc<Coding>, t: &mut Thread) -> i64 {
    let Some((functions, word)) = callbacks(t) else { return INVALID_PARAMETER.into() };
    if functions == [0; 4] {
        c.machine.set_listener(None);
        return OK.into();
    }
    let Some(tell) = messages(g, c, t) else { return UNKNOWN.into() };
    let listener = Listener { functions, word };
    let (tell, codec) = (Mutex::new(tell), Arc::downgrade(c));
    c.machine.set_listener(Some(Arc::new(move |news| {
        let Some(codec) = codec.upgrade() else { return };
        // The thread ends only with the app or the codec.
        let _ = tell.lock().send(Message::News(listener, news, codec.era.load(Ordering::Acquire)));
    })));
    OK.into()
}

fn dequeue_input(_: &Guest, c: &Arc<Coding>, t: &mut Thread) -> i64 {
    match c.machine.dequeue_input(patience(long(t, 1))) {
        Ok(Some(n)) => n as i64,
        Ok(None) => TRY_AGAIN.into(),
        Err(_) => UNKNOWN.into(),
    }
}

fn dequeue_output(_: &Guest, c: &Arc<Coding>, t: &mut Thread) -> i64 {
    match c.machine.dequeue_output(patience(long(t, 2))) {
        Ok(Got::Output(n, info)) => {
            let [w0, w1, w2, w3, w4, _] = info_words(info);
            match user::write(t.argument(1), [w0, w1, w2, w3, w4]) {
                Ok(()) => n as i64,
                Err(_) => INVALID_PARAMETER.into(),
            }
        }
        Ok(Got::Form) => FORMAT_CHANGED.into(),
        Ok(Got::Places) => BUFFERS_CHANGED.into(),
        Ok(Got::Nothing) => TRY_AGAIN.into(),
        Err(_) => UNKNOWN.into(),
    }
}

/// Gives the address of a buffer, and writes its size.
fn buffer(g: &Guest, t: &mut Thread, input: bool) -> Answer {
    let Some(c) = g.codecs.get(t.argument(0)) else { return Ok(0) };
    let n = t.argument(1) as usize;
    let found: Option<Place> = if input {
        c.machine.input(n).ok().flatten()
    } else {
        c.machine.output(n).ok().flatten().map(|(place, _)| place)
    };
    let place = found.unwrap_or_default();
    let address = c.lend(t, input, n, place);
    if t.argument(2) != 0 {
        let size = if address.is_some() { place.1 } else { 0 };
        let _ = t.write_address(t.argument(2), size as u64);
    }
    Ok(address.unwrap_or(0))
}

fn queue(_: &Guest, c: &Arc<Coding>, t: &mut Thread) -> i64 {
    let (n, start, size) = (t.argument(1) as usize, t.argument(2) as usize, t.argument(3) as usize);
    let mut rest = t.arguments();
    for _ in 0..4 {
        let _ = rest.integer();
    }
    let (Ok(time), Ok(flags)) = (rest.long(), rest.integer()) else { return INVALID_PARAMETER.into() };
    if c.take(n, start, size).is_none() {
        return UNKNOWN.into();
    }
    status(c.machine.queue(n, start, size, time as i64, flags as u32)).into()
}

/// Gives an output back, with a picture that is shown now or at a time.
fn release(c: &Coding, t: &Thread, show: bool, at: Option<i64>) -> i64 {
    let now = t.os().monotonic_nanos();
    let wait = |nanos: i64| Duration::from_nanos(nanos.saturating_sub(now).clamp(0, 1_000_000_000) as u64);
    let show = show.then(|| at.map(|nanos| Instant::now() + wait(nanos)));
    let n = t.argument(1) as usize;
    match c.machine.release(n, show) {
        Ok(info) => {
            c.lent.lock().remove(&(false, n));
            let s = c.state.lock();
            if let (Some(f), Some(tell), true) = (s.on_shown, &s.messages, show.is_some() && info.size > 0) {
                // The thread ends only with the app or the codec.
                let _ = tell.send(Message::Shown(f, info.time, now.max(at.unwrap_or(now))));
            }
            OK.into()
        }
        Err(_) => UNKNOWN.into(),
    }
}

fn set_window(g: &Guest, c: &Arc<Coding>, t: &mut Thread) -> i64 {
    let Some(w) = g.windows.get(t.argument(1)) else { return INVALID_PARAMETER.into() };
    let turned = c.state.lock().turned;
    status(c.machine.set_show(screen::show_on(w.target.clone(), turned))).into()
}

/// A window for the pictures that an encoder gets.
fn input_window(g: &Guest, c: &Arc<Coding>, t: &mut Thread) -> i64 {
    let made = g.vm().and_then(|vm| c.machine.input_surface(&vm).ok());
    let Some(target) = made else { return UNKNOWN.into() };
    let window = g.windows.lend(g.window_of(&target));
    if t.write_address(t.argument(1), window).is_ok() { OK.into() } else { INVALID_PARAMETER.into() }
}

fn format(g: &Guest, t: &Thread, f: fn(&Machine) -> Result<Format, Trouble>) -> Answer {
    let format = g.codecs.get(t.argument(0)).and_then(|c| f(&c.machine).ok());
    Ok(format.map_or(0, |f| g.lend_format(f)))
}

const ACTIONS: [(&str, Action); 17] = [
    ("configure", configure),
    ("start", |_, c, _| status(c.machine.start()).into()),
    ("stop", |_, c, _| {
        c.machine.stop();
        c.next_era();
        OK.into()
    }),
    ("flush", |_, c, _| {
        let done = c.machine.flush();
        c.next_era();
        status(done).into()
    }),
    ("dequeueInputBuffer", dequeue_input),
    ("queueInputBuffer", queue),
    ("dequeueOutputBuffer", dequeue_output),
    ("releaseOutputBuffer", |_, c, t| release(c, t, t.argument(2) as u8 != 0, None)),
    ("releaseOutputBufferAtTime", |_, c, t| release(c, t, true, Some(long(t, 2) as i64))),
    ("setOutputSurface", set_window),
    ("setAsyncNotifyCallback", set_listener),
    ("setOnFrameRenderedCallback", |g, c, t| {
        let f = Some((t.argument(1), t.argument(2))).filter(|f| f.0 != 0);
        if f.is_some() && messages(g, c, t).is_none() {
            return UNKNOWN.into();
        }
        c.state.lock().on_shown = f;
        OK.into()
    }),
    ("getName", |g, c, t| match t.write_address(t.argument(1), g.constant(t, c.name)) {
        Ok(()) => OK.into(),
        Err(_) => INVALID_PARAMETER.into(),
    }),
    ("setParameters", |g, c, t| {
        let Some(wishes) = g.formats.get(t.argument(1)) else { return INVALID_PARAMETER.into() };
        // The others are about speed, and a codec is always as fast as it can be.
        if wishes.get().get("request-sync").is_some() {
            return status(c.machine.ask_for_key()).into();
        }
        OK.into()
    }),
    ("signalEndOfInputStream", |_, c, _| status(c.machine.end_input()).into()),
    ("createInputSurface", input_window),
    ("releaseCrypto", |_, _, _| OK.into()),
];

pub(super) fn register(library: Library) -> Library {
    let library = library.functions(&[
        ("AMediaCodec_createCodecByName", |g, t| {
            let name = text(t.argument(0)).unwrap_or_default();
            new(g, t, codec_list::by_name(&name), &name)
        }),
        ("AMediaCodec_createDecoderByType", |g, t| {
            let mime = text(t.argument(0)).unwrap_or_default();
            new(g, t, codec_list::by_mime(&mime, false), &mime)
        }),
        ("AMediaCodec_createEncoderByType", |g, t| {
            let mime = text(t.argument(0)).unwrap_or_default();
            new(g, t, codec_list::by_mime(&mime, true), &format!("encoder for {mime}"))
        }),
        ("AMediaCodec_delete", |g, t| {
            let Some(c) = g.codecs.remove(t.argument(0)) else { return Ok(INVALID_OBJECT as u64) };
            c.close();
            c.busy.end();
            Ok(OK as u64)
        }),
        // The name belongs to the codec.
        ("AMediaCodec_releaseName", |_, _| Ok(0)),
        ("AMediaCodec_getInputBuffer", |g, t| buffer(g, t, true)),
        ("AMediaCodec_getOutputBuffer", |g, t| buffer(g, t, false)),
        ("AMediaCodec_getInputFormat", |g, t| format(g, t, Machine::wishes)),
        ("AMediaCodec_getOutputFormat", |g, t| format(g, t, Machine::format)),
        ("AMediaCodec_getBufferFormat", |g, t| format(g, t, Machine::format)),
        // `ACTION_CODE_TRANSIENT` and `ACTION_CODE_RECOVERABLE`.
        ("AMediaCodecActionCode_isTransient", |_, t| Ok((t.argument(0) as i32 == 1).into())),
        ("AMediaCodecActionCode_isRecoverable", |_, t| Ok((t.argument(0) as i32 == 2).into())),
    ]);
    ACTIONS.iter().fold(library, |library, (name, action)| {
        let action = *action;
        library.function(&format!("AMediaCodec_{name}"), move |g, t| with(g, t, action))
    })
}
