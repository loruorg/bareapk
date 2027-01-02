//! `android.media.MediaPlayer`: the states that an app can see, over the player.

use std::io;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, OnceLock, Weak};

use bareapk_media::container::{Seek, Source};
use bareapk_media::player::{Event, Options, Player};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown, Vm};
use parking_lot::Mutex;

use super::events::Listener;
use super::outlets::{self, Wish};
use super::source::{Callback, Download, File, headers};
use super::{effect, events, new_number, screen};
use crate::natives::os::parcel;
use crate::natives::view::surface::{self, Target};
use crate::raw::nothing;

/// `MEDIA_AUDIO_ROUTING_CHANGED`.
const OTHER_WAY: i32 = 10_000;
const CLASS: &str = "android/media/MediaPlayer";
const CONTEXT: &str = "mNativeContext";

/// Events of `MediaPlayer`, and the kinds of errors.
const PREPARED: i32 = 1;
const COMPLETED: i32 = 2;
const BUFFERED: i32 = 3;
const SEEK_COMPLETE: i32 = 4;
const VIDEO_SIZE: i32 = 5;
const STARTED: i32 = 6;
const PAUSED: i32 = 7;
const STOPPED: i32 = 8;
const FAILED: i32 = 100;
const INFO: i32 = 200;
const INFO_NEXT: i32 = 2;
const INFO_SHOWN: i32 = 3;
const UNKNOWN_ERROR: i32 = 1;
const UNSUPPORTED: i32 = -1010;
const IO: i32 = -1004;
/// "This is not possible now", as the platform numbers it.
const INVALID: i32 = -38;

/// Questions of `native_invoke`.
const GET_TRACKS: i32 = 1;
const SELECT: i32 = 4;
const DESELECT: i32 = 5;
const GET_SELECTED: i32 = 7;
const USAGE_MEDIA: i32 = 1;
/// `setParameter` with the attributes of the sound.
const ATTRIBUTES: i32 = 1400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Idle,
    Ready,
    Preparing,
    Prepared,
    Started,
    Paused,
    Stopped,
    Complete,
    Error,
}

/// What the app has set before or while there is a player.
struct Wishes {
    volume: (f32, f32),
    looping: bool,
    group: usize,
    session: i32,
    /// The effect that gets a part of the sound, and how much of it.
    send: (i32, f32),
    screen: Option<Target>,
}

struct Inner {
    state: State,
    source: Option<Arc<dyn Source>>,
    player: Option<Arc<Player>>,
    wishes: Wishes,
    next: Option<Weak<Media>>,
    /// Counts the resets, so that an old preparation does not end in a new life.
    life: u64,
}

struct Media {
    me: Weak<Media>,
    vm: Weak<Vm>,
    listener: Arc<Listener>,
    wish: Wish,
    inner: Mutex<Inner>,
}

fn media(env: &Env, this: Ref) -> Result<Arc<Media>, Thrown> {
    let raw = env.field::<i64>(this, CONTEXT)?;
    let peer = Peer::<Arc<Media>>::from_raw(env, raw);
    peer.map(|p| (*p).clone()).ok_or_else(|| env.throw("java/lang/IllegalStateException", ""))
}

impl Media {
    fn tell(&self, what: i32, first: i32, second: i32) {
        if let Some(vm) = self.vm.upgrade() {
            super::mixer(&vm).note_news();
        }
        self.listener.tell(what, first, second);
    }

    /// A call that is not possible now. The app hears it as an event.
    fn refuse(&self) {
        self.inner.lock().state = State::Error;
        self.tell(FAILED, INVALID, 0);
    }

    fn player(&self) -> Option<Arc<Player>> {
        self.inner.lock().player.clone()
    }

    /// What the player reports, on one of its threads.
    fn hear(&self, e: Event, life: u64) {
        let mut inner = self.inner.lock();
        if inner.life != life {
            return;
        }
        match e {
            Event::Moved => {
                drop(inner);
                self.tell(SEEK_COMPLETE, 0, 0);
            }
            Event::Shown => {
                drop(inner);
                self.tell(INFO, INFO_SHOWN, 0);
            }
            Event::Completed => {
                inner.state = State::Complete;
                let next = inner.next.take().and_then(|n| n.upgrade());
                drop(inner);
                // The next one begins without a gap.
                if let Some(next) = next {
                    next.start();
                    next.tell(INFO, INFO_NEXT, 0);
                }
                self.tell(COMPLETED, 0, 0);
            }
            Event::Failed(e) => {
                inner.state = State::Error;
                drop(inner);
                self.log(&e.to_string());
                self.tell(FAILED, UNKNOWN_ERROR, IO);
            }
        }
    }

    fn log(&self, text: &str) {
        if let Some(session) = self.vm.upgrade().and_then(|vm| crate::session::of(&vm)) {
            session.log_error("MediaPlayer", text);
        }
    }

    fn set_source(&self, source: Arc<dyn Source>) -> bool {
        let mut inner = self.inner.lock();
        if !matches!(inner.state, State::Idle | State::Error) {
            return false;
        }
        (inner.source, inner.state) = (Some(source), State::Ready);
        true
    }

    /// Takes the source for a preparation. `None` when this is not the time for one.
    fn begin(&self) -> Option<(Arc<dyn Source>, u64, usize)> {
        let mut inner = self.inner.lock();
        if !matches!(inner.state, State::Ready | State::Stopped) {
            return None;
        }
        let source = inner.source.clone()?;
        inner.state = State::Preparing;
        Some((source, inner.life, inner.wishes.group))
    }

    /// Opens the file, and tells the app about it. The error is the second number of the event.
    fn prepare(&self, source: Arc<dyn Source>, life: u64, group: usize) -> Result<(), i32> {
        let Some(vm) = self.vm.upgrade() else { return Err(IO) };
        let me = self.me.clone();
        let tell = Box::new(move |e| {
            if let Some(me) = me.upgrade() {
                me.hear(e, life);
            }
        });
        let player = Player::open(source, super::mixer(&vm), Options { group, tell }).map_err(|e| {
            self.log(&e.to_string());
            UNSUPPORTED
        });
        let mut inner = self.inner.lock();
        if inner.life != life {
            return Ok(());
        }
        let player = match player {
            Ok(p) => Arc::new(p),
            Err(e) => {
                inner.state = State::Error;
                return Err(e);
            }
        };
        player.set_volume(inner.wishes.volume.0, inner.wishes.volume.1);
        player.set_looping(inner.wishes.looping);
        player.set_session(inner.wishes.session);
        player.set_send(effect::send(&vm, inner.wishes.send.0), inner.wishes.send.1);
        player.set_screen(inner.wishes.screen.clone().map(|t| screen::show_on(t, turned(&player))));
        let size = player.size();
        (inner.player, inner.state) = (Some(player), State::Prepared);
        drop(inner);
        if let Some((width, height)) = size {
            self.tell(VIDEO_SIZE, width as i32, height as i32);
        }
        self.tell(PREPARED, 0, 0);
        Ok(())
    }

    fn start(&self) {
        let mut inner = self.inner.lock();
        match (inner.state, inner.player.clone()) {
            (State::Started, _) => {}
            (State::Prepared | State::Paused | State::Complete, Some(player)) => {
                inner.state = State::Started;
                drop(inner);
                player.start();
                self.tell(STARTED, 0, 0);
            }
            _ => {
                drop(inner);
                self.refuse();
            }
        }
    }

    fn pause(&self) {
        let mut inner = self.inner.lock();
        match (inner.state, inner.player.clone()) {
            (State::Paused | State::Complete, _) => {}
            (State::Started, Some(player)) => {
                inner.state = State::Paused;
                drop(inner);
                player.pause();
                self.tell(PAUSED, 0, 0);
            }
            _ => {
                drop(inner);
                self.refuse();
            }
        }
    }

    fn stop(&self) {
        let mut inner = self.inner.lock();
        match inner.state {
            State::Stopped => {}
            State::Started | State::Prepared | State::Paused | State::Complete => {
                inner.state = State::Stopped;
                inner.life += 1;
                let player = inner.player.take();
                drop(inner);
                drop(player);
                self.tell(STOPPED, 0, 0);
            }
            _ => {
                drop(inner);
                self.refuse();
            }
        }
    }

    fn reset(&self) {
        let (player, source) = {
            let mut inner = self.inner.lock();
            (inner.state, inner.next) = (State::Idle, None);
            inner.life += 1;
            (inner.wishes.looping, inner.wishes.volume) = (false, (1.0, 1.0));
            (inner.player.take(), inner.source.take())
        };
        // Closing them can call Java code.
        drop((player, source));
    }

    fn set_screen(&self, target: Option<Target>) {
        let mut inner = self.inner.lock();
        if let Some(player) = &inner.player {
            player.set_screen(target.clone().map(|t| screen::show_on(t, turned(player))));
        }
        inner.wishes.screen = target;
    }
}

/// Degrees by which the pictures of a file are turned.
fn turned(player: &Player) -> u32 {
    let streams = player.streams();
    player.chosen().1.and_then(|n| streams[n].picture).map_or(0, |p| p.rotation)
}

/// Changes where a part of the sound goes.
fn send(env: &Env, this: Ref, f: impl FnOnce(&mut (i32, f32))) -> Result<(), Thrown> {
    let media = media(env, this)?;
    let mut inner = media.inner.lock();
    f(&mut inner.wishes.send);
    if let Some(player) = &inner.player {
        player.set_send(effect::send(env.vm(), inner.wishes.send.0), inner.wishes.send.1);
    }
    Ok(())
}

fn set_up(env: &Env, this: Ref, weak: Ref, _source: Ref, session: i32) -> Result<(), Thrown> {
    let session = if session > 0 { session } else { new_number(env.vm()) };
    let group = super::stream_for(USAGE_MEDIA) as usize;
    let wishes = Wishes { volume: (1.0, 1.0), looping: false, group, session, send: (0, 0.0), screen: None };
    let inner = Inner { state: State::Idle, source: None, player: None, wishes, next: None, life: 0 };
    let media = Arc::new_cyclic(|me| Media {
        me: me.clone(),
        vm: Arc::downgrade(env.vm()),
        listener: Arc::new(Listener::new(env, CLASS, weak)),
        wish: Wish::default(),
        inner: Mutex::new(inner),
    });
    env.set_field(this, CONTEXT, Peer::new(env, media).raw())
}

fn release(env: &Env, this: Ref) -> Result<(), Thrown> {
    let raw = env.field::<i64>(this, CONTEXT)?;
    if let Some(peer) = Peer::<Arc<Media>>::from_raw(env, raw) {
        env.set_field(this, CONTEXT, 0i64)?;
        let media = (*peer).clone();
        media.reset();
        media.inner.lock().wishes.screen = None;
        peer.free();
    }
    Ok(())
}

fn set_source(env: &Env, this: Ref, source: Arc<dyn Source>) -> Result<(), Thrown> {
    if media(env, this)?.set_source(source) {
        Ok(())
    } else {
        Err(env.throw("java/lang/IllegalStateException", ""))
    }
}

fn set_file(env: &Env, this: Ref, descriptor: Ref, start: i64, size: i64) -> Result<(), Thrown> {
    media(env, this)?;
    if descriptor.is_null() {
        return Err(env.throw("java/lang/IllegalArgumentException", ""));
    }
    let fd = env.field::<i32>(descriptor, "descriptor")?;
    let file = File::new(env.vm().os(), fd, start, size)
        .map_err(|_| env.throw("java/io/IOException", "setDataSourceFD failed.: status=0x80000000"))?;
    set_source(env, this, Arc::new(file))
}

fn set_callback(env: &Env, this: Ref, object: Ref) -> Result<(), Thrown> {
    media(env, this)?;
    if object.is_null() {
        return Err(env.throw("java/lang/IllegalArgumentException", ""));
    }
    set_source(env, this, Arc::new(Callback::new(env, object)?))
}

/// A download is opened by the preparation, because it takes time.
struct Later {
    download: Mutex<Option<Download>>,
    open: OnceLock<io::Result<Download>>,
    /// Who hears how much is there, and the last percentage that was told.
    media: Weak<Media>,
    told: AtomicI32,
}

impl Later {
    fn get(&self) -> io::Result<&Download> {
        let open = || {
            let mut download = self.download.lock().take().ok_or_else(|| io::Error::other("no address"))?;
            download.begin().map(|()| download)
        };
        self.open.get_or_init(open).as_ref().map_err(|e| io::Error::other(e.to_string()))
    }

    /// Tells the app how far the file was read, in percent.
    fn tell(&self, end: u64) {
        let size = self.size().unwrap_or(0).max(1);
        let percent = (end.min(size) * 100 / size) as i32;
        if self.told.fetch_max(percent, Ordering::Relaxed) < percent
            && let Some(media) = self.media.upgrade()
        {
            media.tell(BUFFERED, percent, 0);
        }
    }
}

impl Source for Later {
    fn read_at(&self, at: u64, out: &mut [u8]) -> io::Result<usize> {
        let count = self.get()?.read_at(at, out)?;
        self.tell(at + count as u64);
        Ok(count)
    }

    fn size(&self) -> Option<u64> {
        self.get().ok()?.size()
    }

    fn other(&self, address: &str) -> io::Result<Arc<dyn Source>> {
        self.get()?.other(address)
    }
}

fn set_address(
    env: &Env,
    this: Ref,
    service: Ref,
    address: String,
    keys: Ref,
    values: Ref,
) -> Result<(), Thrown> {
    let media = media(env, this)?;
    if service.is_null() {
        env.vm().note_missing("addresses of MediaPlayer that are not http");
        return Err(env.throw("java/io/IOException", "setDataSource failed.: status=0x80000000"));
    }
    let download = Download::new(env, service, &address, &headers(env, keys, values)?)?;
    let later = Later {
        download: Mutex::new(Some(download)),
        open: OnceLock::new(),
        media: Arc::downgrade(&media),
        told: AtomicI32::new(0),
    };
    set_source(env, this, Arc::new(later))
}

fn prepare(env: &Env, this: Ref, _id: Ref) -> Result<i32, Thrown> {
    let media = media(env, this)?;
    let Some((source, life, group)) = media.begin() else {
        return Err(env.throw("java/lang/IllegalStateException", ""));
    };
    match env.blocking(|| media.prepare(source, life, group)) {
        Ok(()) => Ok(0),
        Err(_) => Err(env.throw("java/io/IOException", "Prepare failed.: status=0x1")),
    }
}

fn prepare_later(env: &Env, this: Ref, _id: Ref) -> Result<i32, Thrown> {
    let media = media(env, this)?;
    let Some((source, life, group)) = media.begin() else {
        return Err(env.throw("java/lang/IllegalStateException", ""));
    };
    // Apps forget to keep their players, so nothing may collect this one before the app has heard of it.
    let waiting = super::mixer(env.vm()).wait();
    let run = move || {
        if let Err(e) = media.prepare(source, life, group) {
            media.tell(FAILED, UNKNOWN_ERROR, e);
        }
        drop(waiting);
    };
    if std::thread::Builder::new().name("player opens".into()).spawn(run).is_err() {
        return Err(env.throw("java/io/IOException", "Prepare Async failed.: status=0x80000000"));
    }
    Ok(0)
}

fn seek(env: &Env, this: Ref, ms: i64, mode: i32) -> Result<(), Thrown> {
    let media = media(env, this)?;
    let inner = media.inner.lock();
    let able = matches!(inner.state, State::Started | State::Prepared | State::Paused | State::Complete);
    let Some(player) = inner.player.clone().filter(|_| able) else {
        drop(inner);
        media.refuse();
        events::deliver(env);
        return Ok(());
    };
    drop(inner);
    let how = match mode {
        1 => Seek::After,
        // The nearest start, and the exact picture.
        2 | 3 => Seek::Closest,
        _ => Seek::Before,
    };
    player.seek(ms.saturating_mul(1000), how);
    Ok(())
}

fn duration(env: &Env, this: Ref) -> Result<i32, Thrown> {
    let media = media(env, this)?;
    let Some(player) = media.player() else {
        media.refuse();
        events::deliver(env);
        return Ok(-1);
    };
    Ok(player.duration().map_or(-1, |d| (d / 1000) as i32))
}

fn position(env: &Env, this: Ref) -> Result<i32, Thrown> {
    Ok(media(env, this)?.player().map_or(0, |p| (p.position() / 1000) as i32))
}

fn size(env: &Env, this: Ref) -> Result<(i32, i32), Thrown> {
    let size = media(env, this)?.player().and_then(|p| p.size()).unwrap_or_default();
    Ok((size.0 as i32, size.1 as i32))
}

fn set_surface(env: &Env, this: Ref, surface: Ref) -> Result<(), Thrown> {
    let media = media(env, this)?;
    let target = if surface.is_null() {
        None
    } else {
        let gone = "The surface has been released";
        let target = surface::target_of(env, surface);
        Some((*target.map_err(|_| env.throw("java/lang/IllegalArgumentException", gone))?).clone())
    };
    media.set_screen(target);
    Ok(())
}

/// Answers questions that come as parcels.
fn invoke(env: &Env, this: Ref, request: Ref, reply: Ref) -> Result<i32, Thrown> {
    let media = media(env, this)?;
    let (request, reply) = (parcel::of_object(env, request)?, parcel::of_object(env, reply)?);
    // The name of the interface stands before the question.
    let words = request.words();
    let question = interface_end(&words).and_then(|at| words.get(at)).copied().unwrap_or(0);
    match question {
        GET_TRACKS => {
            let Some(player) = media.player() else { return Ok(INVALID) };
            let streams = player.streams();
            reply.write_i32(streams.len() as i32);
            for s in streams {
                reply.write_i32(1);
                // Kinds of `TrackInfo`: 1 has pictures, 2 sound, 3 timed text and 0 something else.
                reply.write_i32(match (&s.picture, &s.sound) {
                    (Some(_), _) => 1,
                    (_, Some(_)) => 2,
                    _ if s.mime == "text/3gpp-tt" => 3,
                    _ => 0,
                });
                reply.write_text(&s.mime);
                reply.write_text(s.language.as_deref().unwrap_or("und"));
            }
        }
        GET_SELECTED => {
            let kind = interface_end(&words).and_then(|at| words.get(at + 1)).copied();
            let chosen = media.player().map(|p| p.chosen()).unwrap_or_default();
            let number = if kind == Some(1) { chosen.1 } else { chosen.0 };
            reply.write_i32(number.map_or(-1, |n| n as i32));
        }
        SELECT => {
            let number = interface_end(&words).and_then(|at| words.get(at + 1)).copied();
            let number = number.and_then(|n| usize::try_from(n).ok());
            let done = number.zip(media.player()).is_some_and(|(n, p)| {
                // There is one stream with pictures, and it always plays.
                p.chosen().1 == Some(n) || p.choose_sound(n)
            });
            if !done {
                return Ok(INVALID);
            }
        }
        // Only text can be left out.
        DESELECT => return Ok(INVALID),
        // The number of the player, and how pictures fill their surface, change nothing here.
        6 | 8 => {}
        other => {
            env.vm().note_missing(&format!("question {other} of MediaPlayer"));
            return Ok(INVALID);
        }
    }
    Ok(0)
}

/// The place behind the name of the interface in a request: some words, the length of the name, and the name.
fn interface_end(words: &[i32]) -> Option<usize> {
    let length = "android.media.IMediaPlayer".len();
    let at = words.iter().position(|w| *w == length as i32)?;
    Some(at + 1 + (length + 1).div_ceil(2))
}

fn set_parameter(env: &Env, this: Ref, key: i32, value: Ref) -> Result<bool, Thrown> {
    let media = media(env, this)?;
    if key != ATTRIBUTES {
        env.vm().note_missing(&format!("parameter {key} of MediaPlayer"));
        return Ok(false);
    }
    // The first number is what the sound is for.
    let usage = parcel::of_object(env, value)?.read_i32();
    media.inner.lock().wishes.group = super::stream_for(usage) as usize;
    Ok(true)
}

fn set_speed(env: &Env, this: Ref, params: Ref) -> Result<(), Thrown> {
    let media = media(env, this)?;
    let Some(player) = media.player() else { return Err(env.throw("java/lang/IllegalStateException", "")) };
    let set = env.field::<i32>(params, "mSet")?;
    let (mut speed, mut pitch) = player.speed();
    if set & 1 != 0 {
        speed = env.field(params, "mSpeed")?;
    }
    if set & 2 != 0 {
        pitch = env.field(params, "mPitch")?;
    }
    // A speed of zero is a pause, and any other starts the player.
    if speed == 0.0 {
        media.pause();
        return Ok(());
    }
    if !(0.01..=20.0).contains(&speed) || !(0.25..=8.0).contains(&pitch) {
        return Err(env.throw("java/lang/IllegalArgumentException", ""));
    }
    player.set_speed(speed, pitch);
    let state = media.inner.lock().state;
    if set & 1 != 0 && matches!(state, State::Prepared | State::Paused) {
        media.start();
    }
    Ok(())
}

fn speed(env: &Env, this: Ref) -> Result<Ref, Thrown> {
    let media = media(env, this)?;
    let Some(player) = media.player() else { return Err(env.throw("java/lang/IllegalStateException", "")) };
    let (speed, pitch) = player.speed();
    super::playback_params(env, if player.is_playing() { speed } else { 0.0 }, pitch)
}

/// `SyncParams.SYNC_SOURCE_AUDIO`: the pictures follow the sound.
const SYNC_TO_SOUND: i32 = 2;
/// Pictures in a second for a file that does not say it.
const USUAL_RATE: f32 = 30.0;

fn sync(env: &Env, this: Ref) -> Result<Ref, Thrown> {
    let media = media(env, this)?;
    let Some(player) = media.player() else { return Err(env.throw("java/lang/IllegalStateException", "")) };
    let rate = player.chosen().1.and_then(|n| player.streams().get(n)?.picture?.rate);
    let params = env.new_object("android/media/SyncParams", "()V", ())?;
    let same = "Landroid/media/SyncParams;";
    env.call::<Ref>(params, "setSyncSource", &format!("(I){same}"), (SYNC_TO_SOUND,))?;
    env.call::<Ref>(params, "setFrameRate", &format!("(F){same}"), (rate.unwrap_or(USUAL_RATE),))?;
    env.call::<Ref>(params, "allowDefaults", &format!("(){same}"), ())?;
    Ok(params)
}

/// The pictures always follow the sound here, or the clock when there is none.
fn set_sync(env: &Env, this: Ref, params: Ref) -> Result<(), Thrown> {
    let media = media(env, this)?;
    if media.player().is_none() {
        return Err(env.throw("java/lang/IllegalStateException", ""));
    }
    let source = env.field::<i32>(params, "mSyncSource")?;
    if !matches!(source, 0 | SYNC_TO_SOUND) {
        env.vm().note_missing(&format!("the clock {source} for MediaPlayer"));
    }
    Ok(())
}

/// Methods that tell the player something.
fn tell(f: impl Fn(&Media) + Send + Sync + 'static) -> impl Fn(&Env, Ref) -> Result<(), Thrown> {
    move |env, this| {
        let media = media(env, this)?;
        env.blocking(|| f(&media));
        events::deliver(env);
        Ok(())
    }
}

pub(super) fn register(reg: &mut Registry) {
    reg.class(CLASS)
        .method("native_setup", "(Ljava/lang/Object;Landroid/os/Parcel;I)V", set_up)
        .method("native_finalize", "()V", release)
        .method("_release", "()V", release)
        .method("_setDataSource", "(Ljava/io/FileDescriptor;JJ)V", set_file)
        .method("_setDataSource", "(Landroid/media/MediaDataSource;)V", set_callback)
        .method(
            "nativeSetDataSource",
            "(Landroid/os/IBinder;Ljava/lang/String;[Ljava/lang/String;[Ljava/lang/String;)V",
            set_address,
        )
        .method("_prepare", "(Landroid/os/Parcel;)I", prepare)
        .method("_prepareAsync", "(Landroid/os/Parcel;)I", prepare_later)
        .method("_start", "()V", tell(Media::start))
        .method("_pause", "()V", tell(Media::pause))
        .method("_stop", "()V", tell(Media::stop))
        .method("_reset", "()V", tell(Media::reset))
        .method("_seekTo", "(JI)V", seek)
        .method("isPlaying", "()Z", |env: &Env, this: Ref| {
            Ok::<_, Thrown>(media(env, this)?.inner.lock().state == State::Started)
        })
        .method("getCurrentPosition", "()I", position)
        .method("getDuration", "()I", duration)
        .method("getVideoWidth", "()I", |env: &Env, this: Ref| size(env, this).map(|s| s.0))
        .method("getVideoHeight", "()I", |env: &Env, this: Ref| size(env, this).map(|s| s.1))
        .method("setLooping", "(Z)V", |env: &Env, this: Ref, on: bool| {
            let media = media(env, this)?;
            let mut inner = media.inner.lock();
            inner.wishes.looping = on;
            if let Some(p) = &inner.player {
                p.set_looping(on);
            }
            Ok::<_, Thrown>(())
        })
        .method("isLooping", "()Z", |env: &Env, this: Ref| {
            Ok::<_, Thrown>(media(env, this)?.inner.lock().wishes.looping)
        })
        .method("_setVolume", "(FF)V", |env: &Env, this: Ref, left: f32, right: f32| {
            let media = media(env, this)?;
            let mut inner = media.inner.lock();
            inner.wishes.volume = (left, right);
            if let Some(p) = &inner.player {
                p.set_volume(left, right);
            }
            Ok::<_, Thrown>(())
        })
        .method("_setVideoSurface", "(Landroid/view/Surface;)V", set_surface)
        .method("setNextMediaPlayer", "(Landroid/media/MediaPlayer;)V", |env: &Env, this: Ref, next: Ref| {
            let this = media(env, this)?;
            let next = if next.is_null() { None } else { Some(Arc::downgrade(&media(env, next)?)) };
            this.inner.lock().next = next;
            Ok::<_, Thrown>(())
        })
        .method("setSyncParams", "(Landroid/media/SyncParams;)V", set_sync)
        .method("getSyncParams", "()Landroid/media/SyncParams;", sync)
        .method("setPlaybackParams", "(Landroid/media/PlaybackParams;)V", set_speed)
        .method("getPlaybackParams", "()Landroid/media/PlaybackParams;", speed)
        .method("native_setAudioSessionId", "(I)V", |env: &Env, this: Ref, id: i32| {
            let m = media(env, this)?;
            let mut inner = m.inner.lock();
            inner.wishes.session = id;
            if let Some(player) = &inner.player {
                player.set_session(id);
            }
            Ok::<_, Thrown>(())
        })
        .method("attachAuxEffect", "(I)V", |env: &Env, this: Ref, id: i32| send(env, this, |s| s.0 = id))
        .method("_setAuxEffectSendLevel", "(F)V", |env: &Env, this: Ref, level: f32| {
            send(env, this, |s| s.1 = level)
        })
        .method("getAudioSessionId", "()I", |env: &Env, this: Ref| {
            Ok::<_, Thrown>(media(env, this)?.inner.lock().wishes.session)
        })
        .method("_getAudioStreamType", "()I", |env: &Env, this: Ref| {
            Ok::<_, Thrown>(media(env, this)?.inner.lock().wishes.group as i32)
        })
        .method("_setAudioStreamType", "(I)V", |env: &Env, this: Ref, stream: i32| {
            media(env, this)?.inner.lock().wishes.group = stream.max(0) as usize;
            Ok::<_, Thrown>(())
        })
        .method("setParameter", "(ILandroid/os/Parcel;)Z", set_parameter)
        .method("native_invoke", "(Landroid/os/Parcel;Landroid/os/Parcel;)I", invoke)
        .method("native_getRoutedDeviceId", "()I", |env: &Env, this: Ref| {
            let media = media(env, this)?;
            let stream = media.inner.lock().wishes.group as i32;
            Ok::<_, Thrown>(media.wish.output(env.vm(), stream))
        })
        .method("native_setOutputDevice", "(I)Z", |env: &Env, this: Ref, id: i32| {
            Ok::<_, Thrown>(media(env, this)?.wish.set(env.vm(), id, false))
        })
        .method("native_enableDeviceCallback", "(Z)V", |env: &Env, this: Ref, on: bool| {
            let listener = &media(env, this)?.listener;
            if on {
                outlets::watch_way(env.vm(), listener, OTHER_WAY);
            } else {
                outlets::forget_way(env.vm(), listener);
            }
            Ok::<_, Thrown>(())
        })
        .method(
            "native_setRetransmitEndpoint",
            "(Ljava/lang/String;I)I",
            |_: &Env, _: Ref, _: Ref, _: i32| INVALID,
        );
    // Nobody measures the app.
    nothing(
        reg,
        CLASS,
        &[
            ("native_getMetrics", "()Landroid/os/PersistableBundle;"),
            ("native_getMetadata", "(ZZLandroid/os/Parcel;)Z"),
            ("native_setMetadataFilter", "(Landroid/os/Parcel;)I"),
        ],
    );
}
