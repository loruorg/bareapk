//! One codec of an app, for `MediaCodec` in Java code and `AMediaCodec` in machine code.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use bareapk_media::codec::film::Film;
use bareapk_media::codec::{BadMedia, Codec};
use bareapk_media::coder::{self, Coder, Encode, Form, Info, Layout, Moment, Setup, Taken};
use bareapk_media::pcm::Sample;
use bareapk_media::player::Show;
use bareapk_os::user;
use bareapk_vm::Vm;
use parking_lot::Mutex;

use super::codec_list::Entry;
use super::format::{Format, Value};
use super::images::{PRIVATE, to_planar};
use super::screen;
use crate::natives::view::surface::{Layer, Target};

/// `COLOR_FormatYUV420SemiPlanar` and `Planar`.
const MIXED: i32 = 21;
const PLANAR: i32 = 19;
/// `AudioFormat.ENCODING_PCM_16BIT` and `FLOAT`.
const PCM_16: i32 = 2;
const PCM_FLOAT: i32 = 4;

pub(crate) const INPUTS: usize = 8;
pub(crate) const OUTPUTS: usize = 8;

/// Why something was not done.
#[derive(Debug)]
pub(crate) enum Trouble {
    /// It is not the time for it.
    State,
    Argument,
    Broken(BadMedia),
}

type Done<T = ()> = Result<T, Trouble>;

/// What a codec tells an app that does not ask.
pub(crate) enum News {
    Input(usize),
    Output(usize, Info),
    Form(Format),
    Failed(BadMedia),
}

pub(crate) type Tell = Arc<dyn Fn(News) + Send + Sync>;

/// What an app gets when it asks for an output.
pub(crate) enum Got {
    Output(usize, Info),
    /// The form of the outputs is another one from here on.
    Form,
    /// The outputs have other places.
    Places,
    Nothing,
}

/// Memory that the app sees. It stays at its place as long as the codec lives.
#[derive(Default)]
struct Memory(Vec<u8>);

impl Memory {
    fn grow(&mut self, size: usize) {
        if self.0.len() < size {
            // Zeroed memory costs nothing until somebody writes into it.
            self.0 = vec![0; size];
        }
    }

    fn place(&self) -> Place {
        (self.0.as_ptr() as u64, self.0.len())
    }
}

/// Address and size of a buffer.
pub(crate) type Place = (u64, usize);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    New,
    Configured,
    Running,
}

struct State {
    phase: Phase,
    format: Format,
    show: Option<Show>,
    /// Whether `show` leads to the screen, and not to somebody who takes the pictures.
    is_screen: bool,
    tell: Option<Tell>,
    /// After a flush, a codec that tells by itself waits for the next start.
    halted: bool,
    coder: Option<Arc<Coder>>,
    inputs: [Memory; INPUTS],
    input_size: usize,
    outputs: [Memory; OUTPUTS],
    infos: [Info; OUTPUTS],
    /// The surface whose pictures go in, for an encoder that has one.
    surface: Option<Target>,
    /// The last picture that has come to the surface before the start, with its time.
    early: Option<(Vec<u8>, i64)>,
    /// The app has the list of all outputs, so their places cannot change without a word.
    shares_outputs: bool,
    /// An output that waits until the app has heard of new places.
    waiting: Option<(usize, Info)>,
}

pub(crate) struct Machine {
    pub entry: &'static Entry,
    state: Mutex<State>,
    /// Held during a start. The first news can reach the app before it is over.
    starting: Mutex<()>,
}

impl Machine {
    pub fn new(entry: &'static Entry) -> Arc<Machine> {
        let state = State {
            phase: Phase::New,
            format: Format::default(),
            show: None,
            is_screen: false,
            tell: None,
            halted: false,
            coder: None,
            inputs: Default::default(),
            input_size: 0,
            outputs: Default::default(),
            infos: Default::default(),
            surface: None,
            early: None,
            shares_outputs: false,
            waiting: None,
        };
        Arc::new(Machine { entry, state: Mutex::new(state), starting: Mutex::new(()) })
    }

    /// `window` is where the pictures go, and how many degrees they turn.
    pub fn configure(&self, format: Format, window: Option<(Target, u32)>, encodes: bool) -> Done {
        if encodes != self.entry.encoder {
            return Err(Trouble::Argument);
        }
        let mut s = self.state.lock();
        if s.phase != Phase::New {
            return Err(Trouble::State);
        }
        let number = |name: &str| format.get_int(name).unwrap_or(0).max(0) as usize;
        let area = number("width").saturating_mul(number("height"));
        let usual = match (self.entry.codec.is_sound(), encodes) {
            (true, _) => 64 << 10,
            (false, true) => area / 2 * 3,
            (false, false) => (area / 4 * 3).max(1 << 20),
        };
        s.input_size = usual.max(number("max-input-size")).min(64 << 20);
        s.is_screen = window.as_ref().is_some_and(|(target, _)| !target.is_off_screen());
        s.show = window.map(|(target, turned)| screen::show_on(target, turned));
        (s.format, s.phase) = (format, Phase::Configured);
        Ok(())
    }

    /// From the next start on, the codec tells by itself what happens.
    pub fn set_listener(&self, tell: Option<Tell>) {
        self.state.lock().tell = tell;
    }

    pub fn start(self: &Arc<Self>) -> Done {
        let starting = self.starting.lock();
        let mut s = self.state.lock();
        if s.phase == Phase::Running && std::mem::take(&mut s.halted) {
            let coder = s.coder.clone();
            drop(s);
            if let Some(c) = coder {
                c.go_on();
            }
            return Ok(());
        }
        if s.phase != Phase::Configured {
            return Err(Trouble::State);
        }
        let f = &s.format;
        let number = |name: &str| f.get_int(name).unwrap_or(0).max(0) as usize;
        let setup = Setup {
            codec: self.entry.codec,
            encode: self.entry.encoder.then(|| encode(f, self.entry.codec)),
            config: f.config(),
            rate: number("sample-rate").max(1) as u32,
            channels: number("channel-count").max(1),
            delay: number("encoder-delay"),
            padding: number("encoder-padding"),
            sample: if f.get_int("pcm-encoding") == Some(PCM_FLOAT) { Sample::F32 } else { Sample::I16 },
            layout: if f.get_int("color-format") == Some(MIXED) { Layout::Mixed } else { Layout::Planar },
            show: s.show.clone(),
            tell: s.tell.clone().map(|tell| pass_on(Arc::downgrade(self), tell)),
        };
        s.phase = Phase::Running;
        drop(s);
        let coder = Coder::start(setup).map_err(|e| {
            self.state.lock().phase = Phase::New;
            Trouble::Broken(e)
        })?;
        let coder = Arc::new(coder);
        let early = {
            let mut s = self.state.lock();
            s.coder = Some(coder.clone());
            s.early.take()
        };
        // A screen on which nothing moves gives no other one.
        if let Some((picture, time)) = early {
            coder.draw(picture, time);
        }
        drop(starting);
        Ok(())
    }

    pub fn stop(&self) {
        let mut s = self.state.lock();
        (s.phase, s.waiting, s.shares_outputs, s.halted) = (Phase::New, None, false, false);
        (s.show, s.surface, s.early) = (None, None, None);
        let coder = s.coder.take();
        drop(s);
        // Its threads may be on their way to the lock, and others can still have it.
        if let Some(c) = coder {
            c.stop();
        }
    }

    fn coder(&self) -> Done<Arc<Coder>> {
        drop(self.starting.lock());
        let s = self.state.lock();
        s.coder.clone().filter(|_| s.phase == Phase::Running).ok_or(Trouble::State)
    }

    /// The codec for an app that asks. One that tells by itself has no answers.
    fn asked(&self) -> Done<Arc<Coder>> {
        let coder = self.coder()?;
        if self.state.lock().tell.is_some() { Err(Trouble::State) } else { Ok(coder) }
    }

    pub fn flush(&self) -> Done {
        let coder = self.coder()?;
        let mut s = self.state.lock();
        s.waiting = None;
        s.halted = s.tell.is_some();
        drop(s);
        coder.flush();
        Ok(())
    }

    pub fn dequeue_input(&self, wait: Option<Duration>) -> Done<Option<usize>> {
        let coder = self.asked()?;
        if self.state.lock().surface.is_some() {
            return Err(Trouble::State);
        }
        coder.input(wait).map_err(Trouble::Broken)
    }

    /// Gives a packet to the codec: a part of the input with that number.
    pub fn queue(&self, n: usize, start: usize, size: usize, time: i64, flags: u32) -> Done {
        let coder = self.coder()?;
        let data = {
            let s = self.state.lock();
            let (address, room) = s.inputs.get(n).ok_or(Trouble::Argument)?.place();
            if size > 0 && start.checked_add(size).is_none_or(|end| end > room) {
                return Err(Trouble::Argument);
            }
            user::read_bytes(address + start as u64, size).map_err(|_| Trouble::Argument)?
        };
        // The length of the page stands behind each packet of Vorbis with sound.
        let is_sound = self.entry.codec == Codec::Vorbis && flags & coder::flag::CONFIG == 0;
        let data = if is_sound && size > 4 { data[..size - 4].to_vec() } else { data };
        coder.queue(n, data, time, flags);
        Ok(())
    }

    pub fn dequeue_output(&self, wait: Option<Duration>) -> Done<Got> {
        let coder = self.asked()?;
        let waiting = self.state.lock().waiting.take();
        let taken = match waiting {
            Some((n, info)) => Taken::Output(n, info),
            None => coder.output(wait).map_err(Trouble::Broken)?,
        };
        Ok(match taken {
            Taken::Output(n, info) => {
                let mut s = self.state.lock();
                s.infos[n] = info;
                if !fill(&mut s, &coder, n) {
                    (s.waiting, s.shares_outputs) = (Some((n, info)), false);
                    return Ok(Got::Places);
                }
                Got::Output(n, info)
            }
            Taken::Form(_) => Got::Form,
            Taken::Nothing => Got::Nothing,
        })
    }

    /// Gives an output back. `show` puts its picture on the surface, with the time in nanoseconds if the app says one, where
    /// `now` is the time of the call. Also gives the time when the picture is there.
    pub fn release(&self, n: usize, show: Option<Option<i64>>, now: i64) -> Done<(Info, i64)> {
        const SECOND: i64 = 1_000_000_000;
        let coder = self.coder()?;
        let (info, is_screen) = {
            let s = self.state.lock();
            (*s.infos.get(n).ok_or(Trouble::Argument)?, s.is_screen)
        };
        let time = show.flatten();
        // The screen waits for a time in the next second and for no other one. Whoever takes pictures gets each at once.
        let ahead = time.map_or(0, |time| time.saturating_sub(now));
        let wait = if is_screen && (1..SECOND).contains(&ahead) { ahead } else { 0 };
        let at = (wait > 0).then(|| Instant::now() + Duration::from_nanos(wait as u64));
        coder.release(n, show.map(|_| Moment { at, time }));
        Ok((info, now + wait))
    }

    /// The memory for an input.
    pub fn input(&self, n: usize) -> Done<Option<Place>> {
        self.coder()?;
        let mut s = self.state.lock();
        let size = s.input_size;
        Ok(s.inputs.get_mut(n).map(|memory| {
            memory.grow(size);
            memory.place()
        }))
    }

    /// The memory of an output, with what is in it. `None` when the picture goes to the screen.
    pub fn output(&self, n: usize) -> Done<Option<(Place, Info)>> {
        self.coder()?;
        let s = self.state.lock();
        Ok(s.outputs.get(n).filter(|_| s.show.is_none()).map(|memory| (memory.place(), s.infos[n])))
    }

    /// The memory of all inputs or outputs, for apps that keep the list.
    pub fn all(&self, input: bool) -> Done<Vec<Place>> {
        self.asked()?;
        let mut s = self.state.lock();
        if input {
            let size = s.input_size;
            s.inputs.iter_mut().for_each(|memory| memory.grow(size));
            return Ok(s.inputs.iter().map(Memory::place).collect());
        }
        if s.show.is_none() {
            // Room for a second of sound, or for one more kind of picture than now.
            let usual = if self.entry.codec.is_sound() { 128 << 10 } else { 0 };
            let least = s.waiting.map_or(0, |w| w.1.size).max(usual);
            s.outputs.iter_mut().for_each(|memory| memory.grow(least));
        }
        s.shares_outputs = true;
        Ok(s.outputs.iter().map(Memory::place).collect())
    }

    /// A surface whose pictures the codec encodes, between `configure` and `start`.
    pub fn input_surface(self: &Arc<Self>, vm: &Vm) -> Done<Target> {
        let mut s = self.state.lock();
        if s.phase != Phase::Configured || !self.entry.encoder || self.entry.codec.is_sound() {
            return Err(Trouble::State);
        }
        let size = |name: &str| s.format.get_int(name).unwrap_or(0);
        let (width, height) = (size("width"), size("height"));
        let layer = Layer::new(vm, width, height);
        layer.format.store(PRIVATE, Ordering::Relaxed);
        let target = Target::new(vm, &layer).ok_or(Trouble::State)?;
        let (own, clock) = (Arc::downgrade(self), vm.os().clone());
        *layer.taker.lock() = Some(Arc::new(move |frame| {
            let Some(own) = own.upgrade() else { return };
            let time = frame.time().unwrap_or_else(|| clock.monotonic_nanos()) / 1000;
            let picture = to_planar(&frame, width.max(0) as usize, height.max(0) as usize);
            // The lock of a start: this comes before it, and waits there, or after it.
            let starting = own.starting.lock();
            let coder = {
                let mut s = own.state.lock();
                if s.phase == Phase::Configured {
                    s.early = Some((picture, time));
                    return;
                }
                // What comes after the end is for nobody.
                let Some(coder) = s.coder.clone().filter(|_| s.phase == Phase::Running) else { return };
                coder
            };
            drop(starting);
            coder.draw(picture, time);
        }));
        s.surface = Some(target.clone());
        Ok(target)
    }

    /// The end of what comes from the surface.
    pub fn end_input(&self) -> Done {
        let coder = self.coder()?;
        if self.state.lock().surface.is_none() {
            return Err(Trouble::State);
        }
        coder.draw(Vec::new(), 0);
        Ok(())
    }

    /// Makes the next picture of an encoder one that stands for itself.
    pub fn ask_for_key(&self) -> Done {
        self.coder()?.ask_for_key();
        Ok(())
    }

    /// Another screen for the pictures.
    pub fn set_window(&self, target: Target, turned: u32) -> Done {
        let coder = self.coder()?;
        let is_screen = !target.is_off_screen();
        let show = screen::show_on(target, turned);
        let mut s = self.state.lock();
        (s.show, s.is_screen) = (Some(show.clone()), is_screen);
        drop(s);
        coder.set_screen(show);
        Ok(())
    }

    /// What the app has asked for.
    pub fn wishes(&self) -> Done<Format> {
        let s = self.state.lock();
        if s.phase == Phase::New { Err(Trouble::State) } else { Ok(s.format.clone()) }
    }

    /// The format of what comes out.
    pub fn format(&self) -> Done<Format> {
        let wishes = self.wishes()?;
        let coder = self.state.lock().coder.clone();
        let (form, config) = coder.map(|c| (c.form(), c.config())).unwrap_or_default();
        Ok(output_format(&wishes, form, config))
    }

    /// The same as [`picture_form`](Self::picture_form) for the pictures that go into an encoder.
    pub fn input_form(&self) -> Done<Option<(usize, usize, bool)>> {
        self.coder()?;
        let f = &self.state.lock().format;
        let size = |name: &str| f.get_int(name).and_then(|n| usize::try_from(n).ok());
        let pictures = self.entry.encoder && !self.entry.codec.is_sound();
        let form = size("width").zip(size("height")).filter(|_| pictures);
        Ok(form.map(|(w, h)| (w, h, f.get_int("color-format") == Some(MIXED))))
    }

    /// Width and height of the pictures, and whether the two parts of the color are mixed.
    pub fn picture_form(&self) -> Done<Option<(usize, usize, bool)>> {
        let coder = self.coder()?;
        let mixed = self.state.lock().format.get_int("color-format") == Some(MIXED);
        Ok(match coder.form() {
            Some(Form::Pictures { width, height, .. }) => Some((width, height, mixed)),
            _ => None,
        })
    }
}

/// What an encoder makes for the wishes of the app.
fn encode(f: &Format, codec: Codec) -> Encode {
    let number = |name: &str| f.get_int(name).unwrap_or(0).max(0) as usize;
    let bits = number("bitrate").max(1) as u32;
    if codec.is_sound() {
        return Encode::Sound(bits);
    }
    let real = |name: &str, other: f32| f.get_real(name).unwrap_or(other);
    Encode::Film(Film {
        width: number("width"),
        height: number("height"),
        bits,
        rate: real("frame-rate", 30.0),
        // A number below zero means that only the first picture stands for itself.
        key_every: match real("i-frame-interval", 1.0) {
            n if n < 0.0 => f32::MAX,
            n => n,
        },
    })
}

/// Copies an output into the memory that the app sees. False when it has no room there.
fn fill(s: &mut State, coder: &Coder, n: usize) -> bool {
    if s.show.is_some() {
        return true;
    }
    let Some(bytes) = coder.bytes(n) else { return true };
    if s.outputs[n].0.len() < bytes.len() {
        if s.shares_outputs {
            return false;
        }
        s.outputs[n].grow(bytes.len().next_multiple_of(4096));
    }
    // The app may write there at the same time. The memory is long enough.
    let _ = user::write_bytes(s.outputs[n].place().0, &bytes);
    true
}

/// Prepares the memory for each event before the app hears of it.
fn pass_on(machine: Weak<Machine>, tell: Tell) -> coder::Tell {
    Arc::new(move |event| {
        let Some(m) = machine.upgrade() else { return };
        let news = match event {
            coder::Event::Input(n) => {
                let mut s = m.state.lock();
                if s.surface.is_some() {
                    return;
                }
                let size = s.input_size;
                s.inputs[n].grow(size);
                News::Input(n)
            }
            coder::Event::Output(n, info) => {
                let mut s = m.state.lock();
                s.infos[n] = info;
                if let Some(coder) = s.coder.clone() {
                    fill(&mut s, &coder, n);
                }
                News::Output(n, info)
            }
            coder::Event::Form(form) => {
                let s = m.state.lock();
                let config = s.coder.as_ref().map(|c| c.config()).unwrap_or_default();
                News::Form(output_format(&s.format, Some(form), config))
            }
            coder::Event::Failed(e) => News::Failed(e),
        };
        tell(news);
    })
}

/// The format of what comes out, from the wishes of the app and the form that the decoder has found.
fn output_format(wishes: &Format, form: Option<Form>, config: Vec<Vec<u8>>) -> Format {
    let mut f = Format::default();
    let int = |name: &str| wishes.get_int(name);
    match form {
        Some(Form::Sound { rate, channels }) => {
            f.text("mime", "audio/raw");
            f.int("sample-rate", rate);
            f.int("channel-count", channels);
            f.int("pcm-encoding", if int("pcm-encoding") == Some(PCM_FLOAT) { PCM_FLOAT } else { PCM_16 });
        }
        Some(Form::Pictures { width, height, colors }) => {
            f.text("mime", "video/raw");
            for (name, value) in
                [("width", width), ("height", height), ("stride", width), ("slice-height", height)]
            {
                f.int(name, value);
            }
            for (name, value) in
                [("crop-left", 0), ("crop-top", 0), ("crop-right", width - 1), ("crop-bottom", height - 1)]
            {
                f.int(name, value);
            }
            f.int("color-format", if int("color-format") == Some(MIXED) { MIXED } else { PLANAR });
            f.set_colors(colors);
            if let Some(turned) = int("rotation-degrees") {
                f.int("rotation-degrees", turned);
            }
        }
        Some(Form::Packets { rate, channels }) => {
            // What the app has asked for, and what a decoder needs.
            f = wishes.clone();
            f.int("sample-rate", rate);
            f.int("channel-count", channels);
            for (n, part) in config.into_iter().enumerate() {
                f.set(&format!("csd-{n}"), Value::Bytes(part));
            }
        }
        Some(Form::Film { width, height }) => {
            f = wishes.clone();
            f.int("width", width);
            f.int("height", height);
            for (n, part) in config.into_iter().enumerate() {
                f.set(&format!("csd-{n}"), Value::Bytes(part));
            }
        }
        None => {
            let sound = wishes.get_text("mime").is_some_and(|m| m.starts_with("audio/"));
            f.text("mime", if sound { "audio/raw" } else { "video/raw" });
            for name in ["sample-rate", "channel-count", "width", "height"] {
                if let Some(v) = int(name) {
                    f.int(name, v);
                }
            }
            if sound {
                f.int(
                    "pcm-encoding",
                    if int("pcm-encoding") == Some(PCM_FLOAT) { PCM_FLOAT } else { PCM_16 },
                );
            }
        }
    }
    f
}
