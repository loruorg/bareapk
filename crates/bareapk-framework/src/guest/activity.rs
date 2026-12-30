//! `android.app.NativeActivity`: an activity whose code is a guest library.

use std::sync::Arc;

use bareapk_native::{Jni, Thread, user};
use bareapk_vm::{Env, Global, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::{Answer, Guest, Library};
use crate::natives::os::looper;
use crate::natives::view::surface;
use crate::session::session;

/// Places in `ANativeActivityCallbacks`, in its order.
mod event {
    pub const START: usize = 0;
    pub const RESUME: usize = 1;
    pub const SAVE: usize = 2;
    pub const PAUSE: usize = 3;
    pub const STOP: usize = 4;
    pub const DESTROY: usize = 5;
    pub const FOCUS: usize = 6;
    pub const WINDOW_CREATED: usize = 7;
    pub const WINDOW_RESIZED: usize = 8;
    pub const WINDOW_REDRAW: usize = 9;
    pub const WINDOW_DESTROYED: usize = 10;
    pub const QUEUE_CREATED: usize = 11;
    pub const QUEUE_DESTROYED: usize = 12;
    pub const CONTENT_RECT: usize = 13;
    pub const CONFIGURATION: usize = 14;
    pub const LOW_MEMORY: usize = 15;
    pub const COUNT: usize = 16;
}

/// Words of `ANativeActivity`: callbacks, runtime, environment, object, two folders, API level, a word of the app, assets, one
/// more folder.
const WORDS: usize = 10;

/// What the guest sees. The boxes stay where they are as long as the activity lives.
pub(crate) struct Activity {
    words: Box<[u64; WORDS]>,
    callbacks: Box<[u64; event::COUNT]>,
    /// The folders, which end in zero.
    _texts: Vec<Box<[u8]>>,
    object: Global,
    window: Mutex<Option<(u64, (i32, i32))>>,
}

impl Activity {
    /// The `ANativeActivity *`.
    fn name(&self) -> u64 {
        self.words.as_ptr() as u64
    }

    /// Calls one of the functions that the app has set. Those that it leaves out are zero.
    fn call(&self, env: &Env, jni: &Jni, event: usize, more: &[u64]) -> Result<u64, Thrown> {
        // The app writes to this memory at any time.
        let function: u64 = user::read(self.callbacks.as_ptr() as u64 + 8 * event as u64).unwrap_or(0);
        if function == 0 {
            return Ok(0);
        }
        jni.call(env, function, |_| [&[self.name()], more].concat())
    }
}

/// An activity with what its functions need.
type Parts = (Arc<Activity>, Arc<Guest>, Arc<Jni>);

fn state(env: &Env, name: i64) -> Result<Parts, Thrown> {
    let missing = || env.throw_state("the native activity has ended");
    let guest = super::of(env.vm()).ok_or_else(missing)?;
    let activity = guest.activities.lock().get(&(name as u64)).cloned().ok_or_else(missing)?;
    Ok((activity, guest, session(env).jni().ok_or_else(missing)?))
}

/// Tells the app about something without more arguments.
fn tell(env: &Env, name: i64, event: usize) -> Result<(), Thrown> {
    let (activity, _, jni) = state(env, name)?;
    activity.call(env, &jni, event, &[]).map(|_| ())
}

#[allow(clippy::too_many_arguments)] // Java code gives them all.
fn load(
    env: &Env,
    this: Ref,
    path: String,
    function: String,
    _queue: Ref,
    internal: Option<String>,
    obb: Option<String>,
    external: Option<String>,
    api: i32,
    assets: Ref,
    saved: Ref,
    loader: Ref,
    _library_path: Option<String>,
) -> Result<i64, Thrown> {
    let session = session(env);
    let fail = |text: String| env.throw("java/lang/IllegalArgumentException", &text);
    let nothing = || fail("no machine code runs".to_owned());
    let jni = session.jni().ok_or_else(nothing)?;
    let create = jni.symbol(env, &path, loader, &function).map_err(|e| fail(format!("{path}: {e}")))?;
    if create == 0 {
        return Err(fail(format!("{path} has no function {function}")));
    }
    // The tables are there since the library was loaded.
    let guest = super::of(env.vm()).ok_or_else(nothing)?;
    let texts: Vec<Box<[u8]>> = [internal, external, obb]
        .into_iter()
        .map(|t| [t.unwrap_or_default().as_bytes(), &[0]].concat().into())
        .collect();
    let callbacks = Box::new([0; event::COUNT]);
    let (environment, runtime) = jni.interfaces();
    let assets = if assets.is_null() { 0 } else { env.field::<i64>(assets, "mObject")? };
    let at = |i: usize| texts[i].as_ptr() as u64;
    let words = Box::new([
        callbacks.as_ptr() as u64,
        runtime,
        environment,
        jni.global(env, this),
        at(0),
        at(1),
        api as u64,
        0,
        assets as u64,
        at(2),
    ]);
    let activity = Arc::new(Activity {
        words,
        callbacks,
        _texts: texts,
        object: env.global(this),
        window: Mutex::default(),
    });
    let name = activity.name();
    guest.activities.lock().insert(name, activity);
    let saved: Vec<i8> = if saved.is_null() { Vec::new() } else { env.read_array(saved)? };
    let place = if saved.is_empty() { 0 } else { saved.as_ptr() as u64 };
    jni.call(env, create, |_| vec![name, place, saved.len() as u64])?;
    Ok(name as i64)
}

fn unload(env: &Env, _this: Ref, name: i64) -> Result<(), Thrown> {
    let (activity, guest, jni) = state(env, name)?;
    let result = activity.call(env, &jni, event::DESTROY, &[]);
    guest.activities.lock().remove(&(name as u64));
    jni.drop_global(activity.words[3]);
    result.map(|_| ())
}

fn save(env: &Env, _this: Ref, name: i64) -> Result<Ref, Thrown> {
    let (activity, _, jni) = state(env, name)?;
    let mut size = Box::new(0u64);
    let at = activity.call(env, &jni, event::SAVE, &[&raw mut *size as u64])?;
    if at == 0 {
        return Ok(Ref::NULL);
    }
    let bytes = user::read_bytes(at, *size as usize).unwrap_or_default();
    // The app gives the memory away.
    jni.free(env, at)?;
    env.new_array_from::<i8>(bytemuck::cast_slice(&bytes))
}

fn window_created(env: &Env, _this: Ref, name: i64, surface: Ref) -> Result<(), Thrown> {
    let (activity, guest, jni) = state(env, name)?;
    if surface.is_null() {
        return Ok(());
    }
    let window = guest.window_of(&*surface::target_of(env, surface)?);
    let size = window.size();
    let place = guest.windows.lend(window);
    *activity.window.lock() = Some((place, size));
    activity.call(env, &jni, event::WINDOW_CREATED, &[place]).map(|_| ())
}

fn window_changed(
    env: &Env,
    _this: Ref,
    name: i64,
    _surface: Ref,
    _format: i32,
    width: i32,
    height: i32,
) -> Result<(), Thrown> {
    let (activity, _, jni) = state(env, name)?;
    let window = {
        let mut window = activity.window.lock();
        match window.as_mut().filter(|(_, size)| *size != (width, height)) {
            Some((place, size)) => {
                *size = (width, height);
                *place
            }
            None => return Ok(()),
        }
    };
    activity.call(env, &jni, event::WINDOW_RESIZED, &[window]).map(|_| ())
}

fn window_event(env: &Env, name: i64, event: usize) -> Result<(), Thrown> {
    let (activity, guest, jni) = state(env, name)?;
    let window = *activity.window.lock();
    let Some((place, _)) = window else { return Ok(()) };
    let result = activity.call(env, &jni, event, &[place]);
    if event == event::WINDOW_DESTROYED {
        *activity.window.lock() = None;
        guest.windows.release(place);
    }
    result.map(|_| ())
}

fn with_queue(env: &Env, name: i64, event: usize, queue: i64) -> Result<(), Thrown> {
    let (activity, _, jni) = state(env, name)?;
    activity.call(env, &jni, event, &[queue as u64]).map(|_| ())
}

fn content_rect(env: &Env, _: Ref, name: i64, x: i32, y: i32, w: i32, h: i32) -> Result<(), Thrown> {
    let (activity, _, jni) = state(env, name)?;
    let rect = Box::new([x, y, x + w, y + h]);
    activity.call(env, &jni, event::CONTENT_RECT, &[rect.as_ptr() as u64]).map(|_| ())
}

pub(crate) fn register_natives(reg: &mut Registry) {
    reg.class("android/app/NativeActivity")
        .method(
            "loadNativeCode",
            "(Ljava/lang/String;Ljava/lang/String;Landroid/os/MessageQueue;Ljava/lang/String;Ljava/lang/String;\
             Ljava/lang/String;ILandroid/content/res/AssetManager;[BLjava/lang/ClassLoader;Ljava/lang/String;)J",
            load,
        )
        .method("getDlError", "()Ljava/lang/String;", |_: &Env, _: Ref| "the library did not load")
        .method("unloadNativeCode", "(J)V", unload)
        .method("onStartNative", "(J)V", |env: &Env, _: Ref, a: i64| tell(env, a, event::START))
        .method("onResumeNative", "(J)V", |env: &Env, _: Ref, a: i64| tell(env, a, event::RESUME))
        .method("onSaveInstanceStateNative", "(J)[B", save)
        .method("onPauseNative", "(J)V", |env: &Env, _: Ref, a: i64| tell(env, a, event::PAUSE))
        .method("onStopNative", "(J)V", |env: &Env, _: Ref, a: i64| tell(env, a, event::STOP))
        .method("onConfigurationChangedNative", "(J)V", |env: &Env, _: Ref, a: i64| {
            tell(env, a, event::CONFIGURATION)
        })
        .method("onLowMemoryNative", "(J)V", |env: &Env, _: Ref, a: i64| tell(env, a, event::LOW_MEMORY))
        .method("onWindowFocusChangedNative", "(JZ)V", |env: &Env, _: Ref, a: i64, on: bool| {
            let (activity, _, jni) = state(env, a)?;
            activity.call(env, &jni, event::FOCUS, &[on.into()]).map(|_| ())
        })
        .method("onSurfaceCreatedNative", "(JLandroid/view/Surface;)V", window_created)
        .method("onSurfaceChangedNative", "(JLandroid/view/Surface;III)V", window_changed)
        .method("onSurfaceRedrawNeededNative", "(JLandroid/view/Surface;)V", |env: &Env, _: Ref, a, _: Ref| {
            window_event(env, a, event::WINDOW_REDRAW)
        })
        .method("onSurfaceDestroyedNative", "(J)V", |env: &Env, _: Ref, a: i64| {
            window_event(env, a, event::WINDOW_DESTROYED)
        })
        .method("onInputQueueCreatedNative", "(JJ)V", |env: &Env, _: Ref, a: i64, queue: i64| {
            with_queue(env, a, event::QUEUE_CREATED, queue)
        })
        .method("onInputQueueDestroyedNative", "(JJ)V", |env: &Env, _: Ref, a: i64, queue: i64| {
            with_queue(env, a, event::QUEUE_DESTROYED, queue)
        })
        .method("onContentRectChangedNative", "(JIIII)V", content_rect);
}

/// Calls a method of the Java object on the main thread. Guest code can ask for it on any thread.
fn on_main(
    g: &Guest,
    t: &Thread,
    method: &'static str,
    descriptor: &'static str,
    arguments: Vec<i32>,
) -> Answer {
    let activity = g.activities.lock().get(&t.argument(0)).cloned();
    let looper = g.vm().and_then(|vm| looper::main(&vm));
    if let (Some(activity), Some(looper)) = (activity, looper) {
        looper.post(move |env| env.call(activity.object.get(env), method, descriptor, &arguments[..]));
    }
    Ok(0)
}

pub(super) fn register(library: Library) -> Library {
    library.functions(&[
        ("ANativeActivity_finish", |g, t| on_main(g, t, "finish", "()V", Vec::new())),
        ("ANativeActivity_setWindowFormat", |g, t| {
            on_main(g, t, "setWindowFormat", "(I)V", vec![t.argument(1) as i32])
        }),
        ("ANativeActivity_setWindowFlags", |g, t| {
            let (add, remove) = (t.argument(1) as i32, t.argument(2) as i32);
            on_main(g, t, "setWindowFlags", "(II)V", vec![add, add | remove])
        }),
        ("ANativeActivity_showSoftInput", |g, t| {
            on_main(g, t, "showIme", "(I)V", vec![t.argument(1) as i32])
        }),
        ("ANativeActivity_hideSoftInput", |g, t| {
            on_main(g, t, "hideIme", "(I)V", vec![t.argument(1) as i32])
        }),
    ])
}
