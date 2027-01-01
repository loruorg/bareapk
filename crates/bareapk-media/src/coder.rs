//! A decoder or encoder that works beside its owner: packets go in through numbered places, and sound or pictures come out in
//! the same way, or the other way round. This is what `MediaCodec` is.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex, MutexGuard};

use crate::codec::film::{Film, PictureEncoder};
use crate::codec::{
    BadMedia, Codec, Colors, Pcm, Picture, PictureDecoder, Result, SoundDecoder, SoundEncoder,
    picture_decoder, sound_decoder, sound_encoder,
};
use crate::pcm::Sample;
use crate::player::Show;

/// Flags of a packet and of an output, with the numbers that Android has for them.
pub mod flag {
    pub const KEY: u32 = 1;
    /// Not a packet, but something that the decoder must see before the first one.
    pub const CONFIG: u32 = 2;
    pub const END: u32 = 4;
}

const INPUTS: usize = 8;
const SOUNDS: usize = 8;
const PICTURES: usize = 4;
const STACK: usize = 8 << 20;

/// How the planes of a picture lie in one buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// Brightness, blue, red.
    Planar,
    /// Brightness, then blue and red by turns.
    Mixed,
}

/// What an encoder makes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Encode {
    /// Sound with this many bits in a second.
    Sound(u32),
    Film(Film),
}

pub struct Setup {
    pub codec: Codec,
    /// Set when sound or pictures go in and packets come out.
    pub encode: Option<Encode>,
    /// What the decoder must see first.
    pub config: Vec<Vec<u8>>,
    pub rate: u32,
    pub channels: usize,
    /// Frames of sound at the start and at the end that are taken away.
    pub delay: usize,
    pub padding: usize,
    /// How samples come out, or how they go in.
    pub sample: Sample,
    pub layout: Layout,
    /// Where pictures go. Without it they come out as bytes.
    pub show: Option<Show>,
    /// Hears about free places and outputs. Without it the owner asks.
    pub tell: Option<Tell>,
}

pub type Tell = Arc<dyn Fn(Event) + Send + Sync>;

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// A place for a packet is free.
    Input(usize),
    Output(usize, Info),
    /// The outputs that follow have this form.
    Form(Form),
    Failed(BadMedia),
}

/// What outputs are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    Sound {
        rate: u32,
        channels: usize,
    },
    Pictures {
        width: usize,
        height: usize,
        colors: Colors,
    },
    /// Compressed sound.
    Packets {
        rate: u32,
        channels: usize,
    },
    /// Compressed pictures.
    Film {
        width: usize,
        height: usize,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Info {
    pub size: usize,
    /// In microseconds.
    pub time: i64,
    pub flags: u32,
}

/// The answer to a question for an output.
#[derive(Clone, Debug, PartialEq)]
pub enum Taken {
    Output(usize, Info),
    Form(Form),
    /// The time was over.
    Nothing,
}

/// When a picture goes to its surface.
#[derive(Clone, Copy, Default, Debug)]
pub struct Moment {
    /// At once without one.
    pub at: Option<Instant>,
    /// The time in nanoseconds that the surface gets with it. Without one it is that of the film.
    pub time: Option<i64>,
}

struct Packet {
    /// `None` for a picture that came from a surface.
    place: Option<usize>,
    data: Vec<u8>,
    time: i64,
    flags: u32,
}

enum Content {
    Sound(Arc<Vec<u8>>),
    Picture(Picture),
    /// The end of the stream.
    Nothing,
}

enum Next {
    Form(Form),
    Output(usize),
}

#[derive(Default)]
struct State {
    running: bool,
    failed: Option<BadMedia>,
    /// Places that the owner can take.
    free: VecDeque<usize>,
    packets: VecDeque<Packet>,
    outputs: Vec<Option<(Info, Content)>>,
    ready: VecDeque<Next>,
    form: Option<Form>,
    /// What a decoder must see before the packets of an encoder.
    config: Vec<Vec<u8>>,
    /// The owner has given the last packet. No place is offered from then on.
    ended: bool,
    /// Counts the flushes. What the thread makes from older packets is thrown away.
    era: u64,
    /// The next picture that is encoded must stand for itself.
    wants_key: bool,
    /// Pictures that are shown at a later moment.
    later: VecDeque<(Instant, Picture, i64)>,
    has_screen_thread: bool,
    show: Option<Show>,
}

struct Shared {
    setup: Setup,
    state: Mutex<State>,
    changed: Condvar,
}

pub struct Coder(Arc<Shared>);

impl Coder {
    /// Starts the thread that decodes.
    pub fn start(setup: Setup) -> Result<Coder> {
        // An error in the setup shows here, and not later in the thread.
        let work = Work::new(&setup)?;
        let config = match &work {
            Work::Encoder { encoder, .. } => encoder.config(),
            Work::Film { encoder, .. } => encoder.config(),
            Work::Sound { .. } | Work::Pictures { .. } => Vec::new(),
        };
        let places = if setup.codec.is_sound() { SOUNDS } else { PICTURES };
        let state = State {
            running: true,
            free: (0..INPUTS).collect(),
            outputs: (0..places).map(|_| None).collect(),
            show: setup.show.clone(),
            config,
            ..State::default()
        };
        let shared = Arc::new(Shared { setup, state: Mutex::new(state), changed: Condvar::new() });
        let own = shared.clone();
        std::thread::Builder::new()
            .name("codec".into())
            .stack_size(STACK)
            .spawn(move || own.run(work))
            .map_err(|e| BadMedia(format!("the computer has no thread for the decoder: {e}")))?;
        if let Some(tell) = &shared.setup.tell {
            (0..INPUTS).for_each(|n| tell(Event::Input(n)));
            shared.state.lock().free.clear();
        }
        Ok(Coder(shared))
    }

    /// Takes a free place for a packet. `None` when the time is over.
    pub fn input(&self, wait: Option<Duration>) -> Result<Option<usize>> {
        self.0.wait(wait, |s| s.free.pop_front())
    }

    /// Gives a packet to a place that the owner has. An end can come alone or with the last packet. What comes after it is for
    /// nobody until a flush, because owners that are told of free places often give the end to each of them.
    pub fn queue(&self, place: usize, data: Vec<u8>, time: i64, flags: u32) {
        let mut s = self.0.state.lock();
        if s.ended {
            return;
        }
        s.ended = flags & flag::END != 0;
        s.packets.push_back(Packet { place: Some(place), data, time, flags });
        drop(s);
        self.0.changed.notify_all();
    }

    /// Gives a picture that was drawn on a surface to an encoder: brightness, blue and red without gaps. An empty one is the
    /// end. Whoever draws waits when the encoder is behind.
    pub fn draw(&self, picture: Vec<u8>, time: i64) {
        const AHEAD: usize = 3;
        let mut s = self.0.state.lock();
        while s.packets.len() >= AHEAD && s.running && s.failed.is_none() {
            self.0.changed.wait(&mut s);
        }
        let flags = if picture.is_empty() { flag::END } else { 0 };
        s.packets.push_back(Packet { place: None, data: picture, time, flags });
        drop(s);
        self.0.changed.notify_all();
    }

    pub fn output(&self, wait: Option<Duration>) -> Result<Taken> {
        let next = self.0.wait(wait, |s| s.ready.pop_front().map(|n| (s.info_of(&n), n)))?;
        Ok(match next {
            Some((_, Next::Form(f))) => Taken::Form(f),
            Some((info, Next::Output(n))) => Taken::Output(n, info),
            None => Taken::Nothing,
        })
    }

    /// The bytes of an output. `None` when the place is empty or its picture goes to a screen.
    pub fn bytes(&self, place: usize) -> Option<Arc<Vec<u8>>> {
        let mut s = self.0.state.lock();
        let (_, content) = s.outputs.get_mut(place)?.as_mut()?;
        if let Content::Picture(p) = content {
            let data = match self.0.setup.layout {
                Layout::Planar => p.to_planar(),
                Layout::Mixed => mixed(p),
            };
            *content = Content::Sound(Arc::new(data));
        }
        match content {
            Content::Sound(b) => Some(b.clone()),
            _ => None,
        }
    }

    /// Gives an output back. Its picture is shown when `show` says when.
    pub fn release(&self, place: usize, show: Option<Moment>) {
        let mut s = self.0.state.lock();
        let Some((_, content)) = s.outputs.get_mut(place).and_then(Option::take) else { return };
        let picture = match content {
            Content::Picture(p) => show.zip(s.show.clone()).map(|(moment, show)| (moment, show, p)),
            _ => None,
        };
        let mut now = None;
        if let Some((moment, show, p)) = picture {
            let time = moment.time.unwrap_or(p.time.saturating_mul(1000));
            match moment.at.filter(|t| *t > Instant::now() + Duration::from_millis(1)) {
                Some(at) => self.0.show_later(&mut s, at, p, time),
                None => now = Some((show, p, time)),
            }
        }
        drop(s);
        self.0.changed.notify_all();
        if let Some((show, p, time)) = now {
            show(p, Some(time));
        }
    }

    /// Forgets all packets and outputs. All places are free then, and nobody hears about it.
    pub fn flush(&self) {
        let mut s = self.0.state.lock();
        s.era += 1;
        s.ended = false;
        s.packets.clear();
        s.ready.clear();
        s.outputs.iter_mut().for_each(|o| *o = None);
        s.later.clear();
        s.free = (0..INPUTS).collect();
        drop(s);
        self.0.changed.notify_all();
    }

    /// Tells about all free places again, after a flush of an owner that waits to be told.
    pub fn go_on(&self) {
        if let Some(tell) = &self.0.setup.tell {
            let free = std::mem::take(&mut self.0.state.lock().free);
            free.into_iter().for_each(|n| tell(Event::Input(n)));
        }
    }

    /// The form of the last output that was made.
    pub fn form(&self) -> Option<Form> {
        self.0.state.lock().form
    }

    /// What a decoder must see before the packets of this encoder.
    pub fn config(&self) -> Vec<Vec<u8>> {
        self.0.state.lock().config.clone()
    }

    /// Makes the next picture of an encoder one that stands for itself.
    pub fn ask_for_key(&self) {
        self.0.state.lock().wants_key = true;
    }

    pub fn set_screen(&self, show: Show) {
        self.0.state.lock().show = Some(show);
    }
}

impl Coder {
    /// Ends the work. Whoever waits comes back.
    pub fn stop(&self) {
        self.0.state.lock().running = false;
        self.0.changed.notify_all();
    }
}

impl Drop for Coder {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The opposite of [`mixed`]. `light` is the number of pixels.
fn separate(p: &[u8], light: usize) -> Vec<u8> {
    let color = p.get(light..).unwrap_or_default().as_chunks::<2>().0;
    let part = |n: usize| color.iter().map(move |c| c[n]);
    p.iter().take(light).copied().chain(part(0)).chain(part(1)).collect()
}

/// The planes with blue and red by turns.
fn mixed(p: &Picture) -> Vec<u8> {
    let mut out = p.to_planar();
    let (light, half) = (p.width * p.height, p.width.div_ceil(2) * p.height.div_ceil(2));
    let color: Vec<u8> = (0..half).flat_map(|n| [out[light + n], out[light + half + n]]).collect();
    out.truncate(light);
    out.extend(color);
    out
}

impl State {
    fn info_of(&self, next: &Next) -> Info {
        match next {
            Next::Output(n) => self.outputs.get(*n).and_then(|o| o.as_ref()).map(|o| o.0).unwrap_or_default(),
            Next::Form(_) => Info::default(),
        }
    }
}

/// The thread has nothing more to do.
struct Over;

impl Shared {
    fn wait<T>(
        &self,
        wait: Option<Duration>,
        mut f: impl FnMut(&mut State) -> Option<T>,
    ) -> Result<Option<T>> {
        let end = wait.and_then(|w| Instant::now().checked_add(w));
        let mut s = self.state.lock();
        loop {
            if let Some(e) = &s.failed {
                return Err(e.clone());
            }
            if let Some(found) = f(&mut s) {
                return Ok(Some(found));
            }
            if !s.running {
                return Ok(None);
            }
            match end {
                Some(end) if self.changed.wait_until(&mut s, end).timed_out() => {
                    return Ok(f(&mut s));
                }
                Some(_) => {}
                None => self.changed.wait(&mut s),
            }
        }
    }

    fn show_later(self: &Arc<Self>, s: &mut State, at: Instant, p: Picture, time: i64) {
        s.later.push_back((at, p, time));
        if !s.has_screen_thread {
            let own = self.clone();
            let thread = std::thread::Builder::new().name("codec screen".into());
            s.has_screen_thread = thread.spawn(move || own.run_screen()).is_ok();
        }
    }

    fn run_screen(&self) {
        let mut s = self.state.lock();
        while s.running {
            let Some((at, ..)) = s.later.front() else {
                self.changed.wait(&mut s);
                continue;
            };
            let at = *at;
            if at > Instant::now() {
                self.changed.wait_until(&mut s, at);
                continue;
            }
            let (picture, show) = (s.later.pop_front(), s.show.clone());
            if let Some(((_, p, time), show)) = picture.zip(show) {
                MutexGuard::unlocked(&mut s, || show(p, Some(time)));
            }
        }
    }

    fn run(&self, mut work: Work) {
        let mut known = 0;
        loop {
            let packet = {
                let mut s = self.state.lock();
                loop {
                    if !s.running {
                        return;
                    }
                    if s.era != known {
                        known = s.era;
                        drop(s);
                        // A decoder that cannot begin again has begun once already.
                        if let Ok(new) = Work::new(&self.setup) {
                            work = new;
                        }
                        s = self.state.lock();
                        continue;
                    }
                    if let Some(p) = s.packets.pop_front() {
                        break p;
                    }
                    self.changed.wait(&mut s);
                }
            };
            let place = packet.place;
            if let Work::Film { encoder, .. } = &mut work
                && std::mem::take(&mut self.state.lock().wants_key)
            {
                encoder.ask_for_key();
            }
            let result =
                work.take(&self.setup, packet, |info, content, form| self.give(known, info, content, form));
            match result {
                Ok(Ok(())) => {}
                Ok(Err(Over)) => {}
                Err(e) => {
                    self.state.lock().failed = Some(e.clone());
                    self.changed.notify_all();
                    if let Some(tell) = &self.setup.tell {
                        tell(Event::Failed(e));
                    }
                    return;
                }
            }
            let mut s = self.state.lock();
            if let Some(place) = place.filter(|_| s.era == known && !s.ended) {
                match &self.setup.tell {
                    Some(tell) => MutexGuard::unlocked(&mut s, || tell(Event::Input(place))),
                    None => s.free.push_back(place),
                }
            }
            drop(s);
            self.changed.notify_all();
        }
    }

    /// Puts an output into a free place, and waits until there is one.
    fn give(
        &self,
        era: u64,
        info: Info,
        content: Content,
        form: Option<Form>,
    ) -> std::result::Result<(), Over> {
        let mut s = self.state.lock();
        let place = loop {
            if !s.running || s.era != era {
                return Err(Over);
            }
            if let Some(n) = s.outputs.iter().position(Option::is_none) {
                break n;
            }
            self.changed.wait(&mut s);
        };
        let new = form.filter(|f| s.form != Some(*f));
        if let Some(f) = new {
            s.form = Some(f);
        }
        s.outputs[place] = Some((info, content));
        if let Some(tell) = &self.setup.tell {
            drop(s);
            if let Some(f) = new {
                tell(Event::Form(f));
            }
            tell(Event::Output(place, info));
        } else {
            s.ready.extend(new.map(Next::Form));
            s.ready.push_back(Next::Output(place));
            drop(s);
            self.changed.notify_all();
        }
        Ok(())
    }
}

/// The decoder, which only the thread has.
enum Work {
    Sound {
        decoder: Option<Box<dyn SoundDecoder>>,
        config: Vec<Vec<u8>>,
        skip: usize,
        /// Samples that can be the padding at the end.
        held: Vec<f32>,
        /// The time of the first sample in `held`.
        held_time: Option<i64>,
        last: i64,
    },
    Pictures {
        decoder: Box<dyn PictureDecoder>,
        errors: usize,
        last: i64,
    },
    Encoder {
        encoder: Box<dyn SoundEncoder>,
        /// The time of the first sound, and the frames that have come out since then.
        start: Option<i64>,
        frames: u64,
        told: bool,
    },
    Film {
        encoder: Box<PictureEncoder>,
        told: bool,
        last: i64,
    },
}

impl Work {
    fn new(setup: &Setup) -> Result<Work> {
        match setup.encode {
            Some(Encode::Sound(bits)) => {
                let encoder = sound_encoder(setup.codec, setup.rate, setup.channels, bits)?;
                return Ok(Work::Encoder { encoder, start: None, frames: 0, told: false });
            }
            Some(Encode::Film(film)) => {
                let encoder = Box::new(PictureEncoder::new(setup.codec, film)?);
                return Ok(Work::Film { encoder, told: false, last: 0 });
            }
            None => (),
        }
        if setup.codec.is_sound() {
            let decoder = sound_decoder(setup.codec, &setup.config, setup.rate, setup.channels);
            // The headers can also come with the first packets.
            let decoder = if setup.config.is_empty() { decoder.ok() } else { Some(decoder?) };
            let config = setup.config.clone();
            return Ok(Work::Sound {
                decoder,
                config,
                skip: setup.delay,
                held: vec![],
                held_time: None,
                last: 0,
            });
        }
        let mut decoder = picture_decoder(setup.codec)?;
        if setup.codec != Codec::Av1 {
            for part in &setup.config {
                decoder.decode(part, 0, &mut Vec::new())?;
            }
        }
        Ok(Work::Pictures { decoder, errors: 0, last: 0 })
    }

    fn take(
        &mut self,
        setup: &Setup,
        packet: Packet,
        mut give: impl FnMut(Info, Content, Option<Form>) -> std::result::Result<(), Over>,
    ) -> Result<std::result::Result<(), Over>> {
        let end = packet.flags & flag::END != 0;
        match self {
            Work::Sound { decoder, config, skip, held, held_time, last } => {
                if packet.flags & flag::CONFIG != 0 {
                    config.push(packet.data);
                    *decoder = sound_decoder(setup.codec, config, setup.rate, setup.channels).ok();
                    return Ok(Ok(()));
                }
                let mut pcm = Pcm::default();
                if !packet.data.is_empty() {
                    let decoder =
                        decoder.as_mut().ok_or_else(|| BadMedia::new("sound without its headers"))?;
                    decoder.decode(&packet.data, &mut pcm)?;
                    *last = packet.time;
                }
                let form =
                    (pcm.channels > 0).then_some(Form::Sound { rate: pcm.rate, channels: pcm.channels });
                if let Some(Form::Sound { channels, .. }) = form {
                    let cut = (*skip * channels).min(pcm.samples.len());
                    *skip -= cut / channels;
                    let mut samples = pcm.samples.split_off(cut);
                    let mut time = packet.time;
                    if setup.padding > 0 {
                        let start = held_time.replace(packet.time);
                        time = start.filter(|_| !held.is_empty()).unwrap_or(time);
                        held.append(&mut samples);
                        let keep = (setup.padding * channels).min(held.len());
                        samples = held.drain(..held.len() - keep).collect();
                    }
                    if !samples.is_empty() {
                        let mut data = Vec::with_capacity(samples.len() * setup.sample.size());
                        samples.iter().for_each(|v| setup.sample.write(*v, &mut data));
                        let info = Info { size: data.len(), time, flags: 0 };
                        if give(info, Content::Sound(Arc::new(data)), form).is_err() {
                            return Ok(Err(Over));
                        }
                    }
                }
                if end {
                    held.clear();
                    return Ok(give(
                        Info { size: 0, time: packet.time.max(*last), flags: flag::END },
                        Content::Nothing,
                        None,
                    ));
                }
            }
            Work::Encoder { encoder, start, frames, told } => {
                let mut coded = VecDeque::new();
                let size = setup.sample.size();
                let samples: Vec<f32> =
                    packet.data.chunks_exact(size).map(|b| setup.sample.read(b)).collect();
                if !samples.is_empty() {
                    start.get_or_insert(packet.time);
                    encoder.encode(&samples, &mut coded)?;
                }
                if end {
                    encoder.finish(&mut coded)?;
                }
                let start = start.unwrap_or(packet.time);
                let rate = u64::from(setup.rate.max(1));
                let time = |frames: u64| start + (u128::from(frames) * 1_000_000 / u128::from(rate)) as i64;
                let form = Form::Packets { rate: setup.rate, channels: setup.channels };
                if !coded.is_empty()
                    && !std::mem::replace(told, true)
                    && let Some(first) = encoder.config().into_iter().next()
                {
                    let info = Info { size: first.len(), time: start, flags: flag::CONFIG };
                    if give(info, Content::Sound(Arc::new(first)), Some(form)).is_err() {
                        return Ok(Err(Over));
                    }
                }
                for c in coded {
                    let info = Info { size: c.data.len(), time: time(*frames), flags: flag::KEY };
                    *frames += c.frames as u64;
                    if give(info, Content::Sound(Arc::new(c.data)), Some(form)).is_err() {
                        return Ok(Err(Over));
                    }
                }
                if end {
                    let info = Info { size: 0, time: time(*frames), flags: flag::END };
                    return Ok(give(info, Content::Nothing, None));
                }
            }
            Work::Film { encoder, told, last } => {
                let (film, headers) = (*encoder.film(), encoder.config());
                let form = Some(Form::Film { width: film.width, height: film.height });
                if !packet.data.is_empty() {
                    let planar = setup.layout == Layout::Planar || packet.place.is_none();
                    let picture =
                        if planar { packet.data } else { separate(&packet.data, film.width * film.height) };
                    let drawn = encoder.encode(&picture)?;
                    *last = packet.time;
                    if !std::mem::replace(told, true) {
                        let first = headers.concat();
                        let info = Info { size: first.len(), time: packet.time, flags: flag::CONFIG };
                        if give(info, Content::Sound(Arc::new(first)), form).is_err() {
                            return Ok(Err(Over));
                        }
                    }
                    let flags = if drawn.key { flag::KEY } else { 0 };
                    let info = Info { size: drawn.data.len(), time: packet.time, flags };
                    if give(info, Content::Sound(Arc::new(drawn.data)), form).is_err() {
                        return Ok(Err(Over));
                    }
                }
                if end {
                    let info = Info { size: 0, time: packet.time.max(*last), flags: flag::END };
                    return Ok(give(info, Content::Nothing, None));
                }
            }
            Work::Pictures { decoder, errors, last } => {
                let mut out = Vec::new();
                if !packet.data.is_empty() {
                    match decoder.decode(&packet.data, packet.time, &mut out) {
                        Ok(()) => *errors = 0,
                        Err(e) => {
                            // One damaged picture is not the end of the stream.
                            *errors += 1;
                            if *errors > 20 {
                                return Err(e);
                            }
                            *self = Work::new(setup)?;
                            let Work::Pictures { .. } = self else { return Ok(Ok(())) };
                            return Ok(Ok(()));
                        }
                    }
                    *last = packet.time;
                }
                if end {
                    decoder.finish(&mut out)?;
                }
                for p in out {
                    let form = Form::Pictures { width: p.width, height: p.height, colors: p.colors };
                    let half = p.width.div_ceil(2) * p.height.div_ceil(2);
                    let info = Info { size: p.width * p.height + 2 * half, time: p.time, flags: 0 };
                    if give(info, Content::Picture(p), Some(form)).is_err() {
                        return Ok(Err(Over));
                    }
                }
                if end {
                    let info = Info { size: 0, time: packet.time.max(*last), flags: flag::END };
                    return Ok(give(info, Content::Nothing, None));
                }
            }
        }
        Ok(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(tell: Option<Tell>) -> Setup {
        Setup {
            codec: Codec::Pcm(Sample::I16),
            encode: None,
            config: vec![],
            rate: 8000,
            channels: 1,
            delay: 2,
            padding: 3,
            sample: Sample::I16,
            layout: Layout::Planar,
            show: None,
            tell,
        }
    }

    fn bytes(v: impl IntoIterator<Item = i16>) -> Vec<u8> {
        v.into_iter().flat_map(i16::to_ne_bytes).collect()
    }

    #[test]
    fn packets_go_through() {
        let c = Coder::start(setup(None)).unwrap();
        let wait = Some(Duration::from_secs(5));
        assert_eq!(c.output(Some(Duration::ZERO)), Ok(Taken::Nothing));
        for (n, part) in [0..8, 8..16].into_iter().enumerate() {
            let place = c.input(wait).unwrap().unwrap();
            c.queue(place, bytes(part), n as i64 * 1000, 0);
        }
        let place = c.input(wait).unwrap().unwrap();
        c.queue(place, vec![], 2000, flag::END);
        let form = Form::Sound { rate: 8000, channels: 1 };
        assert_eq!(c.output(wait), Ok(Taken::Form(form)));
        let mut all: Vec<u8> = Vec::new();
        loop {
            let Ok(Taken::Output(n, info)) = c.output(wait) else { panic!("no output") };
            if info.flags & flag::END != 0 {
                break;
            }
            all.extend_from_slice(&c.bytes(n).unwrap());
            c.release(n, None);
        }
        // Without the first two and the last three.
        assert_eq!(all, bytes(2..13));
        assert_eq!(c.form(), Some(form));
    }

    #[test]
    fn a_flush_frees_all_places() {
        let c = Coder::start(setup(None)).unwrap();
        let wait = Some(Duration::from_secs(5));
        while let Some(n) = c.input(Some(Duration::ZERO)).unwrap() {
            c.queue(n, bytes(0..100), 0, 0);
        }
        std::thread::sleep(Duration::from_millis(20));
        c.flush();
        for _ in 0..INPUTS {
            assert!(c.input(wait).unwrap().is_some());
        }
        assert_eq!(c.input(Some(Duration::ZERO)), Ok(None));
        assert_eq!(c.output(Some(Duration::ZERO)), Ok(Taken::Nothing));
    }

    #[test]
    fn sound_becomes_packets() {
        let c =
            Coder::start(Setup { codec: Codec::AmrNb, encode: Some(Encode::Sound(12_200)), ..setup(None) })
                .unwrap();
        let wait = Some(Duration::from_secs(5));
        let place = c.input(wait).unwrap().unwrap();
        c.queue(place, bytes((0..500).map(|n| n * 50 % 9000)), 7000, flag::END);
        assert_eq!(c.output(wait), Ok(Taken::Form(Form::Packets { rate: 8000, channels: 1 })));
        // 500 samples need four packets of 160.
        for n in 0..4 {
            let Ok(Taken::Output(place, info)) = c.output(wait) else { panic!("no output") };
            assert_eq!(info, Info { size: 32, time: 7000 + n * 20_000, flags: flag::KEY });
            c.release(place, None);
        }
        let end = Info { size: 0, time: 87_000, flags: flag::END };
        assert!(matches!(c.output(wait), Ok(Taken::Output(_, i)) if i == end));
    }

    #[test]
    fn pictures_become_packets() {
        let film = Film { width: 32, height: 16, bits: 100_000, rate: 10.0, key_every: 1.0 };
        let encode = Some(Encode::Film(film));
        let mixed = Layout::Mixed;
        let c = Coder::start(Setup { codec: Codec::H264, encode, layout: mixed, ..setup(None) }).unwrap();
        let wait = Some(Duration::from_secs(5));
        assert_eq!(c.config().len(), 2);
        let place = c.input(wait).unwrap().unwrap();
        c.queue(place, [vec![100; 512], [50, 200].repeat(128)].concat(), 7, 0);
        // One picture comes from a surface, and then the end.
        c.draw([vec![100; 512], vec![50; 128], vec![200; 128]].concat(), 9);
        c.draw(vec![], 11);
        assert_eq!(c.output(wait), Ok(Taken::Form(Form::Film { width: 32, height: 16 })));
        let mut seen = vec![];
        let mut decoder = picture_decoder(Codec::H264).unwrap();
        let mut pictures = vec![];
        while let Ok(Taken::Output(n, info)) = c.output(wait) {
            seen.push((info.time, info.flags));
            if let Some(b) = c.bytes(n) {
                decoder.decode(&b, info.time, &mut pictures).unwrap();
            }
            c.release(n, None);
            if info.flags & flag::END != 0 {
                break;
            }
        }
        assert_eq!(seen, [(7, flag::CONFIG), (7, flag::KEY), (9, 0), (11, flag::END)]);
        decoder.finish(&mut pictures).unwrap();
        // Both ways have the same colors.
        for p in &pictures {
            let near =
                |plane: usize, want: u8| p.planes[plane].data.iter().take(16).all(|v| v.abs_diff(want) < 8);
            assert!(near(0, 100) && near(1, 50) && near(2, 200), "{:?}", p.planes[1].data[0]);
        }
        assert_eq!(pictures.len(), 2);
    }

    #[test]
    fn an_owner_can_be_told() {
        let (tell, told) = std::sync::mpsc::channel();
        let tell = Mutex::new(tell);
        let c = Coder::start(setup(Some(Arc::new(move |e| {
            let _ = tell.lock().send(e);
        }))));
        let c = c.unwrap();
        let next = || told.recv_timeout(Duration::from_secs(5)).unwrap();
        for n in 0..INPUTS {
            assert_eq!(next(), Event::Input(n));
        }
        c.queue(5, bytes(0..10), 70, 0);
        assert_eq!(next(), Event::Form(Form::Sound { rate: 8000, channels: 1 }));
        assert_eq!(next(), Event::Output(0, Info { size: 10, time: 70, flags: 0 }));
        assert_eq!(next(), Event::Input(5));
        c.queue(5, vec![], 80, flag::END);
        assert!(matches!(next(), Event::Output(1, Info { size: 0, flags: flag::END, .. })));
        // No place is offered after the end, and there is only one end, until everything starts again.
        c.queue(2, vec![], 90, flag::END);
        c.queue(3, bytes(0..10), 90, 0);
        assert!(told.recv_timeout(Duration::from_millis(100)).is_err());
        c.flush();
        c.go_on();
        assert_eq!(next(), Event::Input(0));
    }
}
