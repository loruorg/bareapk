//! Plays a file: the sound goes to the mixer, and the pictures follow the sound.

mod clock;
mod pictures;
mod sound;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use parking_lot::{Condvar, Mutex, MutexGuard};

use crate::codec::Picture;
use crate::container::{BadMedia, Container, Seek, Source, Tags, Track as Stream, open};
use crate::mixer::{Effects, Mixer, Track};
use clock::Clock;

/// What a player tells its owner, from one of its threads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The first picture is on the screen.
    Shown,
    /// A jump has ended.
    Moved,
    /// Everything was played, and the player stands still.
    Completed,
    /// The player cannot go on.
    Failed(BadMedia),
}

/// Takes pictures at the moment when they are due, with the time in nanoseconds that somebody gave them.
pub type Show = Arc<dyn Fn(Picture, Option<i64>) + Send + Sync>;
pub type Tell = Box<dyn Fn(Event) + Send + Sync>;

/// How a player begins.
pub struct Options {
    /// The volume group of its sound.
    pub group: usize,
    pub tell: Tell,
}

struct State {
    /// The time runs.
    playing: bool,
    looping: bool,
    ended: bool,
    /// Counts the jumps. A thread that knows an older number jumps first.
    jump: u64,
    target: (i64, Seek),
    /// Threads that have not done the last jump yet.
    jumping: usize,
    /// The owner waits for the end of the jump.
    asked: bool,
    /// Threads that have nothing more to play.
    done: usize,
    /// Threads that play a stream.
    threads: usize,
    clock: Clock,
    volume: (f32, f32),
    speed: (f32, f32),
    show: Option<Show>,
    /// One picture is wanted although the time stands still.
    wants_picture: bool,
}

struct Shared {
    file: Mutex<Box<dyn Container>>,
    state: Mutex<State>,
    changed: Condvar,
    /// The stream that is heard. Another one can take its place.
    sound: Option<Mutex<(usize, Stream)>>,
    pictures: Option<(usize, Stream)>,
    /// The track in the mixer, once there is sound.
    track: Mutex<Option<Arc<Track>>>,
    mixer: Arc<dyn AsRef<Mixer> + Send + Sync>,
    group: usize,
    /// The audio session of the track.
    session: AtomicI32,
    /// Where a part of its sound goes too, and how much of it.
    send: Mutex<(Option<Arc<Effects>>, f32)>,
    tell: Tell,
    shown: AtomicBool,
}

/// A file that is ready to play. It ends when it is dropped.
pub struct Player {
    shared: Arc<Shared>,
    /// The file belongs to the threads that read it, and reading can take long.
    streams: Vec<Stream>,
    duration: Option<i64>,
    tags: Tags,
    mime: &'static str,
}

/// A sound decoder and a picture decoder have their numbers on the stack, some of them many.
const STACK: usize = 8 << 20;

impl Player {
    /// Opens a file. This reads its start, which can take long.
    pub fn open(
        source: Arc<dyn Source>,
        mixer: Arc<dyn AsRef<Mixer> + Send + Sync>,
        options: Options,
    ) -> Result<Player, BadMedia> {
        let file = open(source)?;
        let find = |f: fn(&Stream) -> bool| {
            let known = |t: &&(usize, &Stream)| t.1.codec.is_some() && f(t.1);
            let all: Vec<_> = file.tracks().iter().enumerate().collect();
            let first = all.iter().filter(known).find(|t| t.1.is_default).or_else(|| all.iter().find(known));
            first.map(|(n, t)| (*n, (*t).clone()))
        };
        let sound = find(|t| t.sound.is_some());
        let pictures = find(|t| t.picture.is_some());
        if sound.is_none() && pictures.is_none() {
            let kinds: Vec<_> = file.tracks().iter().map(|t| t.mime.as_str()).collect();
            return Err(BadMedia(format!("there is no decoder for {}", kinds.join(", "))));
        }
        let duration = file.tracks().iter().filter_map(|t| t.duration).max();
        let (tags, mime, streams) = (file.tags(), file.mime(), file.tracks().to_vec());
        let state = State {
            playing: false,
            looping: false,
            ended: false,
            jump: 0,
            target: (0, Seek::Before),
            jumping: 0,
            asked: false,
            done: 0,
            threads: 0,
            clock: Clock::default(),
            volume: (1.0, 1.0),
            speed: (1.0, 1.0),
            show: None,
            wants_picture: false,
        };
        let shared = Shared {
            file: Mutex::new(file),
            state: Mutex::new(state),
            changed: Condvar::new(),
            sound: sound.map(Mutex::new),
            pictures,
            track: Mutex::default(),
            mixer,
            group: options.group,
            session: AtomicI32::new(0),
            send: Mutex::default(),
            tell: options.tell,
            shown: AtomicBool::new(false),
        };
        Ok(Player { shared: Arc::new(shared), streams, duration, tags, mime })
    }

    /// In microseconds.
    pub fn duration(&self) -> Option<i64> {
        self.duration
    }

    pub fn tags(&self) -> &Tags {
        &self.tags
    }

    pub fn mime(&self) -> &'static str {
        self.mime
    }

    /// All streams of the file.
    pub fn streams(&self) -> &[Stream] {
        &self.streams
    }

    /// The numbers of the streams that play: sound and pictures.
    pub fn chosen(&self) -> (Option<usize>, Option<usize>) {
        (self.shared.sound.as_ref().map(|s| s.lock().0), self.shared.pictures.as_ref().map(|s| s.0))
    }

    /// Width and height as they are shown, after the turn that the file asks for.
    pub fn size(&self) -> Option<(usize, usize)> {
        let p = self.shared.pictures.as_ref()?.1.picture?;
        Some(if p.rotation % 180 == 90 { (p.height, p.width) } else { (p.width, p.height) })
    }

    /// Starts the threads that play, once.
    fn run(&self, s: &mut State) {
        if s.threads > 0 {
            return;
        }
        let spawn = |name: &str, f: fn(&Shared) -> Result<(), BadMedia>| {
            let shared = self.shared.clone();
            let run = move || {
                if let Err(e) = f(&shared) {
                    shared.fail(e);
                }
            };
            std::thread::Builder::new().name(name.into()).stack_size(STACK).spawn(run).is_ok()
        };
        if self.shared.sound.is_some() && spawn("player sound", sound::run) {
            s.threads += 1;
        }
        if self.shared.pictures.is_some() && spawn("player pictures", pictures::run) {
            s.threads += 1;
        }
        // The first thing that they do is the jump to the start.
        s.jumping = s.threads;
        s.jump += 1;
    }

    pub fn start(&self) {
        let mut s = self.shared.state.lock();
        if s.done > 0 && s.done == s.threads {
            // From the beginning again, unless somebody has jumped.
            self.shared.jump(&mut s, 0, Seek::Before);
        }
        self.run(&mut s);
        s.playing = true;
        if s.jumping == 0 {
            s.clock.start();
            self.shared.with_track(Track::start);
        }
        drop(s);
        self.shared.changed.notify_all();
    }

    pub fn pause(&self) {
        let mut s = self.shared.state.lock();
        s.playing = false;
        let now = self.shared.now(&s);
        s.clock.stop_at(now);
        self.shared.with_track(Track::pause);
        drop(s);
        self.shared.changed.notify_all();
    }

    pub fn is_playing(&self) -> bool {
        self.shared.state.lock().playing
    }

    /// Where the player is, in microseconds.
    pub fn position(&self) -> i64 {
        let s = self.shared.state.lock();
        let now = if s.jumping > 0 { s.target.0 } else { self.shared.now(&s) };
        self.duration.map_or(now, |d| now.min(d)).max(0)
    }

    /// Goes to another time. [`Event::Moved`] tells when it is there.
    pub fn seek(&self, time: i64, how: Seek) {
        let mut s = self.shared.state.lock();
        self.shared.jump(&mut s, self.duration.map_or(time, |d| time.min(d)).max(0), how);
        self.run(&mut s);
        (s.wants_picture, s.asked) = (true, true);
        drop(s);
        self.shared.changed.notify_all();
    }

    /// Plays another stream of sound from here on, such as another language. False when there is no such stream.
    pub fn choose_sound(&self, number: usize) -> bool {
        let known = |s: &Stream| s.sound.is_some() && s.codec.is_some();
        let stream = self.streams.get(number).filter(|s| known(s)).cloned();
        let (Some(stream), Some(sound)) = (stream, &self.shared.sound) else { return false };
        if sound.lock().0 == number {
            return true;
        }
        let now = self.position();
        *sound.lock() = (number, stream);
        let mut s = self.shared.state.lock();
        // Without threads, nothing has read the old one yet.
        if s.threads > 0 {
            self.shared.jump(&mut s, now, Seek::Closest);
            drop(s);
            self.shared.changed.notify_all();
        }
        true
    }

    pub fn set_looping(&self, on: bool) {
        self.shared.state.lock().looping = on;
    }

    pub fn is_looping(&self) -> bool {
        self.shared.state.lock().looping
    }

    pub fn set_volume(&self, left: f32, right: f32) {
        self.shared.state.lock().volume = (left, right);
        self.shared.with_track(|t| t.set_volume(left, right));
    }

    /// The audio session, whose effects change the sound.
    pub fn set_session(&self, session: i32) {
        self.shared.session.store(session, Ordering::Relaxed);
        self.shared.with_track(|t| t.set_session(session));
    }

    /// Sends a part of the sound through other effects, from 0 to 1, and adds what comes back.
    pub fn set_send(&self, to: Option<Arc<Effects>>, level: f32) {
        self.shared.with_track(|t| {
            t.set_send(to.clone());
            t.set_send_level(level);
        });
        *self.shared.send.lock() = (to, level);
    }

    /// How fast and how high it plays.
    pub fn set_speed(&self, speed: f32, pitch: f32) {
        let mut s = self.shared.state.lock();
        s.speed = (speed, pitch);
        s.clock.set_speed(speed);
        self.shared.with_track(|t| t.set_speed(speed, pitch));
    }

    pub fn speed(&self) -> (f32, f32) {
        self.shared.state.lock().speed
    }

    /// Where the pictures go.
    pub fn set_screen(&self, show: Option<Show>) {
        let mut s = self.shared.state.lock();
        s.wants_picture = show.is_some() && self.shared.shown.load(Ordering::Relaxed);
        s.show = show;
        drop(s);
        self.shared.changed.notify_all();
    }

    /// The track of the sound, for changes of the volume over time. `None` before the first start.
    pub fn track(&self) -> Option<Arc<Track>> {
        self.shared.track.lock().clone()
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shared.state.lock().ended = true;
        self.shared.with_track(Track::pause);
        self.shared.changed.notify_all();
    }
}

impl Shared {
    fn with_track(&self, f: impl FnOnce(&Track)) {
        if let Some(t) = &*self.track.lock() {
            f(t);
        }
    }

    /// The time of what is heard or seen now.
    fn now(&self, s: &State) -> i64 {
        let heard = self.track.lock().as_ref().and_then(|t| s.clock.heard(t));
        heard.unwrap_or_else(|| s.clock.now())
    }

    fn jump(&self, s: &mut State, time: i64, how: Seek) {
        s.jump += 1;
        s.target = (time, how);
        (s.jumping, s.done) = (s.threads, 0);
        s.clock.stop();
        s.clock.set(time);
        self.with_track(|t| {
            t.pause();
            t.flush();
        });
    }

    /// Waits until the thread has something to do: `f` says so, or the player has ended, or there is a jump.
    fn wait<'a>(
        &self,
        mut s: MutexGuard<'a, State>,
        known: u64,
        f: impl Fn(&State) -> bool,
    ) -> MutexGuard<'a, State> {
        while !s.ended && s.jump == known && !f(&s) {
            self.changed.wait(&mut s);
        }
        s
    }

    /// A thread has done its part of the last jump. The time runs again when all have.
    fn arrived(&self, known: u64, time: Option<i64>) {
        let mut s = self.state.lock();
        if s.jump != known || s.jumping == 0 {
            return;
        }
        if let Some(t) = time {
            s.clock.set(t);
        }
        s.jumping -= 1;
        let asked = s.jumping == 0 && std::mem::take(&mut s.asked);
        if s.jumping == 0 && s.playing {
            s.clock.start();
            self.with_track(Track::start);
        }
        drop(s);
        self.changed.notify_all();
        if asked {
            (self.tell)(Event::Moved);
        }
    }

    /// A thread has nothing more to play. The last one ends the file, or begins it again.
    fn finished(&self, known: u64) {
        let mut s = self.state.lock();
        if s.jump != known || s.ended {
            return;
        }
        s.done += 1;
        if s.done < s.threads {
            return;
        }
        if s.looping {
            self.jump(&mut s, 0, Seek::Before);
            drop(s);
            self.changed.notify_all();
            return;
        }
        let end = self.now(&s);
        s.playing = false;
        s.clock.stop();
        s.clock.set(end);
        drop(s);
        (self.tell)(Event::Completed);
    }

    fn fail(&self, e: BadMedia) {
        {
            let mut s = self.state.lock();
            if s.ended {
                return;
            }
            (s.ended, s.playing) = (true, false);
            s.clock.stop();
        }
        self.with_track(Track::pause);
        self.changed.notify_all();
        (self.tell)(Event::Failed(e));
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::mpsc::channel;
    use std::time::{Duration, Instant as Now};

    use super::*;
    use crate::codec::{Codec, sound_encoder};
    use crate::container::Sound;
    use crate::container::write::{Output, Sink, Web};

    struct Kept(Arc<Mutex<Vec<u8>>>);

    impl Sink for Kept {
        fn write_at(&mut self, at: u64, data: &[u8]) -> std::io::Result<()> {
            self.0.lock().write_at(at, data)
        }
    }

    /// Two seconds with a stream for each tone.
    fn tones(all: &[f32]) -> Vec<u8> {
        let kept = Arc::new(Mutex::new(Vec::new()));
        let mut file = Web::new(Kept(kept.clone()));
        let mut streams = Vec::new();
        for tone in all {
            let mut encoder = sound_encoder(Codec::Opus, 48_000, 1, 64_000).unwrap();
            let sound = Some(Sound { rate: 48_000, channels: 1, ..Sound::default() });
            let (codec, config) = (Some(Codec::Opus), encoder.config());
            file.add(Stream { codec, config, sound, ..Stream::default() }).unwrap();
            let wave = |n: usize| 0.3 * (std::f32::consts::TAU * tone * n as f32 / 48_000.0).sin();
            let mut packets = VecDeque::new();
            encoder.encode(&(0..96_000).map(wave).collect::<Vec<_>>(), &mut packets).unwrap();
            streams.push(packets);
        }
        for n in 0..streams[0].len() {
            for (track, packets) in streams.iter().enumerate() {
                file.write(track, &packets[n].data, n as i64 * 20_000, true).unwrap();
            }
        }
        Box::new(file).finish().unwrap();
        kept.lock().clone()
    }

    #[test]
    fn another_language_can_be_chosen() {
        let mixer = Arc::new(Mixer::new(false));
        let effects = mixer.effects(7);
        effects.watch(true);
        let (tell, told) = channel();
        let tell = Mutex::new(tell);
        let options = Options { group: 3, tell: Box::new(move |e| tell.lock().send(e).unwrap_or(())) };
        let player = Player::open(Arc::new(tones(&[375.0, 1500.0])), mixer.clone(), options).unwrap();
        player.set_session(7);
        assert_eq!((player.chosen(), player.choose_sound(2)), ((Some(0), None), false));
        player.start();
        // Waves in the last 2048 frames.
        let waves = || effects.last(2048).windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        let wait = |count: usize| {
            let end = Now::now() + Duration::from_secs(10);
            while waves().abs_diff(count) > 1 {
                assert!(Now::now() < end, "{} waves in place of {count}", waves());
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        wait(16);
        let before = player.position();
        assert!(player.choose_sound(1));
        wait(64);
        assert!(player.chosen().0 == Some(1) && player.position() + 100_000 >= before);
        assert!(!told.try_iter().any(|e| matches!(e, Event::Failed(_))));
    }
}
