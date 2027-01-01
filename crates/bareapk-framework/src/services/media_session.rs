//! `ISessionManager`: what plays, and the buttons that control it. A session of the app is seen by its own controllers.

use std::sync::Arc;

use bareapk_vm::{Env, Global, Invocation, JavaType, Ref, Service, Thrown, Value};
use parking_lot::Mutex;

use super::Context;
use super::given::{Given, binder_of};
use crate::callback::{callback, far_callback};
use crate::java;

const SESSION: &str = "android/media/session/ISession";
const CONTROLLER: &str = "android/media/session/ISessionController";

/// Everything that the app has told about a session.
#[derive(Default)]
struct State {
    metadata: Option<Global>,
    playback: Option<Global>,
    queue: Option<Global>,
    queue_title: Option<Global>,
    extras: Option<Global>,
    launch: Option<Global>,
    flags: i64,
    rating: i32,
    active: bool,
    /// `ISessionControllerCallback`s.
    listeners: Vec<Given>,
    /// `AudioAttributes` of the sound.
    attributes: Option<Global>,
}

struct Playing {
    /// `ISessionCallback` of the app.
    callback: Global,
    package: String,
    tag: String,
    /// `Bundle` that came with the session.
    info: Option<Global>,
    state: Mutex<State>,
}

type Session = Arc<Playing>;

/// All sessions, the newest last.
#[derive(Default)]
struct Sessions(Mutex<Vec<(Session, Arc<Global>)>>);

fn keep(env: &Env, object: Ref) -> Option<Global> {
    object.non_null().map(|o| env.global(o))
}

fn given(env: &Env, object: &Option<Global>) -> Ref {
    object.as_ref().map_or(Ref::NULL, |o| o.get(env))
}

impl Playing {
    /// Tells the controllers about a change.
    fn tell<T: JavaType>(&self, env: &Env, method: &str, types: &str, value: T) -> Result<(), Thrown> {
        let listeners = self.state.lock().listeners.clone();
        for listener in listeners {
            env.call::<()>(listener.get(env), method, types, (value,))?;
        }
        Ok(())
    }

    /// Runs a method of the app's callback that has nothing but who asks for it.
    fn ask(&self, env: &Env, method: &str) -> Result<(), Thrown> {
        let (package, uid) = self.asker(env)?;
        env.call(self.callback.get(env), method, "(Ljava/lang/String;II)V", (package, uid, uid))
    }

    fn asker(&self, env: &Env) -> Result<(Ref, i32), Thrown> {
        Ok((env.new_string(&self.package)?, env.vm().os().getuid() as i32))
    }
}

/// The side of the app that plays: `ISession`.
fn make_session(env: &Env, playing: &Session, controller: Ref) -> Result<Ref, Thrown> {
    let controller = Arc::new(env.global(controller));
    let own = playing.clone();
    far_callback(env, SESSION, move |env, call| session_method(env, &own, &controller, call))
}

fn session_method(
    env: &Env,
    own: &Session,
    controller: &Global,
    call: &Invocation<'_>,
) -> Result<Value, Thrown> {
    let object = || call.get::<Ref>(env, 0);
    match &*call.method().name() {
        "asBinder" => return binder(env, call.this()).map(Value::Ref),
        "getController" => return Ok(Value::Ref(controller.get(env))),
        "setMetadata" => {
            own.state.lock().metadata = keep(env, object()?);
            own.tell(env, "onMetadataChanged", "(Landroid/media/MediaMetadata;)V", object()?)?;
        }
        "setPlaybackState" => {
            own.state.lock().playback = keep(env, object()?);
            let types = "(Landroid/media/session/PlaybackState;)V";
            own.tell(env, "onPlaybackStateChanged", types, object()?)?;
        }
        "setQueueTitle" => {
            own.state.lock().queue_title = keep(env, object()?);
            own.tell(env, "onQueueTitleChanged", "(Ljava/lang/CharSequence;)V", object()?)?;
        }
        "resetQueue" => set_queue(env, own, Ref::NULL)?,
        "getBinderForSetQueue" => {
            let own = own.clone();
            let taker = callback(env, "java/util/function/Consumer", move |env, call| {
                set_queue(env, &own, call.get::<Ref>(env, 0)?).map(|()| Value::Void)
            })?;
            let class = "android/media/session/ParcelableListBinder";
            return env.new_object(class, "(Ljava/util/function/Consumer;)V", (taker,)).map(Value::Ref);
        }
        "setExtras" => {
            own.state.lock().extras = keep(env, object()?);
            own.tell(env, "onExtrasChanged", "(Landroid/os/Bundle;)V", object()?)?;
        }
        "sendEvent" => {
            let (name, extras) = (object()?, call.get::<Ref>(env, 1)?);
            let listeners = own.state.lock().listeners.clone();
            for listener in listeners {
                let types = "(Ljava/lang/String;Landroid/os/Bundle;)V";
                env.call::<()>(listener.get(env), "onEvent", types, (name, extras))?;
            }
        }
        "setLaunchPendingIntent" => own.state.lock().launch = keep(env, object()?),
        "setPlaybackToLocal" => own.state.lock().attributes = keep(env, object()?),
        "setFlags" => own.state.lock().flags = call.get::<i32>(env, 0)?.into(),
        "setRatingType" => own.state.lock().rating = call.get(env, 0)?,
        "setActive" => own.state.lock().active = call.get(env, 0)?,
        "destroySession" => {
            env.vm().extension::<Sessions>().0.lock().retain(|(p, _)| !Arc::ptr_eq(p, own));
            let listeners = own.state.lock().listeners.clone();
            for listener in listeners {
                env.call::<()>(listener.get(env), "onSessionDestroyed", "()V", ())?;
            }
        }
        // Keys of the host go to the app itself, and the volume is that of the device.
        "setMediaButtonReceiver"
        | "setMediaButtonBroadcastReceiver"
        | "setPlaybackToRemote"
        | "setCurrentVolume" => {}
        _ => env.vm().note_missing(&call.method().full_name()),
    }
    Ok(Value::Void)
}

/// The callback objects have no binder of their own, so one that names the interface stands for them.
fn binder(env: &Env, object: Ref) -> Result<Ref, Thrown> {
    let binders = env.vm().extension::<Binders>();
    let known = binders.0.lock().iter().find(|(o, _)| o.get(env) == Some(object)).map(|(_, b)| b.clone());
    if let Some(known) = known {
        return Ok(known.get(env));
    }
    let binder = env.new_object("android/os/Binder", "()V", ())?;
    let kept = Arc::new(env.global(binder));
    let mut all = binders.0.lock();
    all.retain(|(o, _)| o.get(env).is_some());
    all.push((env.weak(object), kept));
    Ok(binder)
}

#[derive(Default)]
struct Binders(Mutex<Vec<(bareapk_vm::Weak, Arc<Global>)>>);

fn set_queue(env: &Env, own: &Session, list: Ref) -> Result<(), Thrown> {
    let slice = if list.is_null() { Ref::NULL } else { java::slice(env, list)? };
    own.state.lock().queue = keep(env, slice);
    own.tell(env, "onQueueChanged", "(Landroid/content/pm/ParceledListSlice;)V", slice)
}

fn playback_info(own: &Playing, env: &Env) -> Result<Ref, Thrown> {
    let mut attributes = given(env, &own.state.lock().attributes);
    if attributes.is_null() {
        let builder = env.new_object("android/media/AudioAttributes$Builder", "()V", ())?;
        attributes = env.call(builder, "build", "()Landroid/media/AudioAttributes;", ())?;
    }
    // `PLAYBACK_TYPE_LOCAL` and `VOLUME_CONTROL_ABSOLUTE`.
    let types = "(IIIILandroid/media/AudioAttributes;Ljava/lang/String;)V";
    let class = "android/media/session/MediaController$PlaybackInfo";
    let now: i32 = env.call(super::find(env, "audio")?, "getStreamVolume", "(I)I", (MUSIC,))?;
    env.new_object(class, types, (1, 2, super::audio::highest(MUSIC), now, attributes, Ref::NULL))
}

/// `AudioManager.STREAM_MUSIC`.
const MUSIC: i32 = 3;

/// Changes the volume of the device with a method of `IAudioService`.
fn change_volume(env: &Env, method: &str, value: i32, flags: i32) -> Result<(), Thrown> {
    let package = env.new_string(crate::session::session(env).app.package())?;
    let types = "(IIILjava/lang/String;)V";
    env.call(super::find(env, "audio")?, method, types, (MUSIC, value, flags, package))
}

/// The side of those who watch and control: `ISessionController`.
fn make_controller(env: &Env, playing: &Session) -> Result<Ref, Thrown> {
    type P = Session;
    let number = env.vm().extension::<Numbers>().0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let class = format!("com/bareapk/service/media_controller_{number}");
    let mut service = crate::services::object(env, &class, CONTROLLER, playing.clone())
        .otherwise(java::empty)
        .method("getPackageName", |p: &P, _: &Env| p.package.clone())
        .method("getTag", |p: &P, _: &Env| p.tag.clone())
        .method("getSessionInfo", |p: &P, env: &Env| given(env, &p.info))
        .method("getMetadata", |p: &P, env: &Env| given(env, &p.state.lock().metadata))
        .method("getPlaybackState", |p: &P, env: &Env| given(env, &p.state.lock().playback))
        .method("getQueue", |p: &P, env: &Env| given(env, &p.state.lock().queue))
        .method("getQueueTitle", |p: &P, env: &Env| given(env, &p.state.lock().queue_title))
        .method("getExtras", |p: &P, env: &Env| given(env, &p.state.lock().extras))
        .method("getLaunchPendingIntent", |p: &P, env: &Env| given(env, &p.state.lock().launch))
        .method("getFlags", |p: &P, _: &Env| p.state.lock().flags)
        .method("getRatingType", |p: &P, _: &Env| p.state.lock().rating)
        .method("getVolumeAttributes", |p: &P, env: &Env| playback_info(p, env))
        .method("setVolumeTo", |_: &P, env: &Env, _: Ref, _: Ref, value: i32, flags: i32| {
            change_volume(env, "setStreamVolume", value, flags)
        })
        .method("adjustVolume", |_: &P, env: &Env, _: Ref, _: Ref, direction: i32, flags: i32| {
            change_volume(env, "adjustStreamVolume", direction, flags)
        })
        .method("registerCallback", |p: &P, env: &Env, _package: Ref, listener: Ref| {
            let listener = Given::new(env, listener);
            p.state.lock().listeners.push(listener);
        })
        .method("unregisterCallback", |p: &P, env: &Env, listener: Ref| {
            let binder = binder_of(env, listener);
            p.state.lock().listeners.retain(|l| !l.has(env, binder));
        })
        .method("seekTo", |p: &P, env: &Env, _: Ref, position: i64| {
            let (package, uid) = p.asker(env)?;
            env.call::<()>(
                p.callback.get(env),
                "onSeekTo",
                "(Ljava/lang/String;IIJ)V",
                (package, uid, uid, position),
            )
        })
        .method("skipToQueueItem", |p: &P, env: &Env, _: Ref, id: i64| {
            let (package, uid) = p.asker(env)?;
            env.call::<()>(
                p.callback.get(env),
                "onSkipToTrack",
                "(Ljava/lang/String;IIJ)V",
                (package, uid, uid, id),
            )
        })
        .method("setPlaybackSpeed", |p: &P, env: &Env, _: Ref, speed: f32| {
            let (package, uid) = p.asker(env)?;
            let types = "(Ljava/lang/String;IIF)V";
            env.call::<()>(p.callback.get(env), "onSetPlaybackSpeed", types, (package, uid, uid, speed))
        })
        .method("rate", |p: &P, env: &Env, _: Ref, rating: Ref| {
            let (package, uid) = p.asker(env)?;
            let types = "(Ljava/lang/String;IILandroid/media/Rating;)V";
            env.call::<()>(p.callback.get(env), "onRate", types, (package, uid, uid, rating))
        })
        .method("sendCommand", |p: &P, env: &Env, _: Ref, name: Ref, extras: Ref, to: Ref| {
            let (package, uid) = p.asker(env)?;
            let types =
                "(Ljava/lang/String;IILjava/lang/String;Landroid/os/Bundle;Landroid/os/ResultReceiver;)V";
            env.call::<()>(p.callback.get(env), "onCommand", types, (package, uid, uid, name, extras, to))
        })
        .method("sendMediaButton", |p: &P, env: &Env, _: Ref, key: Ref| {
            let (package, uid) = p.asker(env)?;
            let action = env.new_string("android.intent.action.MEDIA_BUTTON")?;
            let intent = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (action,))?;
            let name = env.new_string("android.intent.extra.KEY_EVENT")?;
            let types = "(Ljava/lang/String;Landroid/os/Parcelable;)Landroid/content/Intent;";
            env.call::<Ref>(intent, "putExtra", types, (name, key))?;
            let types = "(Ljava/lang/String;IILandroid/content/Intent;)V";
            let args = (package, uid, uid, intent);
            env.call::<()>(p.callback.get(env), "onMediaButtonFromController", types, args)?;
            Ok::<_, Thrown>(true)
        });
    service = with_actions(service);
    super::publish(env, service.build(env)?, CONTROLLER)
}

/// The buttons that have no values, and those that name something to play.
fn with_actions(service: Service<Session>) -> Service<Session> {
    macro_rules! plain {
        ($service:expr, $($name:literal => $callback:literal),*) => {
            $service$(.method($name, |p: &Session, env: &Env| p.ask(env, $callback)))*
        };
    }
    macro_rules! named {
        ($service:expr, $kind:literal, $($name:literal => $callback:literal),*) => {
            $service$(.method($name, |p: &Session, env: &Env, _: Ref, what: Ref, extras: Ref| {
                let (package, uid) = p.asker(env)?;
                let types = concat!("(Ljava/lang/String;II", $kind, "Landroid/os/Bundle;)V");
                env.call::<()>(p.callback.get(env), $callback, types, (package, uid, uid, what, extras))
            }))*
        };
    }
    let service = plain!(service, "play" => "onPlay", "pause" => "onPause", "stop" => "onStop", "next" => "onNext",
        "previous" => "onPrevious", "fastForward" => "onFastForward", "rewind" => "onRewind", "prepare" => "onPrepare");
    let service = named!(service, "Ljava/lang/String;", "playFromMediaId" => "onPlayFromMediaId",
        "playFromSearch" => "onPlayFromSearch", "prepareFromMediaId" => "onPrepareFromMediaId",
        "prepareFromSearch" => "onPrepareFromSearch", "sendCustomAction" => "onCustomAction");
    named!(service, "Landroid/net/Uri;", "playFromUri" => "onPlayFromUri", "prepareFromUri" => "onPrepareFromUri")
}

#[derive(Default)]
struct Numbers(std::sync::atomic::AtomicU32);

fn create(
    _: &(),
    env: &Env,
    package: String,
    callback: Ref,
    tag: Option<String>,
    info: Ref,
) -> Result<Ref, Thrown> {
    let playing = Arc::new(Playing {
        callback: env.global(callback),
        package,
        tag: tag.unwrap_or_default(),
        info: keep(env, info),
        state: Mutex::default(),
    });
    let controller = make_controller(env, &playing)?;
    let session = make_session(env, &playing, controller)?;
    env.vm().extension::<Sessions>().0.lock().push((playing, Arc::new(env.global(controller))));
    Ok(session)
}

/// Tokens of the active sessions, the newest first.
fn active(_: &(), env: &Env) -> Result<Ref, Thrown> {
    let uid = env.vm().os().getuid() as i32;
    let sessions = env.vm().extension::<Sessions>();
    let active: Vec<Arc<Global>> = {
        let all = sessions.0.lock();
        all.iter().rev().filter(|(p, _)| p.state.lock().active).map(|(_, c)| c.clone()).collect()
    };
    java::list(env, active, |controller| {
        let types = "(ILandroid/media/session/ISessionController;)V";
        env.new_object("android/media/session/MediaSession$Token", types, (uid, controller.get(env)))
    })
}

/// A media key of the host goes to the newest active session. Gives false if there is none.
fn key(_: &(), env: &Env, _package: Ref, _as_system: bool, event: Ref) -> Result<(), Thrown> {
    let sessions = env.vm().extension::<Sessions>();
    let target = {
        let all = sessions.0.lock();
        all.iter().rev().find(|(p, _)| p.state.lock().active).map(|(_, c)| c.clone())
    };
    let Some(target) = target else { return Ok(()) };
    let package = env.new_string("android")?;
    let types = "(Ljava/lang/String;Landroid/view/KeyEvent;)Z";
    env.call::<bool>(target.get(env), "sendMediaButton", types, (package, event)).map(|_| ())
}

/// Changes the volume of a stream, or that of the sound that plays now when no stream is named.
fn adjust(env: &Env, stream: i32, how: i32) -> Result<(), Thrown> {
    /// `AudioManager.STREAM_MUSIC`. Negative numbers name no stream.
    const MUSIC: i32 = 3;
    let stream = if stream < 0 { MUSIC } else { stream };
    let audio = super::find(env, "audio")?;
    env.call(
        audio,
        "adjustStreamVolume",
        "(IIILjava/lang/String;)V",
        (stream, how, 0, env.new_string("android")?),
    )
}

/// A key for the volume that no view of the app has used.
fn volume_key(
    _: &(),
    env: &Env,
    _package: Ref,
    _op_package: Ref,
    _as_system: bool,
    event: Ref,
    stream: i32,
) -> Result<(), Thrown> {
    // `KeyEvent.ACTION_DOWN`, `KEYCODE_VOLUME_*` and `AudioManager.ADJUST_*`.
    let is_down = env.call::<i32>(event, "getAction", "()I", ())? == 0;
    let how = match env.call::<i32>(event, "getKeyCode", "()I", ())? {
        24 => 1,
        25 => -1,
        164 if env.call::<i32>(event, "getRepeatCount", "()I", ())? == 0 => 101,
        _ => return Ok(()),
    };
    if is_down { adjust(env, stream, how) } else { Ok(()) }
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    fn quiet(_: &(), _: &Env) {}
    context
        .service(())
        .method("createSession", create)
        .method("getSessions", active)
        .method("dispatchMediaKeyEvent", key)
        .method("dispatchVolumeKeyEvent", volume_key)
        .method("dispatchAdjustVolume", |_: &(), env: &Env, _: Ref, _: Ref, stream: i32, how: i32| {
            adjust(env, stream, how)
        })
        .method("isTrusted", |_: &(), _: &Env| true)
        .method("isGlobalPriorityActive", |_: &(), _: &Env| false)
        // No other app has sessions that could start or end.
        .method("addSessionsListener", quiet)
        .method("removeSessionsListener", quiet)
        .method("addSession2TokensListener", quiet)
        .method("removeSession2TokensListener", quiet)
        .build(env)
}
