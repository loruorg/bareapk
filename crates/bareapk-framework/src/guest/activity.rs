//! `android.app.NativeActivity`: an activity whose code is a guest library.

use std::sync::Arc;

use bareapk_native::{Abi, Jni, Loan, Thread, user};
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
type Words = [u64; 10];

/// What the guest sees, in memory that stays where it is as long as the activity lives.
pub(crate) struct Activity {
    abi: Abi,
    words: Loan,
    callbacks: Loan,
    _texts: Vec<Loan>,
    /// The reference to `object` in the words.
    handle: u64,
    object: Global,
    window: Mutex<Option<(u64, (i32, i32))>>,
}

impl Activity {
    /// The `ANativeActivity *`.
    fn name(&self) -> u64 {
        self.abi.address(self.words.address())
    }

    /// Calls one of the functions that the app has set. Those that it leaves out are zero.
    fn call(&self, env: &Env, jni: &Jni, event: usize, more: &[u64]) -> Result<u64, Thrown> {
        // The app writes to this memory at any time.
        let at = self.callbacks.address() + self.abi.word() * event as u64;
        let function = read_word(self.abi, at);
        if function == 0 {
            return Ok(0);
        }
        jni.call(env, function, |_| [&[self.name()], more].concat())
    }
}

fn read_word(abi: Abi, at: u64) -> u64 {
    let word = if abi.is_wide() { user::read(at) } else { user::read::<u32>(at).map(u64::from) };
    word.unwrap_or(0)
}

/// Bytes that a function of the app can read. The memory of a small guest has an end.
fn lend(env: &Env, jni: &Jni, bytes: Vec<u8>) -> Result<Loan, Thrown> {
    let lent = jni.process().map(|p| p.lend(bytes));
    match lent {
        Some(Ok(loan)) => Ok(loan),
        Some(Err(e)) => Err(env.throw_state(&format!("no memory for machine code: {}", e.message()))),
        None => Err(env.throw_state("no machine code runs")),
    }
}

/// An activity with what its functions need.
type Parts = (Arc<Activity>, Arc<Guest>, Arc<Jni>);

fn state(env: &Env, name: i64) -> Result<Parts, Thrown> {
    let missing = || env.throw_state("the native activity has ended");
    let guest = super::of(env.vm()).ok_or_else(missing)?;
    let activity = guest.activities.lock().get(&(name as u64)).cloned().ok_or_else(missing)?;
    Ok((activity, guest, session(env).code.jni().ok_or_else(missing)?))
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
    let jni = session.code.jni().ok_or_else(nothing)?;
    let create = jni.symbol(env, &path, loader, &function).map_err(|e| fail(format!("{path}: {e}")))?;
    if create == 0 {
        return Err(fail(format!("{path} has no function {function}")));
    }
    // The tables are there since the library was loaded.
    let guest = super::of(env.vm()).ok_or_else(nothing)?;
    let abi = jni.process().map(|p| p.abi()).unwrap_or_default();
    let mut texts = Vec::new();
    for text in [internal, external, obb] {
        texts.push(lend(env, &jni, [text.unwrap_or_default().as_bytes(), &[0]].concat())?);
    }
    let callbacks = lend(env, &jni, abi.words(&[0; event::COUNT]))?;
    let (environment, runtime) = jni.interfaces();
    let assets = if assets.is_null() { 0 } else { env.field::<i64>(assets, "mObject")? };
    let at = |i: usize| texts[i].address();
    let handle = jni.global(env, this);
    let words: Words = [
        callbacks.address(),
        runtime,
        environment,
        handle,
        at(0),
        at(1),
        api as u64,
        0,
        guest.name_of(abi.is_wide(), assets),
        at(2),
    ];
    let activity = Arc::new(Activity {
        abi,
        words: lend(env, &jni, abi.words(&words))?,
        handle,
        callbacks,
        _texts: texts,
        object: env.global(this),
        window: Mutex::default(),
    });
    let name = activity.name();
    guest.activities.lock().insert(name, activity);
    let saved: Vec<i8> = if saved.is_null() { Vec::new() } else { env.read_array(saved)? };
    let size = saved.len() as u64;
    let saved =
        if saved.is_empty() { None } else { Some(lend(env, &jni, bytemuck::cast_slice(&saved).to_vec())?) };
    jni.call(env, create, |_| vec![name, saved.as_ref().map_or(0, Loan::address), size])?;
    Ok(name as i64)
}

fn unload(env: &Env, _this: Ref, name: i64) -> Result<(), Thrown> {
    let (activity, guest, jni) = state(env, name)?;
    let result = activity.call(env, &jni, event::DESTROY, &[]);
    guest.activities.lock().remove(&(name as u64));
    jni.drop_global(activity.handle);
    result.map(|_| ())
}

fn save(env: &Env, _this: Ref, name: i64) -> Result<Ref, Thrown> {
    let (activity, _, jni) = state(env, name)?;
    let size = lend(env, &jni, activity.abi.words(&[0]))?;
    let at = activity.call(env, &jni, event::SAVE, &[size.address()])?;
    if at == 0 {
        return Ok(Ref::NULL);
    }
    let bytes = user::read_bytes(at, read_word(activity.abi, size.address()) as usize).unwrap_or_default();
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
    let place = guest.windows.lend(window);
    // The app hears of the first size as of any other, and some apps start to draw only then.
    *activity.window.lock() = Some((place, (0, 0)));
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
    let (activity, guest, jni) = state(env, name)?;
    let queue = guest.name_of(activity.abi.is_wide(), queue);
    activity.call(env, &jni, event, &[queue]).map(|_| ())
}

fn content_rect(env: &Env, _: Ref, name: i64, x: i32, y: i32, w: i32, h: i32) -> Result<(), Thrown> {
    let (activity, _, jni) = state(env, name)?;
    let rect = lend(env, &jni, [x, y, x + w, y + h].map(i32::to_ne_bytes).concat())?;
    activity.call(env, &jni, event::CONTENT_RECT, &[rect.address()]).map(|_| ())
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
