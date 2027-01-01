//! `InputChannel` and the receivers at its end: how touches and keys reach a window.

use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Weak};

use bareapk_vm::{Env, Global, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::motion::{self, Motion};
use crate::natives::os::looper::{self, Looper};
use crate::natives::os::parcel;

/// A key as `KeyEvent` has it.
#[derive(Clone, Debug)]
pub(crate) struct Key {
    /// 0 down, 1 up.
    pub action: i32,
    pub code: i32,
    pub meta: i32,
    pub repeat: i32,
    /// Milliseconds of `SystemClock.uptimeMillis`.
    pub down_time: i64,
    pub event_time: i64,
}

#[derive(Clone, Debug)]
pub(crate) enum InputEvent {
    Motion(Motion),
    Key(Key),
    /// The window gets or loses the focus.
    Focus(bool),
    /// The user works with touches, or with keys.
    TouchMode(bool),
    /// The window gets the mouse alone, or loses it.
    Capture(bool),
}

/// The way of input to one window.
pub(crate) struct Channel {
    pub name: String,
    /// `IBinder` that names the window for input, in the runtime that has made the channel.
    token: Global,
    receiver: Mutex<Weak<Receiver>>,
    /// Events from before the window listened.
    early: Mutex<Vec<InputEvent>>,
}

/// The Rust side of an `InputChannel`. Copies share the way, also in another process.
pub(crate) struct End {
    channel: Arc<Channel>,
    /// The `IBinder` of the channel as an object of this runtime.
    token: Global,
}

impl End {
    /// An end in the process that has made the channel.
    fn new(env: &Env, channel: Arc<Channel>) -> Peer<End> {
        let token = env.global(channel.token.get(env));
        Peer::new(env, End { channel, token })
    }

    fn copy(&self, env: &Env) -> Peer<End> {
        Peer::new(env, End { channel: self.channel.clone(), token: env.global(self.token.get(env)) })
    }
}

/// The Rust side of an `InputEventReceiver`.
struct Receiver {
    looper: Arc<Looper>,
    /// Weak reference of Java to the receiver.
    object: Global,
    next: AtomicI32,
    /// Moves that wait for the next frame, as one event with several samples.
    batch: Mutex<Option<Motion>>,
}

struct Handle {
    /// The channel has only a weak reference to it.
    receiver: Arc<Receiver>,
    channel: Arc<Channel>,
}

impl Channel {
    pub fn new(env: &Env, name: String) -> Result<Arc<Self>, Thrown> {
        let token = env.new_object("android/os/Binder", "()V", ())?;
        Ok(Arc::new(Self {
            name,
            token: env.global(token),
            receiver: Mutex::default(),
            early: Mutex::default(),
        }))
    }

    /// If this `IBinder` names the window.
    pub fn is_named(&self, env: &Env, token: Ref) -> bool {
        self.token.get(env) == token
    }

    /// Sends an event to the thread of the window.
    pub fn send(&self, event: InputEvent) {
        let receiver = self.receiver.lock().upgrade();
        match receiver {
            Some(receiver) => receiver.post(event),
            None => self.early.lock().push(event),
        }
    }

    /// Sends an event that waits for no frame. The answer comes when the window has handled it, or the sender goes when
    /// nobody does.
    pub fn send_and_tell(&self, event: InputEvent, done: SyncSender<()>) {
        let receiver = self.receiver.lock().upgrade();
        match receiver {
            Some(receiver) => receiver.post_and_tell(event, done),
            None => self.early.lock().push(event),
        }
    }

    /// If the calling thread is the one that handles the events of this window.
    pub fn is_here(&self, env: &Env) -> bool {
        let receiver = self.receiver.lock().upgrade();
        let own = Looper::of_this_thread(env.vm());
        receiver.zip(own).is_some_and(|(receiver, own)| Arc::ptr_eq(&receiver.looper, &own))
    }
}

impl Receiver {
    fn new(looper: Arc<Looper>, object: Global) -> Self {
        Self { looper, object, next: AtomicI32::new(1), batch: Mutex::default() }
    }

    /// Sends an event to the thread of the receiver. Moves are collected until the window asks for them, which it does
    /// once for each frame.
    fn post(self: &Arc<Self>, event: InputEvent) {
        let send = |event: InputEvent| {
            let own = self.clone();
            self.looper.post(move |env| own.dispatch(env, event));
        };
        let mut batch = self.batch.lock();
        let event = match event {
            InputEvent::Motion(motion) if motion.can_wait() => match &mut *batch {
                Some(waiting) if waiting.goes_on_with(&motion) => {
                    waiting.samples.extend(motion.samples);
                    waiting.cursor = motion.cursor;
                    return;
                }
                _ => {
                    if let Some(old) = batch.replace(motion) {
                        send(InputEvent::Motion(old));
                    }
                    let own = self.clone();
                    self.looper.post(move |env| own.announce(env));
                    return;
                }
            },
            other => other,
        };
        if let Some(moves) = batch.take() {
            send(InputEvent::Motion(moves));
        }
        send(event);
    }

    fn post_and_tell(self: &Arc<Self>, event: InputEvent, done: SyncSender<()>) {
        let own = self.clone();
        self.looper.post(move |env| {
            own.consume(env)?;
            own.dispatch(env, event)?;
            // The one who asked may have given up.
            let _ = done.try_send(());
            Ok(())
        });
    }

    /// Tells the receiver that moves wait. It takes them now or at the next frame.
    fn announce(&self, env: &Env) -> Result<(), Thrown> {
        let source = self.batch.lock().as_ref().map(|m| m.source);
        let (Some(source), receiver) = (source, self.receiver(env)?) else { return Ok(()) };
        if receiver.is_null() {
            return Ok(());
        }
        env.call(receiver, "onBatchedInputEventPending", "(I)V", (source,))
    }

    /// Gives the moves that wait to the receiver. False when there are none.
    fn consume(&self, env: &Env) -> Result<bool, Thrown> {
        let Some(moves) = self.batch.lock().take() else { return Ok(false) };
        self.dispatch(env, InputEvent::Motion(moves))?;
        Ok(true)
    }

    fn receiver(&self, env: &Env) -> Result<Ref, Thrown> {
        env.call(self.object.get(env), "get", "()Ljava/lang/Object;", ())
    }

    fn dispatch(&self, env: &Env, event: InputEvent) -> Result<(), Thrown> {
        let receiver = self.receiver(env)?;
        if receiver.is_null() {
            return Ok(());
        }
        let object = match event {
            InputEvent::Focus(on) => return env.call(receiver, "onFocusEvent", "(Z)V", (on,)),
            InputEvent::TouchMode(on) => return env.call(receiver, "onTouchModeChanged", "(Z)V", (on,)),
            InputEvent::Capture(on) => return env.call(receiver, "onPointerCaptureEvent", "(Z)V", (on,)),
            InputEvent::Motion(event) => motion::object(env, event)?,
            // A key that is held comes a second time when its long press begins.
            InputEvent::Key(key) => {
                key_object(env, &key, if key.repeat == 1 { FROM_SYSTEM | LONG_PRESS } else { FROM_SYSTEM })?
            }
        };
        let number = self.next.fetch_add(1, Ordering::Relaxed);
        env.call(receiver, "dispatchInputEvent", "(ILandroid/view/InputEvent;)V", (number, object))
    }
}

/// `InputDevice.SOURCE_KEYBOARD`, and the device number of the virtual keyboard.
const SOURCE_KEYBOARD: i32 = 0x101;
const VIRTUAL_KEYBOARD: i32 = -1;
/// `KeyEvent.FLAG_FROM_SYSTEM`.
pub(crate) const FROM_SYSTEM: i32 = 0x8;
/// `KeyEvent.FLAG_LONG_PRESS`.
const LONG_PRESS: i32 = 0x80;

pub(crate) fn key_object(env: &Env, key: &Key, flags: i32) -> Result<Ref, Thrown> {
    let arguments = (
        key.down_time,
        key.event_time,
        key.action,
        key.code,
        key.repeat,
        key.meta,
        VIRTUAL_KEYBOARD,
        0,
        flags,
        SOURCE_KEYBOARD,
    );
    env.new_object("android/view/KeyEvent", "(JJIIIIIIII)V", arguments)
}

/// Gives an `InputChannel` object its way.
pub(crate) fn assign(env: &Env, object: Ref, channel: &Arc<Channel>) -> Result<(), Thrown> {
    let peer = End::new(env, channel.clone());
    env.call(object, "setNativeInputChannel", "(J)V", (peer.raw(),))
}

fn open_pair(env: &Env, name: Option<String>) -> Result<Ref, Thrown> {
    let channel = Channel::new(env, name.unwrap_or_default())?;
    let ends = [End::new(env, channel.clone()).raw(), End::new(env, channel).raw()];
    env.new_array_from(&ends)
}

fn init(env: &Env, object: Ref, channel: Ref, queue: Ref) -> Result<Peer<Handle>, Thrown> {
    let raw = env.field::<i64>(channel, "mPtr")?;
    let end = Peer::<End>::from_raw(env, raw)
        .ok_or_else(|| env.throw_argument("InputChannel is not initialized."))?;
    let receiver = Arc::new(Receiver::new(looper::of_queue(env, queue)?, env.global(object)));
    *end.channel.receiver.lock() = Arc::downgrade(&receiver);
    for event in std::mem::take(&mut *end.channel.early.lock()) {
        receiver.post(event);
    }
    Ok(Peer::new(env, Handle { receiver, channel: end.channel.clone() }))
}

/// Reads a `KeyEvent`.
pub(crate) fn key_of(env: &Env, event: Ref) -> Result<Key, Thrown> {
    let get = |name: &str| env.field::<i32>(event, name);
    Ok(Key {
        action: get("mAction")?,
        code: get("mKeyCode")?,
        meta: get("mMetaState")?,
        repeat: get("mRepeatCount")?,
        down_time: env.call::<i64>(event, "getDownTime", "()J", ())?,
        event_time: env.call::<i64>(event, "getEventTime", "()J", ())?,
    })
}

fn send_key(env: &Env, sender: Peer<Handle>, _number: i32, event: Ref) -> Result<bool, Thrown> {
    let key = key_of(env, event)?;
    sender.channel.send(InputEvent::Key(key));
    Ok(true)
}

fn send_motion(env: &Env, sender: Peer<Handle>, _number: i32, event: Ref) -> Result<bool, Thrown> {
    sender.channel.send(InputEvent::Motion(motion::of_object(env, event)?));
    Ok(true)
}

fn write_channel(env: &Env, _this: Ref, parcel: Ref, raw: i64) -> Result<(), Thrown> {
    let parcel = parcel::of_object(env, parcel)?;
    match Peer::<End>::from_raw(env, raw) {
        Some(end) => {
            parcel.write_host(end.channel.clone());
            parcel.write_binder(env, end.token.get(env));
        }
        // A window can ask for no input.
        None => [(); 2].into_iter().for_each(|()| parcel.write_binder(env, Ref::NULL)),
    }
    Ok(())
}

fn read_channel(env: &Env, _this: Ref, parcel: Ref) -> Result<i64, Thrown> {
    let parcel = parcel::of_object(env, parcel)?;
    let (channel, token) = (parcel.read_host::<Channel>(), parcel.read_binder(env));
    let end = channel.filter(|_| !token.is_null()).map(|channel| End { channel, token: env.global(token) });
    Ok(end.map_or(0, |end| Peer::new(env, end).raw()))
}

pub(super) fn register(reg: &mut Registry) {
    type E = Peer<End>;
    type H = Peer<Handle>;
    reg.class("android/view/InputChannel")
        .method("nativeOpenInputChannelPair", "(Ljava/lang/String;)[J", open_pair)
        .method("nativeGetFinalizer", "()J", |env: &Env| Peer::<End>::finalizer(env))
        .method("nativeDispose", "(J)V", |_: &Env, _: Ref, _: E| {})
        .method("nativeDup", "(J)J", |env: &Env, _: Ref, end: E| end.copy(env))
        .method("nativeGetName", "(J)Ljava/lang/String;", |_: &Env, _: Ref, end: E| end.channel.name.clone())
        .method("nativeGetToken", "(J)Landroid/os/IBinder;", |env: &Env, _: Ref, end: E| end.token.get(env))
        .method("nativeReadFromParcel", "(Landroid/os/Parcel;)J", read_channel)
        .method("nativeWriteToParcel", "(Landroid/os/Parcel;J)V", write_channel);
    reg.class("android/view/InputEventReceiver")
        .method(
            "nativeInit",
            "(Ljava/lang/ref/WeakReference;Landroid/view/InputChannel;Landroid/os/MessageQueue;)J",
            init,
        )
        .method("nativeDispose", "(J)V", |_: &Env, handle: H| {
            *handle.channel.receiver.lock() = Weak::new();
            handle.free();
        })
        // The next event does not wait for the answer to this one.
        .method("nativeFinishInputEvent", "(JIZ)V", |_: &Env, _: H, _: i32, _: bool| {})
        .method("nativeReportTimeline", "(JIJJ)V", |_: &Env, _: H, _: i32, _: i64, _: i64| {})
        .method("nativeConsumeBatchedInputEvents", "(JJ)Z", |env: &Env, handle: H, _: i64| {
            // The handle can be freed by what the event does.
            let receiver = handle.receiver.clone();
            receiver.consume(env)
        })
        .method(
            "nativeDump",
            "(JLjava/lang/String;)Ljava/lang/String;",
            |_: &Env, _: H, _: Option<String>| "",
        );
    reg.class("android/view/InputEventSender")
        .method(
            "nativeInit",
            "(Ljava/lang/ref/WeakReference;Landroid/view/InputChannel;Landroid/os/MessageQueue;)J",
            |env: &Env, object: Ref, channel: Ref, queue: Ref| {
                let raw = env.field::<i64>(channel, "mPtr")?;
                let end = Peer::<End>::from_raw(env, raw);
                let end = end.ok_or_else(|| env.throw_argument("InputChannel is not initialized."))?;
                let receiver = Receiver::new(looper::of_queue(env, queue)?, env.global(object));
                Ok::<_, Thrown>(Peer::new(
                    env,
                    Handle { receiver: Arc::new(receiver), channel: end.channel.clone() },
                ))
            },
        )
        .method("nativeDispose", "(J)V", |_: &Env, handle: H| handle.free())
        .method("nativeSendKeyEvent", "(JILandroid/view/KeyEvent;)Z", send_key)
        .method("nativeSendMotionEvent", "(JILandroid/view/MotionEvent;)Z", send_motion);
}
